//! All pldbg_* functions run on this connection; they are session-scoped.
use super::*;
use database::debug::{Breakpoint, Frame, Pause, Source, Variable};
use std::collections::BTreeSet;
use tokio_postgres::error::SqlState;

pub(super) struct Proxy {
    pub client: Client,
    api: String,
    emit: Emit,
    id: i32,
    external: bool,
    paused: bool,
    breaks: BTreeSet<Breakpoint>,
}

impl Proxy {
    pub fn new(client: Client, api: String, emit: Emit, external: bool) -> Self {
        Self {
            client,
            api,
            emit,
            id: 0,
            external,
            paused: false,
            breaks: BTreeSet::new(),
        }
    }
    pub fn attached(&self) -> bool {
        self.id != 0
    }
    pub fn paused(&self) -> bool {
        self.paused
    }

    pub async fn attach(&mut self, port: oneshot::Receiver<i32>) -> Result<(), String> {
        let address = port
            .await
            .map_err(|_| "O alvo encerrou antes da conexão do depurador.")?;
        self.id = self
            .client
            .query_one(
                &format!("SELECT {}.pldbg_attach_to_port($1)", self.api),
                &[&address],
            )
            .await
            .map_err(describe)?
            .get(0);
        self.resume("wait_for_breakpoint").await.map_err(describe)?;
        Ok(())
    }

    /// An external connection may be pooled and stay open long after the
    /// statement returns. Track this invocation, never wait for a disconnect.
    pub async fn listen(
        &mut self,
        observer: &Client,
        launch: &Launch,
        oid: u32,
        inbox: &mut Inbox,
    ) -> Result<Output, String> {
        let ns = &self.api;
        self.client
            .batch_execute("SET statement_timeout='120s'")
            .await
            .map_err(describe)?;
        let id: i32 = self
            .client
            .query_one(&format!("SELECT {ns}.pldbg_create_listener()"), &[])
            .await
            .map_err(describe)?
            .get(0);
        let installed: bool = self
            .client
            .query_one(
                &format!("SELECT {ns}.pldbg_set_global_breakpoint($1,$2,NULL,NULL)"),
                &[&id, &oid],
            )
            .await
            .map_err(describe)?
            .get(0);
        if !installed {
            return Err("Não foi possível registrar o ponto de entrada externo.".into());
        }
        (self.emit)(Event::Message(
            "Aguardando a próxima chamada externa por até 120 segundos…".into(),
        ));
        let pid: i32 = timeout(
            WAIT,
            self.client
                .query_one(&format!("SELECT {ns}.pldbg_wait_for_target($1)"), &[&id]),
        )
        .await
        .map_err(|_| "O tempo de espera pela chamada externa terminou.")?
        .map_err(describe)?
        .get(0);
        self.id = id;
        self.resume("wait_for_breakpoint").await.map_err(describe)?;
        // A global breakpoint is copied into the external backend as a
        // persistent *local* breakpoint. Remove the copy immediately.
        self.change(oid, -1, false).await?;
        self.client
            .batch_execute("RESET statement_timeout")
            .await
            .map_err(describe)?;
        (self.emit)(Event::Message(format!("Chamada externa na sessão {pid}.")));
        let query = "SELECT backend_start::text,query_start::text FROM pg_catalog.pg_stat_activity
                   WHERE pid=$1 AND state='active'";
        let initial = observer
            .query_opt(query, &[&pid])
            .await
            .map_err(describe)?
            .ok_or("Não foi possível identificar a chamada externa em pg_stat_activity.")?;
        let current = (initial.get::<_, String>(0), initial.get::<_, String>(1));
        let completion = async {
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let next = observer.query_opt(query, &[&pid]).await.map_err(describe)?;
                if !next.is_some_and(|r| {
                    r.get::<_, &str>(0) == current.0 && r.get::<_, &str>(1) == current.1
                }) {
                    return Ok::<_, String>(());
                }
            }
        };
        tokio::select! {
            result=self.control(launch,inbox)=>result?,
            result=completion=>result?,
        }
        Ok(Output {
            summary: format!(
                "Fim da observação da sessão {pid}. Confira o resultado e a transação na aplicação de origem."
            ),
            ..Default::default()
        })
    }

    pub async fn abort(&self) -> Result<(), String> {
        self.client
            .query(
                &format!("SELECT * FROM {}.pldbg_abort_target($1)", self.api),
                &[&self.id],
            )
            .await
            .map_err(describe)?;
        Ok(())
    }

    async fn resume(&mut self, action: &str) -> Result<(), tokio_postgres::Error> {
        self.paused = false;
        self.client
            .query_one(
                &format!("SELECT * FROM {}.pldbg_{action}($1)", self.api),
                &[&self.id],
            )
            .await?;
        self.paused = true;
        Ok(())
    }

    async fn change(&self, oid: u32, line: i32, add: bool) -> Result<bool, String> {
        let op = if add { "set" } else { "drop" };
        Ok(self
            .client
            .query_one(
                &format!("SELECT {}.pldbg_{op}_breakpoint($1,$2,$3)", self.api),
                &[&self.id, &oid, &line],
            )
            .await
            .map_err(describe)?
            .get(0))
    }

    async fn breakpoint(&mut self, point: Breakpoint, add: bool) -> Result<(), String> {
        if self.breaks.contains(&point) != add {
            // Never leave a session-local marker in an external backend.
            // For external launches Continue steps until a requested line.
            let valid = point.oid != 0 && (1..=i32::MAX as usize).contains(&point.line);
            if valid && (self.external || self.change(point.oid, point.line as i32, add).await?) {
                if add {
                    self.breaks.insert(point);
                } else {
                    self.breaks.remove(&point);
                }
            } else {
                (self.emit)(Event::Message(format!(
                    "O servidor recusou o ponto de parada na linha {}.",
                    point.line
                )));
            }
        }
        (self.emit)(Event::Breakpoint(point, self.breaks.contains(&point)));
        Ok(())
    }

    async fn stack(&self) -> Result<Vec<Frame>, String> {
        // 1.11 reports linenumber + 1 in a breakpoint result. Stack frames
        // and set_breakpoint use the true one-based pg_proc.prosrc line.
        let rows=self.client.query(&format!(
            "SELECT level,func,targetname,linenumber FROM {}.pldbg_get_stack($1) ORDER BY level",self.api),
            &[&self.id]).await.map_err(describe)?;
        if rows.is_empty() {
            return Err("O PostgreSQL não retornou a pilha da rotina.".into());
        }
        Ok(rows
            .into_iter()
            .map(|r| Frame {
                level: r.get(0),
                oid: r.get(1),
                title: r.get(2),
                line: r.get::<_, i32>(3).max(1) as usize,
            })
            .collect())
    }

    async fn snapshot(&self, stack: Vec<Frame>, selected: i32) -> Result<Pause, String> {
        let frame = stack
            .iter()
            .find(|f| f.level == selected)
            .ok_or("Quadro indisponível.")?;
        let text = self
            .client
            .query_one(
                &format!("SELECT {}.pldbg_get_source($1,$2)", self.api),
                &[&self.id, &frame.oid],
            )
            .await
            .map_err(describe)?
            .try_get(0)
            .map_err(describe)?;
        let source = Source {
            oid: frame.oid,
            title: frame.title.clone(),
            text,
        };
        let rows=self.client.query(&format!(
            "SELECT name, pg_catalog.format_type(dtype,NULL), CASE WHEN length(value)>16384 THEN left(value,16384)||'…' ELSE value END
             FROM {}.pldbg_get_variables($1) LIMIT 1024",self.api),&[&self.id]).await.map_err(describe)?;
        let variables = rows
            .iter()
            .map(|r| Variable {
                name: r.get(0),
                data_type: r.get::<_, Option<String>>(1).unwrap_or_default(),
                value: r.get(2),
            })
            .collect();
        Ok(Pause {
            source,
            line: frame.line,
            stack,
            selected,
            variables,
        })
    }

    pub async fn control(&mut self, launch: &Launch, inbox: &mut Inbox) -> Result<(), String> {
        for &point in &launch.breakpoints {
            self.breakpoint(point, true).await?;
        }
        let mut auto = false;
        loop {
            let stack = self.stack().await?;
            let current = &stack[0];
            let mut selected = current.level;
            let pos = Breakpoint {
                oid: current.oid,
                line: current.line,
            };
            if !auto || self.breaks.contains(&pos) {
                (self.emit)(Event::Paused(self.snapshot(stack.clone(), selected).await?));
                auto = false;
            }
            let command = loop {
                if auto {
                    break Command::Continue;
                }
                let Some(cmd) = inbox.recv().await else {
                    return Err("Depuração interrompida.".into());
                };
                match cmd {
                    Command::Continue | Command::StepOver | Command::StepInto => break cmd,
                    Command::Breakpoint(point, add) => self.breakpoint(point, add).await?,
                    Command::SelectFrame(level) => {
                        if stack.iter().any(|f| f.level == level) {
                            self.client
                                .query_one(
                                    &format!(
                                        "SELECT * FROM {}.pldbg_select_frame($1,$2)",
                                        self.api
                                    ),
                                    &[&self.id, &level],
                                )
                                .await
                                .map_err(describe)?;
                            selected = level;
                        }
                        (self.emit)(Event::Paused(self.snapshot(stack.clone(), selected).await?));
                    }
                    Command::Watches(_) => {
                        (self.emit)(Event::Paused(self.snapshot(stack.clone(), selected).await?))
                    }
                    Command::Stop => return Err("Depuração interrompida.".into()),
                    Command::Start(_) => return Err("Já existe uma depuração ativa.".into()),
                }
            };
            let action = match command {
                Command::StepInto => "step_into",
                Command::StepOver => "step_over",
                _ if self.external && !self.breaks.is_empty() => {
                    auto = true;
                    if self.breaks.iter().any(|p| p.oid != current.oid) {
                        "step_into"
                    } else {
                        "step_over"
                    }
                }
                _ => {
                    // Returning from a stepped-into routine can suspend the
                    // caller once, even with no breakpoint on that line.
                    auto = true;
                    "continue"
                }
            };
            if let Err(error) = self.resume(action).await {
                if error.code() == Some(&SqlState::CONNECTION_FAILURE) {
                    return Ok(());
                }
                return Err(describe(error));
            }
        }
    }
}

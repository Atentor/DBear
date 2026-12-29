use super::*;

enum Reply {
    Data(Event),
    Closed(Result<(), String>),
}

pub(super) struct Worker {
    pub(super) commands: Commands,
    events: mpsc::Receiver<Reply>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
}

impl Worker {
    #[cfg(test)]
    pub(super) fn fixture() -> (Self, Inbox) {
        let (commands, inbox) = channel();
        let (_, events) = mpsc::sync_channel(1);
        (Self { commands, events }, inbox)
    }

    fn open(conn: &Connection, target: Target, ctx: &Context) -> Result<Self, String> {
        let profile = conn.profile.clone();
        let password = conn.password_source()?;
        let (commands, mut inbox) = channel();
        let (tx, events) = mpsc::sync_channel(128);
        let wake = ctx.clone();
        std::thread::Builder::new()
            .name("dbear-debug".into())
            .spawn(move || {
                let sink = tx.clone();
                let repaint = wake.clone();
                let run = || {
                    let password = password()?;
                    if inbox.is_closed() || matches!(inbox.try_recv(), Ok(Command::Stop)) {
                        return Ok(());
                    }
                    crate::provider::debug(profile, password, target, inbox, move |event| {
                        let _ = sink.send(Reply::Data(event));
                        repaint.request_repaint();
                    })
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
                    .unwrap_or_else(|_| Err("O processo de depuração foi interrompido. Confira a execução no servidor.".into()));
                let _ = tx.send(Reply::Closed(result));
                wake.request_repaint();
            })
            .map_err(|e| format!("Falha ao iniciar o depurador. {e}"))?;
        Ok(Self { commands, events })
    }
}

#[cfg(test)]
#[test]
fn slow_oracle_cleanup_keeps_ownership_and_blocks_relaunch() {
    let (commands, mut inbox) = channel();
    let (tx, events) = mpsc::channel();
    let ctx = Context::default();
    let mut debug = Debugger::new(
        Target {
            oid: 1,
            schema: "DBEAR".into(),
            name: "P".into(),
            kind: database::ObjectKind::Procedure,
        },
        &Profile {
            engine: Engine::Oracle,
            ..Default::default()
        },
    );
    debug.worker = Some(Worker { commands, events });
    debug.state = State::Running;
    debug.stop();
    assert!(matches!(inbox.try_recv(), Ok(Command::Stop)));
    debug.stop_requested = Some(Instant::now() - Duration::from_secs(16));
    debug.poll(None, &ctx);
    assert!(debug.worker.is_some() && debug.active());
    debug.primary();
    assert_eq!(debug.state, State::Stopping);
    assert!(inbox.try_recv().is_err());
    tx.send(Reply::Closed(Ok(()))).unwrap();
    debug.poll(None, &ctx);
    assert!(debug.worker.is_none() && !debug.active());
    assert_eq!(debug.state, State::Finished);
}

impl Debugger {
    fn active(&self) -> bool {
        self.stop_requested.is_some()
            || matches!(
                self.state,
                State::Running | State::Paused | State::Busy | State::Stopping
            )
    }

    fn poll(&mut self, conn: Option<&Connection>, ctx: &Context) {
        if self.worker.is_none() && self.state == State::Loading {
            let Some(conn) = conn else {
                self.fail("Perfil indisponível.".into());
                return;
            };
            if conn.connecting.is_some() {
                return;
            }
            self.production = conn.profile.production;
            self.destination = destination(&conn.profile);
            self.points = conn.points.clone();
            match Worker::open(conn, self.target.clone(), ctx) {
                Ok(worker) => self.worker = Some(worker),
                Err(error) => self.fail(error),
            }
        }
        for _ in 0..128 {
            let Some(worker) = &self.worker else { break };
            match worker.events.try_recv() {
                Ok(Reply::Data(event)) => self.receive(event),
                Ok(Reply::Closed(result)) => {
                    self.worker = None;
                    self.stop_requested = None;
                    if self.disconnected {
                        self.finish_disconnect(result.is_ok());
                        break;
                    }
                    match result {
                        Err(error) => self.fail(error),
                        Ok(()) if self.state == State::Stopping => {
                            self.receive(Event::Finished(Output {
                                summary: "Depuração interrompida.".into(),
                                ..Default::default()
                            }));
                        }
                        Ok(()) if self.state != State::Finished => self.fail(
                            "A sessão terminou sem informar o resultado. Verifique o servidor."
                                .into(),
                        ),
                        Ok(()) => {}
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.worker = None;
                    self.stop_requested = None;
                    self.fail(
                        "Comunicação perdida. Confira se a chamada terminou no servidor.".into(),
                    );
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
            ctx.request_repaint();
        }
        if let Some(at) = self.stop_requested {
            if at.elapsed() > Duration::from_secs(15) {
                const WAIT: &str = "Aguardando o banco liberar a sessão de depuração. Você pode usar as outras abas.";
                if !self.disconnected && !self.messages.iter().any(|s| s == WAIT) {
                    self.message(WAIT.into());
                }
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
    }
}

impl Tab {
    pub(crate) fn debug_active(&self) -> bool {
        self.debugger.as_deref().is_some_and(Debugger::active)
    }
}

impl App {
    pub(crate) fn open_debugger(&mut self, id: Id, target: Target) {
        self.open_routine_debugger(id, target, false);
    }

    pub(crate) fn open_debug_test(&mut self, id: Id, target: Target) {
        self.open_routine_debugger(id, target, true);
    }

    fn open_routine_debugger(&mut self, id: Id, target: Target, test: bool) {
        if let Some(tab) = self.tabs.iter().find(|t| {
            t.connection == Some(id)
                && t.debugger
                    .as_ref()
                    .is_some_and(|d| d.target == target && d.test.is_some() == test)
        }) {
            self.activate(Some(tab.id));
            return;
        }
        let Some(conn) = self.connection(Some(id)) else {
            return;
        };
        let action = if test { "Teste" } else { "Depurar" };
        let label = format!("{action} · {}", target.name);
        let mut debug = Debugger::new(target, &conn.profile);
        debug.test = test.then(TestCase::default);
        self.add_tab(label, String::new(), Some(id), None);
        self.tab_mut().unwrap().debugger = Some(Box::new(debug));
        self.ctx.request_repaint();
    }

    pub(in crate::model) fn poll_debuggers(&mut self) {
        let mut close = Vec::new();
        for tab in &mut self.tabs {
            let Some(debug) = &mut tab.debugger else {
                continue;
            };
            let conn = self
                .connections
                .iter()
                .find(|c| Some(c.id) == tab.connection);
            debug.poll(conn, &self.ctx);
            if debug.close_when_stopped && debug.worker.is_none() {
                if let Some(error) = &debug.error {
                    self.notice = Some(error.clone());
                }
                close.push(tab.id);
            }
        }
        for id in close {
            self.close_tab(id, true);
        }
    }

    pub(crate) fn stop_debuggers_for_exit(&mut self) -> Result<bool, String> {
        let mut failed = false;
        let mut done = true;
        for debug in self.tabs.iter_mut().filter_map(|t| t.debugger.as_mut()) {
            if debug.worker.is_none() {
                continue;
            }
            let active = debug.active();
            debug.stop();
            debug.poll(None, &self.ctx);
            failed |= active && debug.state == State::Failed;
            done &= debug.worker.is_none();
        }
        if failed {
            Err("Uma depuração terminou com erro ao sair. Confira as sessões e as transações no servidor antes de repetir a chamada. Cancele para ver o diagnóstico na aba de depuração.".into())
        } else {
            Ok(done)
        }
    }
}

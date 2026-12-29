//! PL/pgSQL debugger. Each launch owns both endpoints and their socket drivers.
//! The editor's transaction, cursors and other tabs never participate.
mod proxy;
mod routine;

use super::{CANCEL_TIMEOUT, CONNECT_TIMEOUT, config, describe, tls};
use database::{
    Profile, TlsMode,
    debug::{self, Command, Event, Inbox, Launch, Output, Target},
};
use proxy::Proxy;
use std::{rc::Rc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use tokio_postgres::{AsyncMessage, Client, Config, NoTls, Socket, tls::MakeTlsConnect};
use zeroize::Zeroizing;

const WAIT: Duration = Duration::from_secs(120);
const LIMIT: Duration = Duration::from_secs(15 * 60);
const STOP: &str = "Depuração interrompida.";
type Emit = Rc<dyn Fn(Event)>;

/// Call from a worker thread. Closing the command channel is equivalent to Stop.
pub fn run(
    profile: Profile,
    password: Zeroizing<String>,
    target: Target,
    commands: Inbox,
    emit: impl Fn(Event) + Send + Sync + 'static,
) -> Result<(), String> {
    let cfg = config(&profile, password.to_string(), "DBear - Depurador")?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let local = tokio::task::LocalSet::new();
    let events: Emit = Rc::new(emit);
    let mut ui = Ui::new(commands, events.clone(), &local);
    let output = match profile.tls {
        TlsMode::Disable => local.block_on(&rt, serve(cfg, NoTls, &profile, target, &mut ui)),
        mode => {
            let connector = if mode == TlsMode::VerifyFull {
                tls::verify_full(profile.ca_file.trim())?
            } else {
                tls::require()?
            };
            local.block_on(&rt, serve(cfg, connector, &profile, target, &mut ui))
        }
    };
    // Release the proxy (and its global breakpoint, if any) before notifying the GUI.
    drop(local);
    drop(rt);
    match output {
        Err(e) if e == STOP => Ok(()),
        other => other.map(|result| events(Event::Finished(result))),
    }
}

struct Ui {
    emit: Emit,
    inbox: Inbox,
    interrupt: mpsc::UnboundedSender<String>,
    interrupted: mpsc::UnboundedReceiver<String>,
}

impl Ui {
    fn new(mut commands: Inbox, emit: Emit, local: &tokio::task::LocalSet) -> Self {
        let (interrupt, interrupted) = mpsc::unbounded_channel();
        let (forward, inbox) = debug::channel();
        let cancel = interrupt.clone();
        local.spawn_local(async move {
            while let Some(cmd) = commands.recv().await {
                if matches!(cmd, Command::Stop) || forward.send(cmd).is_err() {
                    break;
                }
            }
            let _ = cancel.send(STOP.into());
        });
        Self {
            emit,
            inbox,
            interrupt,
            interrupted,
        }
    }
}

/// Drive notices while the query is suspended. Only the plugin's own notice
/// can initiate a direct attachment, never an ordinary RAISE from user code.
async fn open<T>(
    cfg: &Config,
    tls: T,
    emit: Emit,
    closed: mpsc::UnboundedSender<String>,
    port: Option<oneshot::Sender<i32>>,
) -> Result<Client, String>
where
    T: MakeTlsConnect<Socket> + 'static,
{
    let (client, mut socket) = cfg.connect(tls).await.map_err(describe)?;
    tokio::task::spawn_local(async move {
        let mut port = port;
        let mut bytes = 0;
        while let Some(msg) = std::future::poll_fn(|cx| socket.poll_message(cx)).await {
            match msg {
                Err(error) => {
                    let _ = closed.send(describe(error));
                    return;
                }
                Ok(AsyncMessage::Notice(n)) => {
                    if n.routine() == Some("dbgcomm_listen_for_proxy")
                        && let Some(address) = n
                            .message()
                            .strip_prefix("PLDBGBREAK:")
                            .and_then(|s| s.parse().ok())
                        && let Some(sender) = port.take()
                    {
                        let _ = sender.send(address);
                    } else if bytes < 256 * 1024 {
                        let msg = n.message();
                        let end = msg.floor_char_boundary(8192.min(msg.len()));
                        bytes += end + 32;
                        emit(Event::Message(format!("{}: {}", n.severity(), &msg[..end])));
                    }
                }
                _ => {}
            }
        }
        let _ = closed.send("O PostgreSQL encerrou uma conexão do depurador.".into());
    });
    Ok(client)
}

async fn serve<T>(
    mut cfg: Config,
    tls: T,
    profile: &Profile,
    target: Target,
    ui: &mut Ui,
) -> Result<Output, String>
where
    T: MakeTlsConnect<Socket> + Clone + 'static,
{
    let init = async {
        let client = open(
            &cfg,
            tls.clone(),
            ui.emit.clone(),
            ui.interrupt.clone(),
            None,
        )
        .await?;
        super::workspace_context(&client, profile)
            .await?
            .check_owner(&target.schema)?;
        client
            .batch_execute("SET search_path TO pg_catalog")
            .await
            .map_err(describe)?;
        let plan = routine::inspect(&client, &target).await?;
        // The C extension looks up its composite types by unqualified name.
        client
            .batch_execute(&format!("SET search_path TO pg_catalog, {}", plan.api))
            .await
            .map_err(describe)?;
        Ok::<_, String>((client, plan))
    };
    let (client, plan) = preparing(&mut ui.interrupted, init).await?;
    (ui.emit)(Event::Ready(plan.routine.clone()));
    let launch = tokio::select! {
        biased;
        Some(error) = ui.interrupted.recv() => return Err(error),
        next = timeout(LIMIT, ui.inbox.recv()) => match next {
            Ok(Some(Command::Start(launch))) => launch,
            Err(_)=> return Err("Tempo esgotado aguardando o início da depuração.".into()),
            _=>return Err("Início da depuração cancelado.".into()),
        }
    };
    if launch.attach && !plan.routine.can_attach {
        return Err("A espera por uma chamada externa exige superusuário.".into());
    }
    if !launch.attach && (plan.routine.invocation.is_none() || !launch.invocation.is_empty()) {
        return Err("A chamada direta desta rotina não está disponível.".into());
    }
    let (tx, port) = oneshot::channel();
    cfg.application_name(if launch.attach {
        "DBear - Observador"
    } else {
        "DBear - Alvo"
    });
    let setup = async {
        let peer = open(
            &cfg,
            tls.clone(),
            ui.emit.clone(),
            ui.interrupt.clone(),
            Some(tx),
        )
        .await?;
        super::workspace_context(&peer, profile)
            .await?
            .check_owner(&target.schema)?;
        routine::verify(&peer, &plan).await?;
        Ok::<_, String>(peer)
    };
    let peer = preparing(&mut ui.interrupted, setup).await?;
    let mut proxy = Proxy::new(client, plan.api.clone(), ui.emit.clone(), launch.attach);
    if launch.attach {
        let result = tokio::select! {
            biased;
            Some(error) = ui.interrupted.recv() => Err(error),
            result = timeout(LIMIT, proxy.listen(&peer, &launch, target.oid, &mut ui.inbox)) =>
                result.unwrap_or_else(|_| Err("Tempo máximo de depuração esgotado (15 min).".into())),
        };
        if result.is_err() {
            // A pending accept() has no attached target yet. Cancel the
            // proxy only. Never issue transaction control or cancel an
            // external backend, even when the tab closes during a pause.
            if !proxy.attached() {
                let cancel = async {
                    proxy.client.cancel_token().cancel_query(tls).await?;
                    // A CancelRequest alone does not acknowledge that the
                    // wait returned. Confirm on the same proxy connection.
                    proxy.client.batch_execute("SELECT 1").await
                };
                if !matches!(timeout(CANCEL_TIMEOUT, cancel).await, Ok(Ok(()))) {
                    return Err("Não foi possível confirmar o encerramento da espera. Confira a sessão DBear - Depurador no servidor.".into());
                }
            }
            if result.as_ref().is_err_and(|e| e == STOP) {
                return Ok(Output {
                    summary: "Escuta encerrada. Confira o resultado e a transação na aplicação de origem.".into(),
                    ..Default::default()
                });
            }
            return result.map_err(|e| {
                format!("{e} Escuta encerrada. O DBear não controla a transação externa.")
            });
        }
        return result;
    }

    let prepare = async {
        if launch.rollback {
            peer.batch_execute("BEGIN").await.map_err(describe)?;
        }
        peer.batch_execute("SET client_min_messages TO notice")
            .await
            .map_err(describe)?;
        let stmt = peer.prepare(&plan.call).await.map_err(describe)?;
        if stmt.params().len() != launch.arguments.len() {
            return Err(format!(
                "Informe os {} parâmetros de entrada da rotina.",
                stmt.params().len()
            ));
        }
        peer.query_one(
            &format!("SELECT {}.pldbg_oid_debug($1)", plan.api),
            &[&target.oid],
        )
        .await
        .map_err(describe)?;
        Ok(stmt)
    };
    let stmt = preparing(&mut ui.interrupted, prepare).await?;
    // Drain cancellation queued during the last round trip before invoking.
    tokio::task::yield_now().await;
    if let Ok(error) = ui.interrupted.try_recv() {
        return Err(error);
    }
    let result = {
        let execution = routine::execute(&peer, &stmt, &launch);
        tokio::pin!(execution);
        // Do not abandon the plugin between PLDBGBREAK and attach: the
        // server may be blocked accepting the proxy on a private socket.
        let outcome = {
            let attach = proxy.attach(port);
            tokio::pin!(attach);
            tokio::select! {
                biased;
                answer = &mut execution => {
                    if answer.is_ok() {
                        (ui.emit)(Event::Message("A chamada terminou antes da primeira instrução depurável.".into()));
                    }
                    Some(answer)
                }
                started = &mut attach => started.err().map(Err),
                reason = timeout(CONNECT_TIMEOUT, ui.interrupted.recv()) => {
                    // Initializers may run before the first breakpoint. Stop
                    // those too. A racing PLDBGBREAK still needs its handshake.
                    let reason = reason.ok().flatten().unwrap_or_else(||
                        "Sem resposta de plugin_debugger. Verifique o carregamento da biblioteca no servidor.".into()
                    );
                    let _ = timeout(CANCEL_TIMEOUT, async {
                        let _ = peer.cancel_token().cancel_query(tls.clone()).await;
                        tokio::select! { _ = &mut execution => (), _ = &mut attach => () }
                    }).await;
                    Some(Err(reason))
                }
            }
        };
        if let Some(done) = outcome {
            done
        } else {
            tokio::select! {
                biased;
                answer = &mut execution => answer,
                Some(error) = ui.interrupted.recv() => Err(error),
                result = timeout(LIMIT, proxy.control(&launch, &mut ui.inbox)) => match result {
                    Err(_) => Err("Tempo máximo de depuração esgotado (15 min).".into()),
                    Ok(Err(e)) => Err(e),
                    // SQLSTATE 08006 on the proxy is normal at completion.
                    // Only the target determines the actual query outcome.
                    Ok(Ok(())) => timeout(CANCEL_TIMEOUT, &mut execution).await
                        .unwrap_or_else(|_| Err("A conexão do depurador foi interrompida.".into())),
                }
            }
        }
    };
    if result.is_err() {
        if proxy.paused() {
            let _ = timeout(CANCEL_TIMEOUT, proxy.abort()).await;
        }
        let _ = timeout(CANCEL_TIMEOUT, peer.cancel_token().cancel_query(tls)).await;
    }
    if launch.rollback {
        let rollback = timeout(CANCEL_TIMEOUT, peer.batch_execute("ROLLBACK")).await;
        if !matches!(rollback, Ok(Ok(()))) {
            return Err(format!(
                "{} Não foi possível confirmar o ROLLBACK. A sessão foi encerrada.",
                result.err().unwrap_or_default()
            ));
        }
        if result.as_ref().is_err_and(|e| e == STOP) {
            return Ok(Output {
                summary: "Depuração interrompida. Transação revertida (ROLLBACK).".into(),
                ..Default::default()
            });
        }
    }
    result.map_err(|e| {
        if launch.rollback {
            format!("{e}\nTransação revertida (ROLLBACK).")
        } else {
            format!("{e}\nAutocommit ativo. Confira os efeitos antes de repetir.")
        }
    })
}

async fn preparing<T>(
    interrupted: &mut mpsc::UnboundedReceiver<String>,
    operation: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        Some(error) = interrupted.recv() => Err(error),
        result = timeout(CONNECT_TIMEOUT, operation) =>
            result.map_err(|_| "Tempo esgotado ao preparar o depurador PostgreSQL.")?,
    }
}

//! Oracle's two-session Probe protocol. Both connections use the selected
//! profile. There is no workstation listener, reverse TCP route or automatic
//! recompilation/privilege change. Releases without DBMS_DEBUG fail closed.
mod driver;
mod invocation;
mod probe;
mod routine;
mod watch;

use crate::{ClientConfig, Operation, Result};
use database::{
    Profile,
    debug::{Breakpoint, Command, Event, Inbox, Launch, Output, Pause, Target},
};
use driver::Db;
use probe::{Action, Probe, State};
use std::{
    thread,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::error::TryRecvError;
use zeroize::Zeroizing;

pub fn run(
    profile: Profile,
    password: Zeroizing<String>,
    target: Target,
    mut commands: Inbox,
    emit: impl Fn(Event) + Send + Sync + 'static,
) -> std::result::Result<(), String> {
    let session = || -> Result<()> {
        let ctrl = Db::login(&profile, &password)?;
        let workspace = crate::context::workspace(ctrl.dictionary(), &profile)?;
        workspace.check_owner(&target.schema)?;
        let initial = routine::inspect(ctrl.dictionary(), &target)?;
        ctrl.call(
            "DECLARE x BINARY_INTEGER; y BINARY_INTEGER;
             BEGIN SYS.DBMS_DEBUG.PROBE_VERSION(x,y); END;",
            &[],
            0,
        )
        .map_err(|e| {
            format!(
                "Oracle sem acesso a SYS.DBMS_DEBUG. Confira a versão e a permissão EXECUTE. {e}"
            )
        })?;
        if ctrl
            .dictionary()
            .query(
                "SELECT privilege FROM sys.session_privs WHERE privilege IN
             ('DEBUG CONNECT SESSION', 'DEBUG CONNECT ANY')",
                &[],
            )?
            .next()
            .transpose()?
            .is_none()
        {
            return Err("O perfil Oracle precisa de DEBUG CONNECT SESSION para depurar.".into());
        }
        emit(Event::Ready(initial.clone()));
        let Some(Command::Start(mut launch)) = commands.blocking_recv() else {
            return Ok(());
        };
        let session_id = launch.session_id.take().map(Zeroizing::new);
        if launch.attach {
            drop(password);
            let latest = routine::inspect(ctrl.dictionary(), &target)?;
            if initial.source != latest.source || initial.parameters != latest.parameters {
                return Err("A rotina mudou. Reabra a depuração antes de anexar.".into());
            }
            let mut controller = Controller {
                probe: Probe::new(&ctrl, &target, &initial),
                commands: &mut commands,
                emit: &emit,
                watches: launch.watches.clone(),
                paused: false,
                started: false,
                cooperative: false,
            };
            return controller.external(&ctrl, session_id, &launch, &target);
        }
        let call = invocation::call(&target, &initial, &launch)?;
        let cursor = invocation::cursor_output(&launch.invocation)?;
        let exec = Db::login(&profile, &password)?;
        if crate::context::workspace(exec.dictionary(), &profile)? != workspace
            || ctrl.instance()? != exec.instance()?
        {
            return Err("As sessões Oracle de execução e controle devem usar a mesma instância. Confira o serviço selecionado no perfil.".into());
        }
        let latest = routine::inspect(exec.dictionary(), &target)?;
        if initial.source != latest.source
            || initial.parameters != latest.parameters
            || initial.invocation != latest.invocation
            || initial.templates != latest.templates
            || initial.specification != latest.specification
        {
            return Err("A rotina mudou. Reabra a depuração antes de executar.".into());
        }
        let cooperative = matches!(exec, Db::Oci(_)) && exec.dictionary().major()? <= 11;
        let cancel = match &exec {
            Db::Native(c) => Some(crate::Target {
                config: ClientConfig::new(&profile, &password)?,
                verifier_type: c.password_verifier_type()?,
                sid: c.session_id()? as i32,
                serial: c.serial_num()? as i32,
                instance: c.instance_id()?,
            }),
            Db::Oci(_) => None,
        };
        drop(password);
        let attachment = probe::attach(&ctrl, &exec)?;
        if stopped(&mut commands) {
            return Ok(());
        }

        exec.call("BEGIN SYS.DBMS_DEBUG.DEBUG_ON; END;", &[], 0)?;
        if stopped(&mut commands) {
            return Ok(());
        }
        // Keep cleanup in this same round trip. A later anonymous block on
        // a target still in debug mode could wait for a detached controller.
        let sql = format!(
            "BEGIN\n{}\nSYS.DBMS_DEBUG.DEBUG_OFF;\nEXCEPTION WHEN OTHERS THEN\n  SYS.DBMS_DEBUG.DEBUG_OFF;\n  RAISE;\nEND;",
            call.sql
        );
        let mut controller = Controller {
            probe: Probe::new(&ctrl, &target, &initial),
            commands: &mut commands,
            emit: &emit,
            watches: launch.watches.clone(),
            paused: false,
            started: false,
            cooperative,
        };
        let (outcome, exec, values) = thread::scope(|scope| -> Result<_> {
            let binds = &call.binds;
            let oci = match &exec {
                Db::Oci(c) => Some(c.clone()),
                _ => None,
            };
            let columns = call.columns;
            let worker = thread::Builder::new()
                .name("oracle-debug-target".into())
                .spawn_scoped(scope, move || {
                    // Only this call can span several interactive pauses.
                    let values = exec.timeout(1800).and_then(|()| {
                        if cursor {
                            return exec.cursor_preview(&sql);
                        }
                        let values = exec.call_invocation(&sql, binds, columns.len())?;
                        Ok(Output {
                            columns,
                            rows: if values.is_empty() {
                                Vec::new()
                            } else {
                                vec![values]
                            },
                            summary:
                                "Oracle · depuração concluída. Rollback da transação pendente."
                                    .into(),
                        })
                    });
                    (exec, values)
                })
                .map_err(|e| e.to_string())?;
            let outcome = controller.control(&ctrl, &launch, &target, || worker.is_finished());
            if let Err(e) = &outcome {
                (emit)(Event::Message(format!(
                    "Falha no controle da depuração. {e}"
                )));
            }
            if !matches!(outcome, Ok(Outcome::Complete | Outcome::NotReached))
                && !worker.is_finished()
            {
                let cancel_result = if controller.paused {
                    probe::advance(&ctrl, Some(Action::Abort)).map(|_| ())
                } else if let Some(ref native) = cancel {
                    Operation::default().interrupt(native)
                } else if cooperative {
                    emit(Event::Message("Aguardando o Oracle concluir a instrução em execução para interromper na próxima pausa.".into()));
                    Ok(())
                } else if let Some(c) = oci {
                    c.break_execution().map_err(Into::into)
                } else {
                    Ok(())
                };
                if let Err(error) = cancel_result {
                    emit(Event::Message(format!(
                        "O Oracle não confirmou a interrupção. Aguardando o término da chamada. {error}"
                    )));
                }
                // An ordinary account might not have ALTER SYSTEM. Do not
                // detach while a subsequent breakpoint can still suspend it.
                // Resume only with ABORT and leave pending work uncommitted.
                while !worker.is_finished() {
                    match probe::advance(&ctrl, None) {
                        Ok(State::Running) => {}
                        Ok(State::Paused(_) | State::Checkpoint | State::IncompletePause) => {
                            let _ = probe::advance(&ctrl, Some(Action::Abort));
                            break;
                        }
                        _ => break,
                    }
                }
            }
            let (exec, values) = worker
                .join()
                .map_err(|_| "Sessão Oracle de execução interrompida.")?;
            Ok((outcome, exec, values))
        })?;
        drop(attachment);
        let stop = matches!(outcome, Ok(Outcome::Stopped)) || stopped(&mut commands);
        if let Err(e) = exec.timeout(15).and_then(|()| exec.rollback()) {
            let primary = outcome.as_ref().err().or_else(|| values.as_ref().err());
            let detail = primary.map(|cause| format!(" {cause}")).unwrap_or_default();
            return Err(format!(
                "O Oracle não confirmou o rollback. Confira a transação antes de repetir. {e}{detail}"
            ).into());
        }
        let outcome = outcome?;
        if stop {
            emit(Event::Message(
                "Depuração interrompida. Transação pendente revertida.".into(),
            ));
            return Ok(());
        }
        // A reached call runs DEBUG_OFF in its exception handler as well. Read
        // its messages before returning the exception to the IDE.
        if matches!(outcome, Outcome::Complete)
            && let Err(e) = output(&exec, &emit)
        {
            emit(Event::Message(format!(
                "Não foi possível ler o DBMS_OUTPUT. {e}"
            )));
        }
        let values = values.map_err(|e| format!("Falha no bloco de chamada da rotina. {e}"))?;
        if matches!(outcome, Outcome::NotReached) {
            return Err("A chamada não parou na rotina selecionada. Confira o bloco, o objeto e o privilégio DEBUG. Transação pendente revertida.".into());
        }
        emit(Event::Finished(values));
        Ok(())
    };
    session().map_err(|e| e.to_string())
}

fn output(exec: &Db, emit: &dyn Fn(Event)) -> Result<()> {
    // Collect a single UI message in one trip, even for a chatty procedure.
    let mut data = exec.call_text(
        "DECLARE
           st BINARY_INTEGER;
           line VARCHAR2(32767);
           buf VARCHAR2(32767);
           avail BINARY_INTEGER;
         BEGIN
           FOR i IN 1..1001 LOOP
             SYS.DBMS_OUTPUT.GET_LINE(line,st);
             EXIT WHEN st<>0;
             avail:=16000-NVL(LENGTHB(buf),0);
             IF i>1000 OR NVL(LENGTHB(line),0)>=avail THEN
               buf:=buf||SUBSTRB(line,1,avail)||CHR(10)||'DBMS_OUTPUT limitado a 1.000 linhas ou 16.000 bytes.';
               EXIT;
             END IF;
             buf:=buf||line||CHR(10);
           END LOOP;
           :lines:=buf;
         END;",
         &[],
         1,
    )?;
    if let Some(lines) = data[0].take() {
        emit(Event::Message(lines));
    }
    Ok(())
}

enum Outcome {
    Complete,
    NotReached,
    Stopped,
}

fn stopped(commands: &mut Inbox) -> bool {
    loop {
        match commands.try_recv() {
            Err(TryRecvError::Empty) => return false,
            Ok(Command::Stop) | Err(TryRecvError::Disconnected) => return true,
            Ok(_) => {}
        }
    }
}

struct Controller<'a, 'db> {
    probe: Probe<'db>,
    commands: &'a mut Inbox,
    emit: &'a dyn Fn(Event),
    watches: Vec<String>,
    paused: bool,
    started: bool,
    cooperative: bool,
}

impl Controller<'_, '_> {
    fn external(
        &mut self,
        ctrl: &Db,
        id: Option<Zeroizing<String>>,
        launch: &Launch,
        target: &Target,
    ) -> Result<()> {
        let id = id.ok_or("Informe o identificador Oracle da sessão de teste.")?;
        if id.trim().is_empty() || id.len() > 32767 || id.chars().any(char::is_control) {
            return Err("Identificador Oracle de depuração inválido.".into());
        }
        if !launch.invocation.is_empty() || !launch.arguments.is_empty() {
            return Err("O cliente externo deve fazer a chamada e fornecer os parâmetros.".into());
        }
        let attachment = probe::bind(ctrl, id.trim())?;
        drop(id);
        (self.emit)(Event::Message(
            "Aguardando a chamada da sessão Oracle de teste por até 90 s.".into(),
        ));
        let outcome = self.control(ctrl, launch, target, || false);
        if matches!(outcome, Err(_) | Ok(Outcome::Stopped)) {
            self.probe.release(self.paused, self.started)?;
        }
        drop(attachment);
        let summary = match outcome? {
            Outcome::Complete => {
                "Chamada externa encerrada. Confira resultado e transação no cliente de teste."
            }
            Outcome::Stopped => {
                "Depurador desconectado. A sessão e a transação continuam sob controle do cliente externo."
            }
            Outcome::NotReached => {
                return Err("A chamada externa terminou sem atingir a rotina selecionada. Confira a rotina e o privilégio DEBUG.".into());
            }
        };
        (self.emit)(Event::Finished(Output {
            summary: summary.into(),
            ..Default::default()
        }));
        Ok(())
    }

    fn breakpoint(&mut self, bp: Breakpoint, on: bool) {
        if let Err(e) = self.probe.breakpoint(bp, on) {
            (self.emit)(Event::Message(e.to_string()));
        }
        (self.emit)(Event::Breakpoint(bp, self.probe.has(bp)));
    }
    fn control(
        &mut self,
        ctrl: &Db,
        launch: &Launch,
        target: &Target,
        finished: impl Fn() -> bool,
    ) -> Result<Outcome> {
        let mut flags = None;
        let mut last_event = Instant::now();
        let mut entering = true;
        let mut root_level = 0;
        let mut n = 0;
        while !finished() {
            self.paused = false;
            let action = flags.take();
            let state = probe::advance(ctrl, action)?;
            match state {
                State::Running => {
                    if matches!(
                        action,
                        Some(Action::RunToBreakpoint(_) | Action::AwaitBreakpoint(_))
                    ) {
                        flags = Some(Action::AwaitBreakpoint(root_level));
                    }
                    if stopped(self.commands) {
                        return Ok(Outcome::Stopped);
                    }
                    if launch.attach
                        && last_event.elapsed()
                            >= Duration::from_secs(if self.started { 300 } else { 90 })
                    {
                        return Err("Tempo esgotado ao aguardar a sessão Oracle externa.".into());
                    }
                }
                State::Complete => break,
                State::IncompletePause => {
                    self.paused = true;
                    return Err(
                        "O Oracle não confirmou a profundidade da pilha durante Continuar.".into(),
                    );
                }
                State::Checkpoint => {
                    self.paused = true;
                    if stopped(self.commands) {
                        return Ok(Outcome::Stopped);
                    }
                    flags = Some(Action::RunToBreakpoint(root_level));
                }
                State::Paused(reason) => {
                    self.paused = true;
                    if stopped(self.commands) {
                        return Ok(Outcome::Stopped);
                    }
                    if !self.started {
                        self.started = true;
                        last_event = Instant::now();
                        for bp in &launch.breakpoints {
                            self.breakpoint(*bp, true)
                        }
                        flags = Some(Action::StepInto);
                        continue;
                    }
                    let stack = self.probe.stack(reason)?;
                    if entering && !stack.first().is_some_and(|f| f.oid == target.oid) {
                        n += 1;
                        if n > 2000 {
                            return Err(
                                "A execução não atingiu a rotina selecionada em 2.000 passos."
                                    .into(),
                            );
                        }
                        flags = Some(Action::StepInto);
                        continue;
                    }
                    let Some(active) = stack.first() else {
                        flags = Some(Action::Continue);
                        continue;
                    };
                    if entering {
                        root_level = active.level;
                        // The source may have changed after preflight while
                        // an external client was waiting to make its call.
                        let source = routine::source(
                            ctrl.dictionary(),
                            &target.schema,
                            &target.name,
                            crate::catalog::oracle_type(target.kind),
                            true,
                        )?;
                        if source != *self.probe.source(target.oid) {
                            return Err(
                                "A rotina mudou antes da primeira pausa. Reabra a depuração."
                                    .into(),
                            );
                        }
                    }
                    entering = false;
                    let mut selected = active.level;
                    let since = Instant::now();
                    let mut refresh = true;
                    flags = Some(loop {
                        if since.elapsed() >= Duration::from_secs(270) {
                            return Err("Depuração cancelada após 4 min 30 s em pausa.".into());
                        }
                        if refresh {
                            let frame =
                                stack.iter().find(|f| f.level == selected).unwrap_or(active);
                            let variables = self
                                .probe
                                .variables(frame, &self.watches)
                                .unwrap_or_else(|e| {
                                    (self.emit)(Event::Message(format!(
                                        "Não foi possível ler as variáveis. {e}"
                                    )));
                                    Vec::new()
                                });
                            (self.emit)(Event::Paused(Pause {
                                source: self.probe.source(frame.oid).clone(),
                                line: frame.line,
                                selected: frame.level,
                                stack: stack.clone(),
                                variables,
                            }));
                            refresh = false;
                        }
                        match self.commands.try_recv() {
                            Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(35)),
                            Ok(Command::Stop) | Err(TryRecvError::Disconnected) => {
                                return Ok(Outcome::Stopped);
                            }
                            Ok(Command::StepInto) => break Action::StepInto,
                            Ok(Command::StepOver) => break Action::StepOver,
                            Ok(Command::Continue) => {
                                break if self.cooperative {
                                    Action::RunToBreakpoint(root_level)
                                } else {
                                    Action::Continue
                                };
                            }
                            Ok(Command::SelectFrame(level)) => {
                                selected = level;
                                refresh = true;
                            }
                            Ok(Command::Watches(watches)) => {
                                self.watches = watches;
                                refresh = true;
                            }
                            Ok(Command::Breakpoint(bp, on)) => self.breakpoint(bp, on),
                            Ok(Command::Start(_)) => {}
                        }
                    });
                    last_event = Instant::now();
                }
            }
        }
        Ok(if entering {
            Outcome::NotReached
        } else {
            Outcome::Complete
        })
    }
}

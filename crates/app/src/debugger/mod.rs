//! A debugger is transient. Only breakpoints tied to a known version of a
//! routine can follow a saved profile through a workspace restore.
use super::{App, Connection, Id, Tab};
use database::{Engine, Profile, debug::*};
use egui::{Context, Key, Modifiers};
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};
use zeroize::Zeroize;

#[cfg(test)]
mod tests;
mod view;
mod worker;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct SavedPoints {
    target: Target,
    version: u64,
    lines: BTreeSet<usize>,
}

pub(super) type Points = Rc<RefCell<Vec<SavedPoints>>>;

impl SavedPoints {
    pub(super) fn merge_into(self, saved: &mut Vec<Self>) {
        if let Some(prior) = saved.iter_mut().find(|s| s.target == self.target) {
            if prior.version == self.version {
                prior.lines.extend(self.lines);
            }
        } else {
            saved.push(self);
        }
    }
}

// Stable across application upgrades. This is only a cache invalidation key.
fn version(source: &Source) -> u64 {
    source
        .title
        .bytes()
        .chain([0])
        .chain(source.text.bytes())
        .fold(0xcbf29ce484222325, |v, b| {
            (v ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Loading,
    Ready,
    Running,
    Paused,
    Busy,
    Stopping,
    Finished,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ArgumentMode {
    #[default]
    Literal,
    Expression,
    Default,
    Null,
}

#[derive(Default)]
struct Argument {
    value: String,
    mode: ArgumentMode,
}

impl Argument {
    fn launch_value(&self) -> ArgumentValue {
        match self.mode {
            ArgumentMode::Literal => ArgumentValue::Literal(self.value.clone()),
            ArgumentMode::Expression => ArgumentValue::Expression(self.value.clone()),
            ArgumentMode::Default => ArgumentValue::Default,
            ArgumentMode::Null => ArgumentValue::Null,
        }
    }
}

impl Drop for Argument {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

#[derive(Default)]
struct TestCase {
    check_result: bool,
    expected_null: bool,
    expected: zeroize::Zeroizing<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TestResult {
    Match,
    Mismatch,
    Missing,
}

impl TestCase {
    fn result(&self, output: &Output) -> Option<TestResult> {
        if !self.check_result {
            return None;
        }
        let Some(value) = output.rows.first().and_then(|row| row.first()) else {
            return Some(TestResult::Missing);
        };
        let expected = (!self.expected_null).then_some(self.expected.as_str());
        Some(if value.as_deref() == expected {
            TestResult::Match
        } else {
            TestResult::Mismatch
        })
    }
}

pub(crate) struct Debugger {
    target: Target,
    engine: Engine,
    production: bool,
    pub(crate) destination: String,
    view: view::View,
    worker: Option<worker::Worker>,
    state: State,
    routine: Option<Routine>,
    source: Source,
    paused: Option<Pause>,
    output: Option<Output>,
    messages: Vec<String>,
    error: Option<String>,
    arguments: Vec<Argument>,
    attach: bool,
    session_id: zeroize::Zeroizing<String>,
    rollback: bool,
    invocation: String,
    test: Option<TestCase>,
    test_result: Option<TestResult>,
    points: Points,
    breakpoints: BTreeSet<Breakpoint>,
    watches: Vec<String>,
    confirm: bool,
    reveal: bool,
    disconnected: bool,
    stop_requested: Option<Instant>,
    pub(super) close_when_stopped: bool,
}

fn destination(p: &Profile) -> String {
    format!(
        "{} · {}@{}:{} / {}",
        p.name, p.user, p.host, p.port, p.database
    )
}

impl Debugger {
    fn new(target: Target, profile: &Profile) -> Self {
        Self {
            target,
            engine: profile.engine,
            production: profile.production,
            destination: destination(profile),
            view: Default::default(),
            worker: None,
            state: State::Loading,
            routine: None,
            source: Source::default(),
            paused: None,
            output: None,
            messages: vec![],
            error: None,
            arguments: vec![],
            attach: false,
            session_id: Default::default(),
            rollback: true,
            invocation: String::new(),
            test: None,
            test_result: None,
            points: Default::default(),
            breakpoints: BTreeSet::new(),
            watches: vec![],
            confirm: false,
            reveal: false,
            disconnected: false,
            stop_requested: None,
            close_when_stopped: false,
        }
    }

    fn prepare(&mut self, routine: Routine) {
        let reset_inputs = self.routine.as_ref().is_none_or(|r| {
            r.parameters != routine.parameters
                || r.source != routine.source
                || r.invocation != routine.invocation
        });
        if reset_inputs {
            self.invocation.zeroize();
            self.invocation = routine.invocation.clone().unwrap_or_default();
            self.arguments = routine
                .parameters
                .iter()
                .filter(|p| p.input)
                .map(|p| Argument {
                    mode: if self.engine == Engine::Oracle && p.defaulted {
                        ArgumentMode::Default
                    } else {
                        ArgumentMode::Literal
                    },
                    value: String::new(),
                })
                .collect();
            if let Some(test) = &mut self.test {
                *test = TestCase::default();
            }
        }
        self.rollback = true;
        self.session_id.zeroize();
        self.attach = routine.invocation.is_none() && routine.can_attach;
        self.source = routine.source.clone();
        self.breakpoints.clear();
        let mut changed = false;
        {
            let points = self.points.borrow();
            if let Some(saved) = points.iter().find(|s| s.target == self.target) {
                if saved.version == version(&self.source) {
                    let max = self.source.text.lines().count();
                    self.breakpoints
                        .extend(
                            saved
                                .lines
                                .range(1..)
                                .take_while(|&&n| n <= max)
                                .map(|&line| Breakpoint {
                                    oid: self.target.oid,
                                    line,
                                }),
                        );
                } else {
                    changed = true;
                }
            }
        }
        self.routine = Some(routine);
        if changed {
            self.points.borrow_mut().retain(|s| s.target != self.target);
            self.message(
                "A definição mudou. Os breakpoints anteriores foram removidos. Revise a rotina."
                    .into(),
            );
        }
        self.state = State::Ready;
    }

    fn routine_returns_values(&self, routine: &Routine) -> bool {
        routine.invocation.as_deref() == Some("")
            && (self.engine == Engine::PostgreSql
                && self.target.kind == database::ObjectKind::Function
                || routine
                    .parameters
                    .iter()
                    .any(|p| matches!(p.mode.as_str(), "OUT" | "INOUT" | "IN/OUT" | "RETURN")))
    }

    fn save_point(&self, line: usize, enabled: bool) {
        let Some(routine) = &self.routine else { return };
        let version = version(&routine.source);
        let mut points = self.points.borrow_mut();
        if let Some(index) = points.iter().position(|s| s.target == self.target) {
            let saved = &mut points[index];
            if saved.version != version {
                return;
            }
            if enabled {
                saved.lines.insert(line);
            } else {
                saved.lines.remove(&line);
                if saved.lines.is_empty() {
                    points.remove(index);
                }
            }
        } else if enabled {
            points.push(SavedPoints {
                target: self.target.clone(),
                version,
                lines: BTreeSet::from([line]),
            });
        }
    }

    fn primary(&mut self) {
        if self.confirm {
            return;
        }
        match self.state {
            State::Ready => {
                self.start();
            }
            State::Paused => self.command(Command::Continue),
            State::Finished | State::Failed if self.worker.is_none() => {
                self.disconnected = false;
                self.error = None;
                self.messages.clear();
                self.paused = None;
                self.output = None;
                self.test_result = None;
                self.state = State::Loading;
            }
            _ => {}
        }
    }

    fn start(&mut self) {
        if self.state != State::Ready {
            return;
        }
        let Some(routine) = &self.routine else { return };
        let external_oracle = self.engine == Engine::Oracle && self.attach;
        if external_oracle && self.session_id.trim().is_empty() {
            self.confirm = false;
            self.error =
                Some("Informe o identificador de depuração da sessão Oracle de origem.".into());
            return;
        }
        if (self.production
            || self.attach
            || !self.rollback
            || self.engine == Engine::Oracle
            || routine.invocation.as_ref().is_some_and(|v| !v.is_empty()))
            && !self.confirm
        {
            self.confirm = true;
            return;
        }
        self.confirm = false;
        let custom = routine.invocation.as_ref().is_some_and(|v| !v.is_empty());
        if (self.attach && !routine.can_attach)
            || (!self.attach
                && (routine.invocation.is_none() || (custom && self.invocation.trim().is_empty())))
        {
            self.error =
                Some("Escolha uma forma de execução disponível e informe a chamada.".into());
            return;
        }
        let launch = Launch {
            arguments: if self.attach {
                vec![]
            } else {
                self.arguments.iter().map(Argument::launch_value).collect()
            },
            rollback: !self.attach && (self.engine == Engine::Oracle || self.rollback),
            attach: self.attach,
            session_id: external_oracle.then(|| self.session_id.trim().to_owned()),
            invocation: if custom && !self.attach {
                self.invocation.clone()
            } else {
                String::new()
            },
            breakpoints: self.breakpoints.clone(),
            watches: self.watches.clone(),
        };
        self.session_id.zeroize();
        self.error = None;
        self.send(Command::Start(launch), State::Running);
    }

    fn send(&mut self, cmd: Command, state: State) {
        if let Some(worker) = &self.worker
            && worker.commands.send(cmd).is_ok()
        {
            self.state = state;
        } else {
            self.fail(
                "Conexão de depuração encerrada. Confira o resultado antes de executar novamente."
                    .into(),
            );
        }
    }

    fn command(&mut self, cmd: Command) {
        if self.state != State::Paused {
            return;
        }
        match cmd {
            Command::StepInto | Command::StepOver | Command::Continue => {
                self.paused = None;
                self.send(cmd, State::Running);
            }
            Command::SelectFrame(_) | Command::Watches(_) | Command::Breakpoint(..) => {
                self.send(cmd, State::Busy);
            }
            Command::Stop => self.stop(),
            Command::Start(_) => {}
        }
    }

    fn watch(&mut self, name: String, add: bool) {
        let name = name.trim();
        if !matches!(self.state, State::Ready | State::Paused)
            || name.is_empty()
            || name.len() > 256
            || name.chars().any(char::is_control)
        {
            return;
        }
        if add {
            if self.watches.len() >= 100 || self.watches.iter().any(|n| n == name) {
                return;
            }
            self.watches.push(name.into());
        } else {
            self.watches.retain(|n| n != name);
        }
        if self.engine == Engine::Oracle && self.state == State::Paused {
            self.command(Command::Watches(self.watches.clone()));
        }
    }

    fn toggle_breakpoint(&mut self, line: usize) {
        let point = Breakpoint {
            oid: self.source.oid,
            line,
        };
        self.set_breakpoint(point, !self.breakpoints.contains(&point));
    }

    fn set_breakpoint(&mut self, point: Breakpoint, enabled: bool) {
        if enabled
            && (point.oid != self.source.oid
                || point.line == 0
                || point.line > self.source.text.lines().count())
        {
            return;
        }
        match self.state {
            State::Ready => self.record_breakpoint(point, enabled),
            State::Paused => self.command(Command::Breakpoint(point, enabled)),
            _ => {}
        }
    }

    fn record_breakpoint(&mut self, point: Breakpoint, enabled: bool) {
        let changed = if enabled {
            self.breakpoints.insert(point)
        } else {
            self.breakpoints.remove(&point)
        };
        if changed && point.oid == self.target.oid {
            self.save_point(point.line, enabled);
        }
    }

    fn message(&mut self, mut text: String) {
        if text.len() > 16 * 1024 {
            text.truncate(text.floor_char_boundary(16 * 1024));
            text.push_str("… [mensagem limitada a 16 KiB]");
        }
        if self.messages.len() >= 500 {
            self.messages.drain(..100);
        }
        self.messages.push(text);
    }

    fn receive(&mut self, event: Event) {
        if self.disconnected
            || (self.state == State::Stopping
                && !matches!(event, Event::Message(_) | Event::Finished(_)))
        {
            return;
        }
        match event {
            Event::Ready(metadata) => self.prepare(metadata),
            Event::Message(message) => self.message(message),
            Event::Paused(pause) => {
                self.reveal = self.state != State::Busy
                    || self.source.oid != pause.source.oid
                    || self
                        .paused
                        .as_ref()
                        .is_none_or(|old| old.line != pause.line);
                self.source.clone_from(&pause.source);
                self.paused = Some(pause);
                self.state = State::Paused;
            }
            Event::Breakpoint(point, enabled) => {
                self.record_breakpoint(point, enabled);
                if self.state == State::Busy {
                    self.state = State::Paused;
                }
            }
            Event::Finished(output) => {
                if !self.attach
                    && self.state != State::Stopping
                    && self
                        .routine
                        .as_ref()
                        .is_some_and(|r| self.routine_returns_values(r))
                {
                    self.test_result = self.test.as_ref().and_then(|test| test.result(&output));
                }
                self.output = Some(output);
                self.paused = None;
                self.state = State::Finished;
            }
        }
    }

    fn fail(&mut self, error: String) {
        self.error = Some(error);
        self.state = State::Failed;
        self.confirm = false;
        self.paused = None;
        self.test_result = None;
    }

    pub(super) fn stop(&mut self) {
        self.confirm = false;
        if self.stop_requested.is_some() {
            return;
        }
        if let Some(worker) = &self.worker {
            let _ = worker.commands.send(Command::Stop);
            self.stop_requested = Some(Instant::now());
            self.state = State::Stopping;
        } else if self.state == State::Loading {
            self.fail("Preparação interrompida.".into());
        }
    }

    pub(super) fn disconnect(&mut self) {
        self.stop();
        self.disconnected = true;
        self.error = None;
        self.arguments.clear();
        self.routine = None;
        self.invocation.zeroize();
        if let Some(test) = &mut self.test {
            *test = TestCase::default();
        }
        self.test_result = None;
        self.session_id.zeroize();
        self.watches.clear();
        self.view = Default::default();
        self.source = Source::default();
        self.breakpoints.clear();
        self.paused = None;
        self.output = None;
        self.messages.clear();
        if self.worker.is_none() {
            self.finish_disconnect(true);
        }
    }

    fn finish_disconnect(&mut self, confirmed: bool) {
        self.fail(if confirmed {
            "Perfil desconectado. Conecte novamente para preparar a depuração.".into()
        } else {
            "Perfil desconectado. Não foi possível confirmar o encerramento da depuração. Confira as sessões no servidor.".into()
        });
    }

    pub(crate) fn shortcut(&mut self, ctx: &Context) -> bool {
        let pressed = |m, k| ctx.input_mut(|i| i.consume_key(m, k));
        if self.confirm {
            return true;
        }
        if pressed(Modifiers::SHIFT, Key::F5) {
            self.stop();
        } else if pressed(Modifiers::NONE, Key::F5) {
            self.primary();
        } else if pressed(Modifiers::NONE, Key::F9) {
            if let Some(line) = self.cursor_line() {
                self.toggle_breakpoint(line);
            }
        } else if pressed(Modifiers::NONE, Key::F10) {
            self.command(Command::StepOver);
        } else if pressed(Modifiers::NONE, Key::F11) {
            self.command(Command::StepInto);
        } else {
            return false;
        }
        ctx.request_repaint();
        true
    }
}

//! One debugger worker owns one launch and all its dedicated connections.
//! Source line numbers are one-based, relative to the exact body shown by the adapter.
use crate::ObjectKind;
use std::collections::BTreeSet;

pub type Commands = tokio::sync::mpsc::UnboundedSender<Command>;
pub type Inbox = tokio::sync::mpsc::UnboundedReceiver<Command>;

pub fn channel() -> (Commands, Inbox) {
    tokio::sync::mpsc::unbounded_channel()
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Target {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    pub kind: ObjectKind,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Source {
    pub oid: u32,
    pub title: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parameter {
    pub name: String,
    pub data_type: String,
    pub mode: String,
    pub input: bool,
    /// The adapter can omit this argument and let the server evaluate its default.
    pub defaulted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgumentValue {
    Literal(String),
    Expression(String),
    Null,
    Default,
}

#[derive(Clone, Debug, Default)]
pub struct Routine {
    pub source: Source,
    pub parameters: Vec<Parameter>,
    /// Oracle package specification and editable invocation templates.
    pub specification: Option<String>,
    pub templates: Vec<(String, String)>,
    /// None when direct calls aren't supported. Some("") for a generated call.
    /// A non-empty string is an editable invocation template for a package or trigger.
    pub invocation: Option<String>,
    pub can_attach: bool,
    pub diagnostic: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Breakpoint {
    pub oid: u32,
    pub line: usize,
}

#[derive(Clone)]
pub struct Launch {
    /// Input parameters only, in declaration order.
    pub arguments: Vec<ArgumentValue>,
    pub rollback: bool,
    pub attach: bool,
    /// Only for a cooperating Oracle session. Never persisted.
    pub session_id: Option<String>,
    pub invocation: String,
    pub breakpoints: BTreeSet<Breakpoint>,
    pub watches: Vec<String>,
}

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Launch")
            .field("rollback", &self.rollback)
            .field("attach", &self.attach)
            .field("breakpoints", &self.breakpoints)
            .finish_non_exhaustive()
    }
}

impl Default for Launch {
    fn default() -> Self {
        Self {
            arguments: vec![],
            rollback: true,
            attach: false,
            session_id: None,
            invocation: String::new(),
            breakpoints: BTreeSet::new(),
            watches: vec![],
        }
    }
}

#[derive(Clone, Debug)]
pub enum Command {
    Start(Launch),
    Continue,
    StepInto,
    StepOver,
    SelectFrame(i32),
    Breakpoint(Breakpoint, bool),
    Watches(Vec<String>),
    Stop,
}

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub level: i32,
    pub oid: u32,
    pub title: String,
    pub line: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Variable {
    pub name: String,
    pub data_type: String,
    pub value: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Pause {
    pub source: Source,
    pub line: usize,
    pub stack: Vec<Frame>,
    pub selected: i32,
    pub variables: Vec<Variable>,
}

#[derive(Clone, Debug, Default)]
pub struct Output {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub summary: String,
}

#[derive(Clone, Debug)]
pub enum Event {
    Ready(Routine),
    Message(String),
    Paused(Pause),
    /// Acknowledge an edit while paused, including rejection (actual server state).
    Breakpoint(Breakpoint, bool),
    Finished(Output),
}

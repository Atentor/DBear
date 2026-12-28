use super::{Command, Event, Profile};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Closed list of providers built into the executable. Never guess the driver
/// for an unknown identifier read from a saved profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Engine {
    #[default]
    PostgreSql,
    Oracle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub list_databases: bool,
    pub pg_maintenance: bool,
    pub pg_backup: bool,
    pub data_pump: bool,
    pub sessions: bool,
    pub grid_edit: bool,
    pub plsql: bool,
    pub designer: bool,
    pub diagram: bool,
}

impl Engine {
    pub const ALL: [Self; 2] = [Self::PostgreSql, Self::Oracle];

    pub const fn label(self) -> &'static str {
        match self {
            Self::PostgreSql => "PostgreSQL",
            Self::Oracle => "Oracle",
        }
    }

    pub const fn default_port(self) -> u16 {
        match self {
            Self::PostgreSql => 5432,
            Self::Oracle => 1521,
        }
    }

    pub const fn capabilities(self) -> Capabilities {
        match self {
            Self::PostgreSql => Capabilities {
                list_databases: true,
                pg_maintenance: true,
                pg_backup: true,
                data_pump: false,
                sessions: true,
                grid_edit: true,
                plsql: false,
                designer: true,
                diagram: true,
            },
            Self::Oracle => Capabilities {
                list_databases: false,
                pg_maintenance: false,
                pg_backup: false,
                data_pump: true,
                sessions: true,
                grid_edit: true,
                plsql: true,
                designer: true,
                diagram: true,
            },
        }
    }

    /// Only for generated ordered SELECTs. Never rewrite arbitrary user SQL.
    pub fn page_sql(self, base: &str, limit: usize, offset: usize) -> String {
        match self {
            Self::PostgreSql => format!("{base}\nLIMIT {limit} OFFSET {offset};"),
            Self::Oracle => format!("{base}\nOFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY"),
        }
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionPurpose {
    Editor,
    Monitor,
}

#[derive(Clone, Copy)]
pub enum QuickQuery {
    Tables,
    Sizes,
}

pub type Wake = Box<dyn Fn() + Send + Sync + 'static>;

/// Provider entry point. SQL templates, connection setup and worker runtime
/// live with the driver, not in the window or an individual tab.
pub trait DatabaseProvider: Sync {
    fn open(
        &self,
        profile: Profile,
        password: String,
        purpose: SessionPurpose,
        wake: Wake,
    ) -> Box<dyn DatabaseSession>;
    fn quick_sql(&self, query: QuickQuery) -> &'static str;
}

/// Non-blocking, single-owner UI endpoint. Each provider owns the connection,
/// its transaction and all cursors on a worker outside the rendering thread.
pub trait DatabaseSession {
    fn send(&self, command: Command) -> Result<(), String>;
    fn try_recv(&self) -> Option<Event>;
    fn cancel(&self);
}

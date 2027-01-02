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
    MySql,
    SqlServer,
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
    pub const ALL: [Self; 4] = [Self::PostgreSql, Self::Oracle, Self::MySql, Self::SqlServer];

    pub const fn label(self) -> &'static str {
        match self {
            Self::PostgreSql => "PostgreSQL",
            Self::Oracle => "Oracle",
            Self::MySql => "MySQL",
            Self::SqlServer => "SQL Server",
        }
    }

    pub const fn default_port(self) -> u16 {
        match self {
            Self::PostgreSql => 5432,
            Self::Oracle => 1521,
            Self::MySql => 3306,
            Self::SqlServer => 1433,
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
            Self::MySql | Self::SqlServer => Capabilities {
                list_databases: true,
                pg_maintenance: false,
                pg_backup: false,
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
        self.page_sql_for(base, limit, offset, false)
    }

    pub fn page_sql_for(
        self,
        base: &str,
        limit: usize,
        offset: usize,
        oracle_legacy: bool,
    ) -> String {
        match self {
            Self::PostgreSql | Self::MySql => format!("{base}\nLIMIT {limit} OFFSET {offset};"),
            Self::Oracle if oracle_legacy => {
                if offset == 0 {
                    return format!("SELECT * FROM (\n{base}\n) WHERE ROWNUM <= {limit}");
                }
                // The explorer projects the physical columns explicitly so that
                // the row number is never part of the returned data.
                let columns = base
                    .strip_prefix("SELECT ")
                    .and_then(|s| {
                        let mut pos = 0;
                        for (kind, part) in crate::oracle_sql::tokens(s) {
                            if kind == crate::oracle_sql::Kind::Word
                                && part.eq_ignore_ascii_case("FROM")
                            {
                                return Some(s[..pos].trim_end());
                            }
                            pos += part.len();
                        }
                        None
                    })
                    .unwrap_or("*");
                let mut index = 0u32;
                let alias = loop {
                    let candidate = format!("DBEAR_ROW_{index}");
                    if !columns.contains(&candidate) {
                        break candidate;
                    }
                    index += 1;
                };
                let end = offset.saturating_add(limit);
                format!(
                    "SELECT {columns} FROM (\nSELECT d.*, ROWNUM {alias} FROM (\n{base}\n) d WHERE ROWNUM <= {end}\n) WHERE {alias} > {offset} ORDER BY {alias}"
                )
            }
            Self::SqlServer | Self::Oracle => {
                format!("{base}\nOFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY")
            }
        }
    }
}

impl fmt::Display for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OracleContext {
    pub schema: String,
    pub roles: Vec<String>,
    pub container: Option<String>,
}

#[derive(Default)]
pub struct CatalogChange {
    pub ddl: bool,
    pub context: Option<Result<OracleContext, String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionPurpose {
    Editor,
    Monitor,
    Catalog(Option<OracleContext>),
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
    fn workspace_quick_sql(&self, query: QuickQuery, _delegated_schema: bool) -> &'static str {
        self.quick_sql(query)
    }
}

/// Non-terminal feedback. Only the normal event stream completes an operation.
pub struct OperationStatus {
    pub message: String,
    pub can_cancel: bool,
}

/// Non-blocking, single-owner UI endpoint. Each provider owns the connection,
/// its transaction and all cursors on a worker outside the rendering thread.
pub trait DatabaseSession {
    /// Internal operations and explicit transaction control use the provider directly.
    fn send(&self, command: Command) -> Result<(), String>;
    /// Apply the editor's transaction mode to this submission on the same session.
    fn send_with_autocommit(&self, command: Command, autocommit: bool) -> Result<(), String>;
    /// GUI-generated SQL carries the immutable login identity of its originating workspace.
    fn send_scoped(
        &self,
        expected: &super::SessionContext,
        command: Command,
        autocommit: Option<bool>,
    ) -> Result<(), String> {
        expected.check_command(&command)?;
        match autocommit {
            Some(mode) => self.send_with_autocommit(command, mode),
            None => self.send(command),
        }
    }
    fn try_recv(&self) -> Option<Event>;
    fn cancel(&self);
    /// Update an additional provider-side guard when the user toggles the IDE lock.
    fn set_read_only(&self, _enabled: bool) {}
    /// Changes observed by the driver, including DDL committed before a
    /// later statement of the same script failed.
    fn take_catalog_change(&self) -> CatalogChange {
        CatalogChange::default()
    }
    fn operation_status(&self) -> Option<OperationStatus> {
        None
    }
}

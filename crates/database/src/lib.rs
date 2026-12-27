//! Types shared by the desktop UI and PostgreSQL worker.
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const MAX_ROWS: usize = 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TlsMode {
    #[default]
    VerifyFull,
    Disable,
}

/// Only nonsecret connection settings can be persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub tls: TlsMode,
    #[serde(default)]
    pub ca_file: String,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            name: String::new(),
            host: String::new(),
            port: 5432,
            database: String::new(),
            user: String::new(),
            tls: TlsMode::default(),
            ca_file: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub version: String,
    pub database: String,
    pub user: String,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub schemas: Vec<Schema>,
}

#[derive(Debug, Clone, Default)]
pub struct Schema {
    pub name: String,
    pub objects: Vec<DbObject>,
}

#[derive(Debug, Clone)]
pub struct DbObject {
    pub name: String,
    pub kind: ObjectKind,
    pub columns: Vec<Column>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ObjectKind {
    Table,
    View,
    MaterializedView,
    ForeignTable,
    Function,
    Procedure,
    Sequence,
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
}

#[derive(Debug, Default)]
pub struct QueryResult {
    pub sets: Vec<ResultSet>,
    pub affected: u64,
    pub elapsed: Duration,
    pub truncated: bool,
}

#[derive(Debug, Default)]
pub struct ResultSet {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

pub enum Command {
    LoadCatalog,
    Execute(String),
}

#[derive(Debug)]
pub enum Event {
    Connected(ServerInfo),
    Catalog(Catalog),
    Finished(QueryResult),
    Error(String),
    Disconnected(String),
}

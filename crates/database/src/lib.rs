//! Contracts shared by the desktop and the database providers.
pub mod admin;
pub mod debug;
mod delivery;
pub use delivery::{FirstPage, PageDelivery};
mod engine;
mod metadata;
pub use metadata::{CatalogScope, RelationSizes, SearchParents};
mod read_budget;
pub use read_budget::ReadBudget;
pub mod mssql_sql;
pub mod mysql_sql;
pub mod oracle_sql;
pub mod postgres_sql;
pub use engine::{
    Capabilities, CatalogChange, DatabaseProvider, DatabaseSession, Engine, OperationStatus,
    OracleContext, QuickQuery, SessionPurpose, Wake,
};
pub use oracle_sql::oracle_statements;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Interactive SQL queries, including each subsequent scroll in the editor.
pub const QUERY_BATCH_SIZE: usize = 100;
/// Retain the larger limit for unpaged results and explicit bulk reads.
pub const MAX_ROWS: usize = 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TlsMode {
    #[default]
    VerifyFull,
    /// Mandatory TLS without CA or hostname validation (PostgreSQL sslmode=require).
    Require,
    Disable,
}

/// Only the choice is persisted. The token follows the in-memory secret path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SqlServerAuth {
    #[default]
    Login,
    Windows,
    Entra,
    /// Use the current Unix Kerberos credential cache. Never reinterpret a
    /// Windows integrated profile as consent to use another identity.
    Kerberos,
}

impl SqlServerAuth {
    pub fn requires_verified_tls(self) -> bool {
        matches!(self, Self::Entra | Self::Kerberos)
    }

    pub fn check_platform(self) -> Result<(), String> {
        match self {
            Self::Windows if !cfg!(windows) => Err(
                "Este perfil usa a conta do Windows. Selecione outro modo de autenticação.".into(),
            ),
            Self::Kerberos if !cfg!(any(target_os = "linux", target_os = "macos")) => Err(
                "Este perfil usa Kerberos no Linux ou macOS. Selecione outro modo de autenticação."
                    .into(),
            ),
            _ => Ok(()),
        }
    }

    fn is_login(&self) -> bool {
        *self == Self::Login
    }
    fn read<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Stored {
            Mode(SqlServerAuth),
            Integrated(bool),
        }
        Ok(match Stored::deserialize(de)? {
            Stored::Mode(mode) => mode,
            Stored::Integrated(true) => Self::Windows,
            Stored::Integrated(false) => Self::Login,
        })
    }
}

/// Only nonsecret connection settings can be persisted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Supplied only to a new worker reconnecting on behalf of an existing workspace.
    #[serde(skip)]
    pub expected_workspace: Option<Box<WorkspaceContext>>,
    /// Profiles written before multi-engine support are PostgreSQL profiles.
    #[serde(default)]
    pub engine: Engine,
    /// Use the locally installed Instant Client instead of the native driver.
    #[serde(default)]
    pub oracle_legacy: bool,
    /// Explicit opt-in for the 10G verifier on native Oracle over verified TCPS.
    #[serde(default)]
    pub oracle_allow_10g: bool,
    /// Interpret database as an Oracle SID. Existing profiles use Service Name.
    #[serde(default)]
    pub oracle_sid: bool,
    /// Trusted Oracle Client location for OCI. Empty enables local discovery.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oracle_client_dir: String,
    /// Local directory containing ewallet.pem. Never persist key material.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub oracle_wallet_dir: String,
    pub name: String,
    /// Identifier for the profile's accent in the desktop workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<u32>,
    pub host: String,
    pub port: u16,
    pub database: String,
    #[serde(default)]
    pub show_all_databases: bool,
    /// Exact identifier selected in the login form. Empty uses the database login default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub schema: String,
    /// Mark an environment explicitly. Never infer it from the profile name.
    #[serde(default)]
    pub production: bool,
    /// Restrict generated write operations in the client. SQL still uses the server's ACL.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
    /// Shared by all editors, designers and data grids on this profile.
    #[serde(default = "default_autocommit")]
    pub autocommit: bool,
    pub user: String,
    pub tls: TlsMode,
    #[serde(default)]
    pub ca_file: String,
    /// Optional paths to the MySQL client's PEM identity. Never persist PEM contents.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mysql_cert_file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mysql_key_file: String,
    #[serde(
        default,
        alias = "sql_server_integrated",
        deserialize_with = "SqlServerAuth::read",
        skip_serializing_if = "SqlServerAuth::is_login"
    )]
    pub sql_server_auth: SqlServerAuth,
    /// Opaque reference to a credential in the operating system's vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential_id: Option<String>,
}

fn default_autocommit() -> bool {
    true
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            expected_workspace: None,
            engine: Engine::default(),
            oracle_legacy: false,
            oracle_allow_10g: false,
            oracle_sid: false,
            oracle_client_dir: String::new(),
            oracle_wallet_dir: String::new(),
            name: String::new(),
            accent: None,
            host: String::new(),
            port: 5432,
            database: String::new(),
            show_all_databases: false,
            schema: String::new(),
            production: false,
            read_only: false,
            autocommit: default_autocommit(),
            user: String::new(),
            tls: TlsMode::default(),
            ca_file: String::new(),
            mysql_cert_file: String::new(),
            mysql_key_file: String::new(),
            sql_server_auth: SqlServerAuth::Login,
            credential_id: None,
        }
    }
}

impl Profile {
    pub fn windows_login(&self) -> bool {
        self.engine == Engine::SqlServer && self.sql_server_auth == SqlServerAuth::Windows
    }
    pub fn integrated_login(&self) -> bool {
        self.windows_login()
            || (self.engine == Engine::SqlServer && self.sql_server_auth == SqlServerAuth::Kerberos)
    }
    pub fn can_login_integrated(&self) -> bool {
        self.integrated_login() && self.sql_server_auth.check_platform().is_ok()
    }
    pub fn sql_server_endpoint(&self) -> Result<(&str, Option<&str>), String> {
        let host = self.host.trim();
        let (host, instance) = host
            .split_once('\\')
            .map_or((host, None), |(h, i)| (h, Some(i)));
        if host.is_empty()
            || host.contains([',', '/', ';', '@', '\0'])
            || host.chars().any(char::is_whitespace)
        {
            return Err(
                r"Informe o host ou servidor\instância. Para porta fixa, use o campo Porta.".into(),
            );
        }
        if let Some(i) = instance
            && (i.is_empty()
                || i.len() > 32
                || i.chars()
                    .any(|c| !c.is_alphanumeric() && !matches!(c, '_' | '$' | '-' | '#')))
        {
            return Err(r"Confira o nome da instância. Exemplo: servidor\SQLEXPRESS.".into());
        }
        if self.sql_server_auth == SqlServerAuth::Kerberos {
            // The Kerberos target is a principal, not an IP, a DNS search
            // suffix or an arbitrary string containing realm delimiters.
            if host.len() > 253
                || !host.contains('.')
                || !host.bytes().any(|c| c.is_ascii_alphabetic())
                || host.split('.').any(|label| {
                    label.is_empty()
                        || label.len() > 63
                        || label.starts_with('-')
                        || label.ends_with('-')
                        || !label
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                })
            {
                return Err("Kerberos exige o nome DNS completo (FQDN) do SQL Server, como sql.empresa.com.".into());
            }
        }
        Ok((if host == "." { "localhost" } else { host }, instance))
    }
    pub fn named_sql_server(&self) -> bool {
        self.engine == Engine::SqlServer && self.host.contains('\\')
    }
    pub fn endpoint_label(&self) -> String {
        if self.named_sql_server() {
            self.host.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
    pub fn check_mysql_identity(&self) -> Result<(), String> {
        let cert = self.mysql_cert_file.as_str();
        let key = self.mysql_key_file.as_str();
        if cert.is_empty() && key.is_empty() {
            return Ok(());
        }
        if self.engine != Engine::MySql || self.tls != TlsMode::VerifyFull {
            return Err(
                "O certificado de cliente MySQL exige TLS com verificação de certificado e host."
                    .into(),
            );
        }
        if [cert, key].iter().any(|p| {
            !std::path::Path::new(p).is_absolute()
                || p.replace('/', "\\").starts_with(r"\\")
                || p.contains(['\n', '\r', '\0'])
        }) {
            return Err(
                "Selecione arquivos locais para o certificado e a chave privada do cliente MySQL."
                    .into(),
            );
        }
        Ok(())
    }

    pub fn check_oracle_wallet(&self) -> Result<(), String> {
        let dir = self.oracle_wallet_dir.trim();
        if dir.is_empty() {
            return Ok(());
        }
        if self.engine != Engine::Oracle || self.oracle_legacy || self.tls != TlsMode::VerifyFull {
            return Err("Oracle Wallet exige TCPS verificado no driver nativo.".into());
        }
        if !self.ca_file.trim().is_empty() {
            return Err("Escolha entre a pasta Oracle Wallet e o arquivo de CA separado.".into());
        }
        if !std::path::Path::new(dir).is_absolute() || dir.replace('/', "\\").starts_with(r"\\") {
            return Err("Selecione uma pasta local confiável com ewallet.pem.".into());
        }
        Ok(())
    }

    pub fn verify_workspace(&self, actual: &WorkspaceContext) -> Result<(), String> {
        if self
            .expected_workspace
            .as_deref()
            .is_some_and(|expected| expected != actual)
        {
            return Err(format!(
                "O destino, usuário, schema ou search_path da nova sessão difere do workspace {}.",
                self.name
            ));
        }
        Ok(())
    }

    /// Profile eligibility only. The driver must verify the actual transport.
    pub fn can_allow_oracle_10g(&self) -> bool {
        self.engine == Engine::Oracle && !self.oracle_legacy && self.tls == TlsMode::VerifyFull
    }
}

/// Immutable identity established by the physical database session at login.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceContext {
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    pub oracle_sid: bool,
    pub search_path: Option<String>,
    /// Initial current_user when distinct from session_user (PostgreSQL),
    /// or the active roles at login on MySQL 8+.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effective_role: Option<String>,
    /// MySQL sessions behind the same hostname can land on different instances.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mysql_server_uuid: Option<String>,
    #[serde(default)]
    pub sql_server_instance: Option<String>,
    /// Oracle multitenant container, when supported by the server.
    #[serde(default)]
    pub container: Option<String>,
    pub database: String,
    pub user: String,
    pub schema: String,
}

impl WorkspaceContext {
    pub fn from_login(profile: &Profile, database: String, user: String, schema: String) -> Self {
        Self {
            engine: profile.engine,
            host: profile.host.clone(),
            port: profile.port,
            oracle_sid: profile.oracle_sid,
            database,
            user,
            schema,
            ..Self::default()
        }
    }
    pub fn check_owner(&self, owner: &str) -> Result<(), String> {
        if !owner.is_empty() && owner == self.schema {
            Ok(())
        } else {
            Err(format!(
                "O objeto pertence ao schema {owner}. O workspace está vinculado a {}.",
                self.schema
            ))
        }
    }

    pub fn check_scope(&self, scope: &CatalogScope) -> Result<(), String> {
        match scope {
            CatalogScope::Group(owner, _) | CatalogScope::Object(owner, ..) => {
                self.check_owner(owner)
            }
            CatalogScope::Lookup {
                schema: Some(owner),
                ..
            } => self.check_owner(owner),
            CatalogScope::Search(_, owners) => owners.iter().try_for_each(|s| self.check_owner(s)),
            _ => Ok(()),
        }
    }

    pub fn check_command(&self, command: &Command) -> Result<(), String> {
        match command {
            Command::LoadMetadata(scope) => self.check_scope(scope),
            Command::SaveGrid(batch) => self.check_owner(&batch.target.schema),
            Command::ApplyTableDdl { schema, .. } | Command::ReplaceDefinition { schema, .. } => {
                self.check_owner(schema)
            }
            _ => Ok(()),
        }
    }
}

/// An opaque handle shared only by the worker and the owner of this physical login.
/// A reconnect to the same endpoint allocates a new handle.
#[derive(Clone, Debug)]
pub struct SessionContext(std::sync::Arc<WorkspaceContext>);

impl From<WorkspaceContext> for SessionContext {
    fn from(workspace: WorkspaceContext) -> Self {
        Self(std::sync::Arc::new(workspace))
    }
}

impl SessionContext {
    pub fn same_session(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
    pub fn workspace(&self) -> &WorkspaceContext {
        &self.0
    }
}

impl std::ops::Deref for SessionContext {
    type Target = WorkspaceContext;
    fn deref(&self) -> &Self::Target {
        self.workspace()
    }
}

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub version: String,
    pub context: SessionContext,
    pub oracle_context: Option<OracleContext>,
    /// Time to open and authenticate the connection before catalog discovery.
    pub connect_elapsed: Duration,
}

impl std::ops::Deref for ServerInfo {
    type Target = WorkspaceContext;
    fn deref(&self) -> &Self::Target {
        &self.context
    }
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    /// None is a complete snapshot. Empty groups are tracked independently
    /// from groups for which no request has been made yet.
    pub partial: Option<std::collections::HashSet<CatalogScope>>,
    /// Only allocated for PostgreSQL snapshots that request size labels.
    pub relation_sizes: Option<Box<RelationSizes>>,
    /// Search results are hints for lazy expansion, never actual object details.
    pub search_parents: Option<Box<SearchParents>>,
    pub engine: Engine,
    /// Target the legacy SQL dialect of pre-12c servers, independent of transport.
    pub oracle_legacy: bool,
    /// COMPATIBLE when visible in the Oracle dictionary, e.g. 120200.
    pub oracle_compatible: Option<u32>,
    /// Segment sizes outside the login schema require DBA_SEGMENTS privileges.
    pub oracle_delegated_schema: bool,
    pub default_schema: String,
    pub databases: Vec<String>,
    /// Provider version number. Zero until the first catalog load.
    pub server_version_num: u32,
    pub schemas: Vec<Schema>,
    pub sections: Sections,
    /// Column types available to this role, separate from the explorer tree.
    pub field_types: Vec<FieldType>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldType {
    pub schema: String,
    pub name: String,
    /// The server has an array type corresponding to this scalar type.
    pub array: bool,
    pub enum_labels: Vec<String>,
}

pub type Sections = std::collections::BTreeMap<String, Vec<String>>;

#[derive(Debug, Clone, Default)]
pub struct Schema {
    pub name: String,
    pub objects: Vec<DbObject>,
}

#[derive(Debug, Clone)]
pub struct DbObject {
    /// Native identity scoped to a profile and object kind (PostgreSQL OID or Oracle OBJECT_ID).
    pub oid: u32,
    pub name: String,
    pub kind: ObjectKind,
    /// Raw pg_proc identifier. Quote separately from its schema when composing SQL.
    pub routine_name: Option<String>,
    pub return_type: Option<String>,
    /// Input signature for DDL on an existing routine, without parentheses.
    /// Ordered-set aggregates use the abbreviated identity accepted by ALTER/DROP.
    /// This is neither a call expression nor a CREATE declaration.
    pub routine_args: Option<String>,
    pub is_domain: bool,
    pub ordered_set: bool,
    pub columns: Vec<Column>,
    pub table_options: Option<TableOptions>,
    pub size: Option<String>,
    pub sections: Sections,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableOptions {
    pub owner: String,
    pub comment: String,
    pub tablespace: String,
    pub row_security: bool,
    pub force_security: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ObjectKind {
    Table,
    View,
    MaterializedView,
    ForeignTable,
    Function,
    Procedure,
    Sequence,
    Index,
    DataType,
    Aggregate,
    Package,
    PackageBody,
    Synonym,
    Trigger,
    Event,
}

#[derive(Debug, Clone)]
pub struct Column {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    pub details: ColumnDetails,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColumnDetails {
    /// PostgreSQL physical column, including any gaps left by DROP COLUMN.
    pub attnum: i32,
    /// Raw catalog identity, independent of search_path and format_type aliases.
    /// An array refers to its element. A domain retains its own identity.
    pub type_schema: String,
    pub type_name: String,
    pub is_array: bool,
    pub identity: String,
    pub generated: String,
    /// The expression for the default, or for a generated column.
    pub default_sql: Option<String>,
    pub comment: String,
}

/// The worker owns the portal. Dropping this handle releases it even when
/// the tab is closed without sending another command.
#[derive(Debug)]
pub struct GridCursor {
    pub id: u64,
    pub lease: tokio::sync::oneshot::Sender<()>,
}

#[derive(Debug, Default)]
pub struct QueryResult {
    /// A single read query, even when its cursor is already exhausted.
    pub read_query: bool,
    /// Oracle locators belong to this result, independently of the paging cursor.
    pub pending_lobs: Option<GridCursor>,
    /// Memory retained in loaded grids. Released when the result is replaced or closed.
    pub budget: ReadBudget,
    pub notices: String,
    pub sets: Vec<ResultSet>,
    pub cursor: Option<GridCursor>,
    /// Only UI data queries carry column provenance or a read-only reason.
    pub grid: Option<Result<GridTarget, String>>,
    pub affected: u64,
    pub elapsed: Duration,
    pub truncated: bool,
}

#[derive(Debug)]
pub struct LobValue {
    pub row: usize,
    pub col: usize,
    pub value: String,
}

#[derive(Debug, Default)]
pub struct ResultSet {
    pub columns: Vec<String>,
    /// Native type names in projection order, when available.
    pub column_types: Vec<String>,
    /// Physical constraints, independent of the key chosen for saving edits.
    pub column_keys: Vec<ColumnKeys>,
    pub rows: Vec<Vec<Option<String>>>,
}

#[derive(Debug, Default)]
pub struct ColumnKeys {
    pub primary: bool,
    pub references: Vec<ForeignReference>,
}

#[derive(Debug)]
pub struct ForeignReference {
    pub oid: u32,
    pub schema: String,
    pub table: String,
    pub column: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridTarget {
    pub oid: u32,
    pub schema: String,
    pub table: String,
    /// Ordered like the projection. Names here are physical, not aliases.
    pub columns: Vec<GridColumn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridColumn {
    pub name: String,
    /// Physical column number (attnum or COLUMN_ID). Never use a projection index here.
    pub attnum: i16,
    pub key: bool,
    pub generated: bool,
    pub defaulted: bool,
    pub data_type: String,
    pub nullable: bool,
}

#[derive(Debug)]
pub struct GridBatch {
    pub target: GridTarget,
    pub changes: Vec<GridChange>,
}

/// An absent field on insert requests DEFAULT. An explicit None means SQL NULL.
#[derive(Debug)]
pub enum GridChange {
    Insert {
        values: Vec<(usize, Option<String>)>,
    },
    Update {
        original: Vec<Option<String>>,
        values: Vec<(usize, Option<String>)>,
    },
    Delete {
        original: Vec<Option<String>>,
    },
}

#[derive(Debug)]
pub struct GridSaved {
    pub rows: Vec<Option<Vec<Option<String>>>>,
    pub in_transaction: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SessionDiagnostics {
    pub blockers: Vec<Blocker>,
    pub wait_ms: Option<i64>,
    pub transaction_ms: Option<i64>,
    pub object: Option<String>,
    pub container: Option<String>,
    pub previous_sql: bool,
    pub control_unavailable: Option<String>,
    pub cancel_unavailable: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Blocker {
    pub instance: Option<i32>,
    pub pid: i32,
}

#[derive(Clone, Debug, Default)]
pub struct SessionActivity {
    pub diagnostics: SessionDiagnostics,
    pub oracle: Option<OracleSession>,
    pub pid: i32,
    pub is_current: bool,
    pub same_database_and_user: bool,
    pub user: Option<String>,
    pub database: Option<String>,
    pub application: Option<String>,
    pub state: Option<String>,
    pub query: Option<String>,
    pub backend_type: Option<String>,
    pub client_addr: Option<String>,
    pub client_hostname: Option<String>,
    pub client_port: Option<i32>,
    pub backend_start: Option<String>,
    pub xact_start: Option<String>,
    pub query_start: Option<String>,
    pub state_change: Option<String>,
    pub wait_event_type: Option<String>,
    pub wait_event: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionAction {
    CancelQuery,
    Terminate,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OracleSession {
    pub legacy: bool,
    pub instance: i32,
    pub serial: i32,
    pub sql_id: Option<String>,
    pub execution: Option<i64>,
    pub child: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTarget {
    pub oracle: Option<OracleSession>,
    pub pid: i32,
    pub backend_start: String,
    pub query_start: Option<String>,
}

impl SessionActivity {
    pub fn plan_target(&self) -> Option<SessionTarget> {
        if self.oracle.is_some() {
            let id = self.oracle.as_ref()?;
            if self.is_current || id.sql_id.is_none() || id.child.is_none() {
                return None;
            }
            // DISPLAY_CURSOR reads the existing cursor under the monitor's own
            // privileges. Never use another user's SQL as an EXPLAIN statement.
            return Some(SessionTarget {
                oracle: self.oracle.clone(),
                pid: self.pid,
                backend_start: self.backend_start.clone()?,
                query_start: self.query_start.clone(),
            });
        }
        if !self.same_database_and_user || self.query.as_deref().is_none_or(str::is_empty) {
            return None;
        }
        let mut target = self.target(SessionAction::Terminate)?;
        target.query_start = Some(self.query_start.clone()?);
        Some(target)
    }

    pub fn target(&self, action: SessionAction) -> Option<SessionTarget> {
        if self.is_current
            || self.diagnostics.control_unavailable.is_some()
            || !matches!(
                (&self.oracle, self.backend_type.as_deref()),
                (None, Some("client backend")) | (Some(_), Some("USER"))
            )
        {
            return None;
        }
        let query_start = match action {
            SessionAction::CancelQuery if self.diagnostics.cancel_unavailable.is_some() => {
                return None;
            }
            SessionAction::CancelQuery if self.state.as_deref() == Some("active") => {
                Some(self.query_start.clone()?)
            }
            SessionAction::CancelQuery => return None,
            SessionAction::Terminate => None,
        };
        Some(SessionTarget {
            oracle: self.oracle.clone(),
            pid: self.pid,
            backend_start: self.backend_start.clone()?,
            query_start,
        })
    }
}

pub enum Command {
    LoadCatalog,
    LoadMetadata(CatalogScope),
    /// Round trip on this physical session without SQL, cursor or transaction changes.
    Ping,
    /// Check the user's transaction without disturbing a paginated result.
    CheckTransaction,
    ListDatabases,
    ListSessions,
    ControlSession(SessionTarget, SessionAction),
    ExplainSession(SessionTarget),
    /// A single statement selected in an editor. Only a monitor may accept this.
    ExplainSelection {
        sql: String,
        measure: bool,
    },
    Execute(String),
    /// Generated changes must respect the active tab transaction on this profile.
    ApplyDdl(String),
    /// PostgreSQL table changes bind to the relation selected in the designer.
    ApplyTableDdl {
        sql: String,
        schema: String,
        table: String,
        oid: u32,
        column: Option<(String, i32)>,
    },
    /// PostgreSQL definition loaded by the inspector for one existing object.
    ReplaceDefinition {
        sql: String,
        original: std::sync::Arc<String>,
        query: String,
        schema: String,
        oid: u32,
    },
    GridQuery(String),
    Interactive {
        sql: String,
        script: bool,
        delivery: PageDelivery,
    },
    LoadLobs(u64),
    /// Transfer a single deferred Oracle locator into an atomic local file.
    SaveLob(LobExport),
    /// PostgreSQL: execute the whole editor script once, without an implicit cursor.
    GridScript(String),
    FetchRows(GridCursor),
    /// One larger batch from the same cursor for Show all or CSV export.
    FetchBulkBatch(GridCursor),
    /// The consumer writes a batch to disk and releases it before asking for more.
    FetchExportBatch(GridCursor),
    /// A table browser query, already paginated using the provider's dialect.
    TableData(String),
    SaveGrid(GridBatch),
}

#[derive(Debug)]
pub struct LobExport {
    pub id: u64,
    pub row: usize,
    pub column: usize,
    pub path: std::path::PathBuf,
}

#[derive(Debug)]
pub enum Event {
    Connected(ServerInfo),
    /// The server answered a Ping on the original session.
    Pong,
    TransactionOpen(bool),
    TransactionAborted,
    Databases(Vec<String>),
    Sessions(Vec<SessionActivity>),
    SessionControlled,
    SessionPlan(Vec<String>),
    Catalog(Catalog),
    Finished(QueryResult),
    LobsLoaded {
        id: u64,
        cells: Vec<LobValue>,
    },
    LobSaved {
        id: u64,
        bytes: u64,
    },
    GridSaved(GridSaved),
    GridSaveUncertain(String),
    Error(String),
    Disconnected(String),
}

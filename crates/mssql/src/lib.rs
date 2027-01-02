//! SQL Server. One TDS connection per workspace session, owned by its worker.
pub mod admin;
pub mod backup;
mod catalog;
mod grid;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod kerberos;
mod query;
mod sessions;
pub use catalog::{column_fingerprint, module_ddl};

use database::{
    CatalogChange, CatalogScope, Command, DatabaseProvider, DatabaseSession, Engine, Event,
    Profile, QuickQuery, ServerInfo, SessionContext, SessionPurpose, SqlServerAuth, TlsMode, Wake,
    WorkspaceContext, mssql_sql::literal,
};
use mssql_rs::{AuthMethod, Config, EncryptionLevel, TdsClient as Client};
use mssql_tds::core::CancelHandle;
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

pub struct Provider;
impl DatabaseProvider for Provider {
    fn open(
        &self,
        profile: Profile,
        password: String,
        purpose: SessionPurpose,
        wake: Wake,
    ) -> Box<dyn DatabaseSession> {
        Box::new(Session::start(profile, password, purpose, wake))
    }
    fn quick_sql(&self, query: QuickQuery) -> &'static str {
        match query {
            QuickQuery::Tables => {
                "SELECT SCHEMA_NAME(t.schema_id) AS [schema], t.name, t.create_date, t.modify_date\nFROM sys.tables t WHERE t.is_ms_shipped = 0\nORDER BY 1, 2;"
            }
            QuickQuery::Sizes => {
                "SELECT SCHEMA_NAME(t.schema_id) AS [schema], t.name, SUM(CASE WHEN p.index_id < 2 THEN p.row_count ELSE 0 END) AS [rows],\n       SUM(p.reserved_page_count)/128.0 AS [MiB]\nFROM sys.tables t JOIN sys.dm_db_partition_stats p ON p.object_id=t.object_id\nGROUP BY t.schema_id,t.name ORDER BY [MiB] DESC;"
            }
        }
    }
}

fn error(e: impl std::fmt::Display) -> String {
    format!("SQL Server · {e}")
}
fn config(profile: &Profile, password: String) -> Result<Config, String> {
    if profile.host.trim().is_empty() || profile.port == 0 || profile.database.trim().is_empty() {
        return Err("Informe host, porta e banco do SQL Server.".into());
    }
    profile.sql_server_auth.check_platform()?;
    let (host, instance) = profile.sql_server_endpoint()?;
    let auth = match profile.sql_server_auth {
        SqlServerAuth::Windows => AuthMethod::integrated(),
        SqlServerAuth::Kerberos => {
            if profile.tls != TlsMode::VerifyFull {
                return Err("Kerberos exige TLS com verificação de certificado e host.".into());
            }
            if profile.credential_id.is_some() || !password.is_empty() {
                return Err(
                    "Kerberos usa apenas o ticket do sistema. Remova a senha do perfil.".into(),
                );
            }
            AuthMethod::integrated()
        }
        SqlServerAuth::Entra => {
            if profile.tls != TlsMode::VerifyFull
                || password.trim().is_empty()
                || profile.credential_id.is_some()
            {
                return Err(
                    "O Microsoft Entra exige um token de acesso temporário e TLS verificado."
                        .into(),
                );
            }
            AuthMethod::aad_token(password.trim())
        }
        SqlServerAuth::Login => {
            if profile.user.trim().is_empty() {
                return Err("Informe o login do SQL Server.".into());
            }
            AuthMethod::sql_server(profile.user.clone(), password)
        }
    };
    let mut cfg = Config::new();
    cfg.host(host)
        .database(profile.database.clone())
        .application_name("DBear")
        .authentication(auth);
    if let Some(name) = instance {
        cfg.instance_name(name);
    } else {
        cfg.port(profile.port);
    }
    match profile.tls {
        TlsMode::VerifyFull => {
            cfg.encryption(EncryptionLevel::Required);
            if !profile.ca_file.trim().is_empty() {
                cfg.trust_cert_ca(profile.ca_file.trim());
            }
        }
        TlsMode::Require => {
            cfg.encryption(EncryptionLevel::Required).trust_cert();
        }
        TlsMode::Disable => {
            cfg.encryption(EncryptionLevel::Off);
        }
    }
    Ok(cfg)
}

const IDENTITY: &str="SELECT DB_NAME(), SUSER_SNAME(), USER_NAME(), SCHEMA_NAME(),
    CONVERT(nvarchar(256),SERVERPROPERTY('ServerName')), CONVERT(nvarchar(128),SERVERPROPERTY('ProductVersion')),
    CONVERT(nvarchar(128),SERVERPROPERTY('Edition')), @@SPID";
async fn identity(conn: &mut Client) -> Result<Vec<String>, String> {
    let r = query::rows(conn, IDENTITY).await?;
    r.rows
        .into_iter()
        .next()
        .filter(|r| r.len() == 8)
        .and_then(|row| row.into_iter().collect())
        .ok_or("O SQL Server não informou a identidade da sessão.".into())
}
async fn connect(
    profile: &Profile,
    password: String,
) -> Result<(Client, ServerInfo, String), String> {
    let start = Instant::now();
    let cfg = config(profile, password)?;
    // Follow mssql-rs Client::connect with transparent recovery disabled.
    // Only DBear may replace a lost editor session, after checking its work.
    let mut ctx = cfg.to_client_context();
    ctx.connect_retry_count = 0;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let kerberos = kerberos::install(profile, &mut ctx)?;
    let mut conn =
        mssql_tds::connection_provider::tds_connection_provider::TdsConnectionProvider {}
            .create_client(ctx, &cfg.datasource_string(), None)
            .await
            .map_err(error)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(provider) = kerberos {
        provider.verify()?;
    }
    query::rows(&mut conn,"SET QUOTED_IDENTIFIER ON; SET ANSI_NULLS ON; SET ANSI_WARNINGS ON; SET ANSI_PADDING ON; SET ARITHABORT ON; SET CONCAT_NULL_YIELDS_NULL ON; SET NUMERIC_ROUNDABORT OFF").await?;
    let id = identity(&mut conn).await?;
    let schema = if profile.schema.is_empty() {
        id[3].clone()
    } else {
        let result = query::rows(
            &mut conn,
            &format!(
                "SELECT SCHEMA_NAME(SCHEMA_ID({}))",
                literal(&profile.schema)
            ),
        )
        .await?;
        result
            .rows
            .first()
            .and_then(|r| r[0].clone())
            .ok_or("O schema informado não está disponível para este usuário.")?
    };
    let mut workspace = WorkspaceContext::from_login(profile, id[0].clone(), id[1].clone(), schema);
    workspace.effective_role = Some(id[2].clone());
    workspace.sql_server_instance = Some(id[4].clone());
    profile.verify_workspace(&workspace)?;
    let info = ServerInfo {
        version: format!("SQL Server {} · {}", id[5], id[6]),
        context: workspace.into(),
        oracle_context: None,
        connect_elapsed: start.elapsed(),
    };
    Ok((conn, info, id[7].clone()))
}

#[derive(Default)]
struct Control {
    handle: CancelHandle,
    cancelled: AtomicBool,
}
impl Control {
    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            Err("Operação cancelada.".into())
        } else {
            Ok(())
        }
    }
}
struct Request {
    expected: Option<SessionContext>,
    command: Command,
    autocommit: bool,
    read_only: bool,
    control: Arc<Control>,
}
struct Session {
    monitor: bool,
    read_only: Cell<bool>,
    ready: Cell<bool>,
    closed: Cell<bool>,
    pending: RefCell<Option<Arc<Control>>>,
    requests: mpsc::Sender<Request>,
    events: mpsc::Receiver<(Event, bool)>,
    ddl: Cell<bool>,
}
struct Worker {
    conn: Client,
    context: SessionContext,
    spid: String,
    show_all: bool,
    cursor: query::Cursors,
    ddl: bool,
}
impl Session {
    fn start(profile: Profile, password: String, purpose: SessionPurpose, wake: Wake) -> Self {
        let monitor = purpose == SessionPurpose::Monitor;
        let read_only = Cell::new(profile.read_only);
        let (requests, inbox) = mpsc::channel::<Request>();
        let (sender, events) = mpsc::channel();
        let initial = sender.clone();
        let report = sender.clone();
        let wake = Arc::new(wake);
        let notify = wake.clone();
        let run = move || -> Result<(), String> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(error)?;
            let (conn, info, spid) = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(15), connect(&profile, password))
                    .await
                    .map_err(|_| "Tempo limite ao conectar ao SQL Server.")?
            })?;
            let mut worker = Worker {
                conn,
                context: info.context.clone(),
                spid,
                show_all: profile.show_all_databases,
                cursor: Default::default(),
                ddl: false,
            };
            if sender.send((Event::Connected(info), false)).is_err() {
                return Ok(());
            }
            wake();
            loop {
                worker.cursor.retain(|_, cursor| !cursor.released());
                let req = if !worker.cursor.is_empty() {
                    match inbox.recv_timeout(Duration::from_secs(1)) {
                        Ok(q) => q,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => break,
                    }
                } else if let Ok(q) = inbox.recv() {
                    q
                } else {
                    break;
                };
                let probe = matches!(req.command, Command::Ping | Command::CheckTransaction);
                worker.ddl = false;
                let interruptible = matches!(
                    req.command,
                    Command::LoadCatalog
                        | Command::LoadMetadata(_)
                        | Command::ListDatabases
                        | Command::ListSessions
                        | Command::ExplainSession(_)
                        | Command::TableData(_)
                        | Command::Interactive { .. }
                        | Command::GridQuery(_)
                        | Command::GridScript(_)
                        | Command::ApplyTableDdl { .. }
                );
                let result = if interruptible {
                    rt.block_on(
                        query::READ_CONTROL.scope(req.control.clone(), worker.dispatch(req)),
                    )
                } else {
                    rt.block_on(worker.dispatch(req))
                };
                let event = match result {
                    Ok(ev) => ev,
                    Err(e) if probe || worker.conn.is_connection_dead() => return Err(e),
                    Err(e) => Event::Error(e),
                };
                if sender.send((event, worker.ddl)).is_err() {
                    break;
                }
                wake();
                if worker.conn.is_connection_dead() {
                    return Err("A sessão do SQL Server foi encerrada.".into());
                }
            }
            Ok(())
        };
        let started = std::thread::Builder::new()
            .name("sql-server".into())
            .spawn(move || {
                if let Err(e) = run() {
                    let _ = report.send((Event::Disconnected(e), false));
                    notify();
                }
            });
        if let Err(e) = started {
            let _ = initial.send((Event::Disconnected(e.to_string()), false));
        }
        Self {
            monitor,
            read_only,
            ready: Cell::new(false),
            closed: Cell::new(false),
            pending: RefCell::default(),
            requests,
            events,
            ddl: Cell::new(false),
        }
    }
    fn submit(
        &self,
        expected: Option<SessionContext>,
        command: Command,
        autocommit: bool,
    ) -> Result<(), String> {
        if !self.ready.get() {
            return Err("Aguarde a conexão e a conclusão da operação atual.".into());
        }
        if self.monitor
            != matches!(
                command,
                Command::ListSessions
                    | Command::ControlSession(..)
                    | Command::ExplainSession(_)
                    | Command::ExplainSelection { .. }
            )
        {
            return Err("Operação incompatível com o tipo de sessão SQL Server.".into());
        }
        if self.read_only.get()
            && matches!(
                command,
                Command::ControlSession(..) | Command::ExplainSelection { measure: true, .. }
            )
        {
            return Err(
                "Controle e medição de sessões indisponíveis em modo somente leitura.".into(),
            );
        }
        let control = Arc::new(Control::default());
        self.requests
            .send(Request {
                expected,
                command,
                autocommit,
                read_only: self.read_only.get(),
                control: control.clone(),
            })
            .map_err(|_| "A sessão SQL Server foi encerrada.")?;
        self.ready.set(false);
        self.pending.replace(Some(control));
        Ok(())
    }
}
impl DatabaseSession for Session {
    fn send(&self, command: Command) -> Result<(), String> {
        self.submit(None, command, true)
    }
    fn send_with_autocommit(&self, command: Command, mode: bool) -> Result<(), String> {
        self.submit(None, command, mode)
    }
    fn send_scoped(
        &self,
        expected: &SessionContext,
        command: Command,
        mode: Option<bool>,
    ) -> Result<(), String> {
        expected.check_command(&command)?;
        self.submit(Some(expected.clone()), command, mode.unwrap_or(true))
    }
    fn try_recv(&self) -> Option<Event> {
        if self.closed.get() {
            return None;
        }
        let (event, ddl) = match self.events.try_recv() {
            Ok(msg) => msg,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(_) => (
                Event::Disconnected("A sessão SQL Server foi interrompida.".into()),
                false,
            ),
        };
        self.closed.set(matches!(event, Event::Disconnected(_)));
        self.ready.set(!self.closed.get());
        self.pending.take();
        self.ddl.set(self.ddl.get() || ddl);
        Some(event)
    }
    fn set_read_only(&self, enabled: bool) {
        self.read_only.set(enabled);
    }
    fn cancel(&self) {
        if let Some(control) = self.pending.borrow().clone()
            && !control.cancelled.swap(true, Ordering::AcqRel)
        {
            control.handle.cancel();
        }
    }
    fn take_catalog_change(&self) -> CatalogChange {
        CatalogChange {
            ddl: self.ddl.take(),
            context: None,
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Worker {
    async fn dispatch(&mut self, req: Request) -> Result<Event, String> {
        let Request {
            expected,
            command,
            autocommit,
            read_only,
            control,
        } = req;
        let conn = &mut self.conn;
        let context = &self.context;
        let show_all = self.show_all;
        let cursor = &mut self.cursor;
        let ddl = &mut self.ddl;
        control.check()?;
        if expected.as_ref().is_some_and(|e| !context.same_session(e)) {
            return Err("A sessão SQL Server pertence a outro workspace.".into());
        }
        context.check_command(&command)?;
        let write = matches!(
            command,
            Command::SaveGrid(_)
                | Command::ApplyDdl(_)
                | Command::ApplyTableDdl { .. }
                | Command::ReplaceDefinition { .. }
        );
        if read_only
            && (write
                || matches!(
                    command,
                    Command::ControlSession(..) | Command::ExplainSelection { measure: true, .. }
                ))
        {
            return Err("Conexão somente leitura.".into());
        }
        if expected.is_some()
            || write
            || matches!(
                command,
                Command::LoadCatalog | Command::LoadMetadata(_) | Command::TableData(_)
            )
        {
            let id = identity(conn).await?;
            if id[0] != context.database
                || id[1] != context.user
                || Some(&id[2]) != context.effective_role.as_ref()
                || Some(&id[4]) != context.sql_server_instance.as_ref()
                || id[7] != self.spid
            {
                return Err(format!(
                    "Banco, sessão ou usuário alterado. Restaure o contexto de {} ou reconecte.",
                    context.database
                ));
            }
        }
        let (command, delivery) = command.into_request(Engine::SqlServer);
        match command {
            Command::Ping | Command::CheckTransaction => {
                let status = tokio::time::timeout(
                    Duration::from_secs(8),
                    query::rows(
                        conn,
                        "SELECT @@SPID, CASE WHEN @@TRANCOUNT=0 THEN 0 ELSE XACT_STATE() END",
                    ),
                )
                .await
                .map_err(|_| "Tempo limite ao verificar a sessão SQL Server.")??;
                let row = status.rows.first().ok_or("Sessão não encontrada.")?;
                if row[0].as_ref() != Some(&self.spid) {
                    return Err("Identificador da sessão SQL Server alterado.".into());
                }
                return Ok(if matches!(command, Command::Ping) {
                    Event::Pong
                } else if row[1].as_deref() == Some("-1") {
                    Event::TransactionAborted
                } else {
                    Event::TransactionOpen(row[1].as_deref() == Some("1"))
                });
            }
            Command::FetchRows(handle) => {
                return query::fetch(cursor, handle, database::QUERY_BATCH_SIZE);
            }
            Command::FetchBulkBatch(handle) | Command::FetchExportBatch(handle) => {
                return query::fetch(cursor, handle, database::MAX_ROWS);
            }
            _ => {}
        }
        let mut grid = false;
        let mut table_data = false;
        let sql = match command {
            Command::LoadCatalog | Command::LoadMetadata(_) => {
                let scope = if let Command::LoadMetadata(scope) = command {
                    scope
                } else {
                    CatalogScope::Full
                };
                let mut cat = catalog::load(conn, &context.schema, &scope).await?;
                if show_all && matches!(scope, CatalogScope::Full | CatalogScope::Roots) {
                    cat.databases = catalog::databases(conn).await?;
                }
                return Ok(Event::Catalog(cat));
            }
            Command::ListDatabases => return catalog::databases(conn).await.map(Event::Databases),
            Command::ListSessions => return sessions::list(conn).await,
            Command::ControlSession(target, action) => {
                return sessions::control(conn, target, action).await;
            }
            Command::ExplainSession(target) => return sessions::explain(conn, target).await,
            Command::ExplainSelection { sql, measure } => {
                return sessions::selection(conn, &sql, measure, &control).await;
            }
            Command::SaveGrid(batch) => return grid::save(conn, batch, autocommit, &control).await,
            Command::ReplaceDefinition {
                sql,
                original,
                query,
                schema,
                oid,
            } => {
                control.check()?;
                if !autocommit {
                    query::begin(conn).await?;
                }
                let definition =
                    catalog::replace_definition(conn, &schema, &query, &original, oid, &sql)
                        .await?;
                *ddl = true;
                return Ok(query::definition(definition, false));
            }
            Command::ApplyTableDdl {
                schema,
                table,
                oid,
                column,
                sql,
            } => {
                control.check()?;
                catalog::verify_table(conn, &schema, &table, oid, column).await?;
                sql
            }
            Command::ApplyDdl(sql) => sql,
            Command::GridQuery(sql) | Command::GridScript(sql) => {
                grid = true;
                sql
            }
            Command::TableData(sql) => {
                table_data = true;
                grid = true;
                sql
            }
            Command::Execute(sql) => sql,
            _ => return Err("Operação indisponível no SQL Server.".into()),
        };
        if sql.starts_with("/*dbear:edit-mssql*/") {
            let (_, definition) = catalog::edit_definition(conn, &context.schema, &sql).await?;
            return Ok(query::definition(definition, true));
        }
        query::Run {
            context,
            read_only,
            delivery,
            autocommit,
            grid,
            table_data,
            control: &control,
            ddl,
            cursor,
        }
        .execute(conn, &sql)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_server_kerberos_requires_fqdn_verified_tls_and_no_password() {
        let mut p = Profile {
            engine: Engine::SqlServer,
            sql_server_auth: SqlServerAuth::Kerberos,
            port: 1433,
            database: "master".into(),
            ..Default::default()
        };
        for host in [
            "localhost",
            ".",
            "127.0.0.1",
            "[::1]",
            "sql..test",
            "sql:99.test",
            "sql.dbear.test@REALM",
            "user/host.test",
        ] {
            p.host = host.into();
            assert!(p.sql_server_endpoint().is_err(), "{host}");
        }
        p.host = "sql.dbear.test".into();
        assert_eq!(p.sql_server_endpoint().unwrap(), ("sql.dbear.test", None));
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), p);
        assert!(p.integrated_login() && !p.windows_login());
        assert_eq!(
            config(&p, String::new()).is_ok(),
            cfg!(any(target_os = "linux", target_os = "macos"))
        );
        assert!(config(&p, "old-secret".into()).is_err());
        p.credential_id = Some("stale-vault-entry".into());
        assert!(config(&p, String::new()).is_err());
        p.credential_id = None;
        for tls in [TlsMode::Disable, TlsMode::Require] {
            p.tls = tls;
            assert!(config(&p, String::new()).is_err());
        }
    }

    #[test]
    fn sql_server_auth_and_instance_reach_the_microsoft_driver() {
        let mut p = Profile {
            engine: Engine::SqlServer,
            port: 1433,
            database: "test".into(),
            host: r"sql\SQLEXPRESS".into(),
            user: "local".into(),
            ..Default::default()
        };
        let cfg = config(&p, "".into()).unwrap();
        assert_eq!(cfg.datasource_string(), r"tcp:sql\SQLEXPRESS");
        p.sql_server_auth = SqlServerAuth::Entra;
        assert!(config(&p, "".into()).is_err());
        let cfg = config(&p, "temporary".into()).unwrap();
        let context = cfg.to_client_context();
        assert_eq!(context.access_token.as_deref(), Some("temporary"));
        assert!(context.password.is_empty());
        p.tls = TlsMode::Require;
        assert!(config(&p, "token".into()).is_err());
        p.tls = TlsMode::VerifyFull;
        p.sql_server_auth = SqlServerAuth::Windows;
        if cfg!(windows) {
            let ctx = config(&p, "never forward".into())
                .unwrap()
                .to_client_context();
            assert!(ctx.access_token.is_none() && ctx.password.is_empty());
        } else {
            assert!(config(&p, "".into()).is_err());
        }
    }
}

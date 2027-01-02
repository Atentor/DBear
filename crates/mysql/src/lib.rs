//! MySQL classic protocol. Each workspace has one physical connection, with
//! no pooling, replay, transparent reconnect or automatic change of database.
pub mod admin;
pub mod backup;
mod catalog;
pub use catalog::column_fingerprint;
mod grid;
mod query;
mod sessions;

use database::{
    CatalogChange, CatalogScope, Command, DatabaseProvider, DatabaseSession, Engine, Event,
    Profile, QuickQuery, ServerInfo, SessionContext, SessionPurpose, TlsMode, Wake,
    WorkspaceContext,
};
use mysql::{Conn, Opts, OptsBuilder, SslOpts, prelude::Queryable};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex, OnceLock,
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
                "SELECT TABLE_SCHEMA, TABLE_NAME, ENGINE, TABLE_COLLATION, TABLE_ROWS\nFROM information_schema.TABLES\nWHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE'\nORDER BY TABLE_NAME;"
            }
            QuickQuery::Sizes => {
                "SELECT TABLE_NAME, DATA_LENGTH, INDEX_LENGTH,\n       ROUND((DATA_LENGTH + INDEX_LENGTH) / 1048576, 2) AS MiB\nFROM information_schema.TABLES\nWHERE TABLE_SCHEMA = DATABASE() AND TABLE_TYPE = 'BASE TABLE'\nORDER BY DATA_LENGTH + INDEX_LENGTH DESC;"
            }
        }
    }
}

fn error(e: mysql::Error) -> String {
    match e {
        mysql::Error::DriverError(mysql::DriverError::TlsNotSupported) => "O servidor MySQL não oferece TLS. Confira a configuração da instância.".into(),
        mysql::Error::CodecError(ref reason) if reason.to_string().contains("HandshakeFailure") =>
            "Falha na negociação TLS do MySQL. Verifique o certificado de cliente e se o servidor oferece TLS 1.2 ou 1.3 com uma cifra compatível com o driver.".into(),
        mysql::Error::MySqlError(e) => format!("[{}] MySQL {} · {}", e.state, e.code, e.message),
        mysql::Error::FromValueError(_) | mysql::Error::FromRowError(_) => "Formato inesperado na resposta do MySQL.".into(),
        _ => format!("MySQL · {e}"),
    }
}

const LOGIN: Duration = Duration::from_secs(12);

fn options(profile: &Profile, password: String) -> Result<Opts, String> {
    if profile.engine != Engine::MySql
        || profile.host.trim().is_empty()
        || profile.port == 0
        || profile.database.trim().is_empty()
        || profile.user.trim().is_empty()
    {
        return Err("Informe host, porta, banco e usuário do MySQL.".into());
    }
    if !profile.schema.is_empty() && profile.schema != profile.database {
        return Err("No MySQL, o schema deve coincidir com o banco de dados.".into());
    }
    profile.check_mysql_identity()?;
    let ssl = match profile.tls {
        TlsMode::Disable => None,
        TlsMode::Require => Some(SslOpts::default().with_danger_accept_invalid_certs(true)),
        TlsMode::VerifyFull => Some(
            SslOpts::default()
                .with_client_identity((!profile.mysql_cert_file.is_empty()).then(|| {
                    mysql::ClientIdentity::new(
                        std::path::PathBuf::from(&profile.mysql_cert_file),
                        std::path::PathBuf::from(&profile.mysql_key_file),
                    )
                }))
                .with_root_cert_path(
                    (!profile.ca_file.trim().is_empty())
                        .then(|| std::path::PathBuf::from(profile.ca_file.trim())),
                ),
        ),
    };
    Ok(OptsBuilder::new()
        .ip_or_hostname(Some(profile.host.trim()))
        .tcp_port(profile.port)
        .prefer_socket(false)
        .db_name(Some(profile.database.clone()))
        .user(Some(profile.user.clone()))
        .pass(Some(password))
        .ssl_opts(ssl)
        .tcp_connect_timeout(Some(LOGIN))
        .read_timeout(Some(LOGIN))
        .write_timeout(Some(Duration::from_secs(60)))
        .connect_attrs(Some(std::collections::HashMap::from([(
            "program_name",
            "DBear",
        )])))
        .init(vec!["SET NAMES utf8mb4"])
        .into())
}

fn identity(conn: &mut Conn) -> Result<(String, String, Option<String>, String), String> {
    let sql = if conn.server_version().0 >= 8 {
        "SELECT DATABASE(), CURRENT_USER(), NULLIF(CURRENT_ROLE(),'NONE'), @@server_uuid"
    } else {
        "SELECT DATABASE(), CURRENT_USER(), NULL, @@server_uuid"
    };
    let (db, user, roles, uuid): (Option<String>, String, Option<String>, String) = conn
        .query_first(sql)
        .map_err(error)?
        .ok_or("Sem identidade de sessão MySQL.")?;
    Ok((db.unwrap_or_default(), user, roles, uuid))
}

fn connect(profile: &Profile, opts: Opts) -> Result<(Conn, ServerInfo, String), String> {
    let started = Instant::now();
    let mut conn = Conn::new(opts).map_err(error)?;
    let (db, user, roles, uuid) = identity(&mut conn)?;
    if db.is_empty() {
        return Err("O servidor não selecionou o banco MySQL solicitado.".into());
    }
    let version = conn
        .query_first("SELECT VERSION()")
        .map_err(error)?
        .unwrap_or_default();
    let mut context = WorkspaceContext::from_login(profile, db.clone(), user, db);
    context.effective_role = roles;
    context.mysql_server_uuid = Some(uuid.clone());
    profile.verify_workspace(&context)?;
    conn.set_tcp_read_timeout(None).map_err(|e| e.to_string())?;
    Ok((
        conn,
        ServerInfo {
            version,
            context: context.into(),
            oracle_context: None,
            connect_elapsed: started.elapsed(),
        },
        uuid,
    ))
}

struct Interrupt {
    opts: Opts,
    uuid: String,
    id: u32,
}
#[derive(Default)]
struct Control {
    cancelled: AtomicBool,
    // Serializes a late KILL with the end of this request, never the UI.
    closed: Mutex<bool>,
}
impl Control {
    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Acquire) {
            Err("Operação cancelada.".into())
        } else {
            Ok(())
        }
    }
    fn finish(&self) {
        *self.closed.lock().unwrap() = true;
    }
    fn cancel(&self, target: &Interrupt) {
        if let Ok(mut c) = Conn::new(target.opts.clone())
            && identity(&mut c).is_ok_and(|(_, _, _, uuid)| uuid == target.uuid)
        {
            let guard = self.closed.lock().unwrap();
            if !*guard {
                let _ = c.query_drop(format!("KILL QUERY {}", target.id));
            }
        }
    }
}
struct Request {
    expected: Option<SessionContext>,
    command: Command,
    autocommit: bool,
    control: Arc<Control>,
}
struct Session {
    monitor: bool,
    protected_monitor: bool,
    ready: Cell<bool>,
    closed: Cell<bool>,
    pending: RefCell<Option<Arc<Control>>>,
    interrupt: Arc<OnceLock<Interrupt>>,
    requests: mpsc::Sender<Request>,
    events: mpsc::Receiver<(Event, bool)>,
    ddl: Cell<bool>,
}

impl Session {
    fn start(profile: Profile, password: String, purpose: SessionPurpose, wake: Wake) -> Self {
        let monitor = purpose == SessionPurpose::Monitor;
        let protected_monitor = monitor && profile.read_only;
        let (requests, inbox) = mpsc::channel::<Request>();
        let (sender, events) = mpsc::channel();
        let interrupt = Arc::new(OnceLock::new());
        let target = interrupt.clone();
        let initial = sender.clone();
        let report = sender.clone();
        let wake = Arc::new(wake);
        let notify = wake.clone();
        let run = move || -> Result<(), String> {
            let opts = options(&profile, password)?;
            let (mut conn, info, uuid) = connect(&profile, opts.clone())?;
            let context = info.context.clone();
            let _ = target.set(Interrupt {
                opts,
                uuid,
                id: conn.connection_id(),
            });
            if sender.send((Event::Connected(info), false)).is_err() {
                return Ok(());
            }
            wake();
            let mut cursor = None;
            loop {
                let request = if cursor.is_some() {
                    match inbox.recv_timeout(Duration::from_secs(1)) {
                        Ok(request) => request,
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if cursor.as_mut().is_some_and(query::Cursor::released) {
                                cursor = None;
                            }
                            continue;
                        }
                        Err(_) => break,
                    }
                } else if let Ok(request) = inbox.recv() {
                    request
                } else {
                    break;
                };
                let control = request.control.clone();
                let checking = request.expected.is_none()
                    && matches!(request.command, Command::Ping | Command::CheckTransaction);
                let mut ddl = false;
                let outcome = dispatch(
                    &mut conn,
                    &context,
                    request,
                    profile.show_all_databases,
                    &mut cursor,
                    &mut ddl,
                );
                control.finish();
                let event = match outcome {
                    Ok(event) => event,
                    Err(e) if checking && control.check().is_ok() => return Err(e),
                    Err(e) => {
                        // ERR packets do not include transaction flags. Never guess the
                        // outcome of a failed COMMIT or automatically replay a command.
                        if let Err(reason) = ping(&mut conn) {
                            return Err(format!("{e}\n{reason}"));
                        }
                        Event::Error(e)
                    }
                };
                if sender.send((event, ddl)).is_err() {
                    break;
                }
                wake();
            }
            Ok(())
        };
        let started = std::thread::Builder::new()
            .name("mysql".into())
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
            protected_monitor,
            ready: Cell::new(false),
            closed: Cell::new(false),
            pending: RefCell::default(),
            interrupt,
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
            return Err("Operação incompatível com o tipo de sessão MySQL.".into());
        }
        if self.protected_monitor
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
                control: control.clone(),
            })
            .map_err(|_| "A sessão MySQL foi encerrada.")?;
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
                Event::Disconnected("A sessão MySQL foi interrompida.".into()),
                false,
            ),
        };
        self.closed.set(matches!(event, Event::Disconnected(_)));
        self.ready.set(!self.closed.get());
        self.pending.take();
        self.ddl.set(self.ddl.get() || ddl);
        Some(event)
    }
    fn cancel(&self) {
        if let Some(control) = self.pending.borrow().clone()
            && !control.cancelled.swap(true, Ordering::AcqRel)
        {
            let target = self.interrupt.clone();
            let _ = std::thread::Builder::new()
                .name("mysql-cancel".into())
                .spawn(move || {
                    if let Some(target) = target.get() {
                        control.cancel(target);
                    }
                });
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

fn ping(conn: &mut Conn) -> Result<(), String> {
    conn.set_tcp_read_timeout(Some(Duration::from_secs(8)))
        .map_err(|e| e.to_string())?;
    let result = conn.ping().map_err(error);
    conn.set_tcp_read_timeout(None).map_err(|e| e.to_string())?;
    result
}

fn dispatch(
    conn: &mut Conn,
    context: &SessionContext,
    req: Request,
    show_all: bool,
    cursor: &mut Option<query::Cursor>,
    ddl: &mut bool,
) -> Result<Event, String> {
    let Request {
        command,
        expected,
        autocommit,
        control,
    } = req;
    control.check()?;
    if expected.as_ref().is_some_and(|e| !context.same_session(e)) {
        return Err("A sessão MySQL pertence a outro workspace.".into());
    }
    context.check_command(&command)?;
    if expected.is_some()
        || matches!(
            command,
            Command::SaveGrid(_)
                | Command::ApplyDdl(_)
                | Command::ApplyTableDdl { .. }
                | Command::ReplaceDefinition { .. }
        )
    {
        let (db, user, roles, _) = identity(conn)?;
        if db != context.database || user != context.user || roles != context.effective_role {
            return Err(format!(
                "O banco, usuário ou papel ativo mudou. Restaure o contexto de {} ou reconecte antes de usar a ferramenta.",
                context.database
            ));
        }
    }
    let (command, delivery) = command.into_request(Engine::MySql);
    match command {
        Command::Ping => return ping(conn).map(|()| Event::Pong),
        Command::CheckTransaction => {
            return ping(conn).map(|()| Event::TransactionOpen(conn.in_transaction()));
        }
        Command::FetchRows(handle) => {
            return query::fetch(cursor, handle, database::QUERY_BATCH_SIZE);
        }
        Command::FetchBulkBatch(handle) | Command::FetchExportBatch(handle) => {
            return query::fetch(cursor, handle, database::MAX_ROWS);
        }
        _ => {}
    }
    *cursor = None;
    let mut grid = false;
    let mut table_data = false;
    let sql = match command {
        Command::LoadCatalog | Command::LoadMetadata(_) => {
            let scope = if let Command::LoadMetadata(scope) = command {
                scope
            } else {
                CatalogScope::Full
            };
            let mut cat = catalog::load(conn, &context.schema, &scope)?;
            if show_all && matches!(scope, CatalogScope::Full | CatalogScope::Roots) {
                cat.databases = catalog::databases(conn)?;
            }
            return Ok(Event::Catalog(cat));
        }
        Command::ListDatabases => return catalog::databases(conn).map(Event::Databases),
        Command::ListSessions => return sessions::list(conn),
        Command::ControlSession(target, action) => return sessions::control(conn, target, action),
        Command::ExplainSession(target) => return sessions::explain(conn, target),
        Command::ExplainSelection { sql, measure } => {
            return sessions::selection(conn, &sql, measure);
        }
        Command::SaveGrid(batch) => return grid::save(conn, batch, autocommit, &control),
        Command::ReplaceDefinition {
            sql,
            original,
            query,
            schema,
            oid,
        } => {
            require_idle(conn)?;
            let definition = catalog::replace_view(conn, &schema, &query, &original, oid, &sql)?;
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
            require_idle(conn)?;
            catalog::verify_table(conn, &schema, &table, oid, column)?;
            sql
        }
        Command::ApplyDdl(sql) => {
            require_idle(conn)?;
            sql
        }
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
        _ => return Err("Operação indisponível no MySQL.".into()),
    };
    if sql.starts_with("/*dbear:edit-view*/") {
        let (_, definition) = catalog::edit_view(conn, &context.schema, &sql)?;
        return Ok(query::definition(definition, true));
    }
    query::Run {
        context,
        delivery,
        autocommit,
        grid,
        table_data,
        control: &control,
        ddl,
        cursor,
    }
    .execute(conn, &sql)
}

fn require_idle(conn: &Conn) -> Result<(), String> {
    if conn.in_transaction() {
        Err("O DDL do MySQL pode confirmar alterações pendentes. Confirme ou reverta a transação antes de aplicar.".into())
    } else {
        Ok(())
    }
}

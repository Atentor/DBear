//! DBear Oracle Database provider. Each session owns a dedicated worker thread.
pub mod admin;
mod autocommit;
mod catalog;
mod connect;
mod context;
pub mod debug;
mod dictionary;
mod grid;
mod interrupt;
pub mod invalid;
mod legacy;
mod legacy_client;
mod lobs;
mod projection;
pub mod pump;
mod query;
mod sessions;
mod values;

use connect::ClientConfig;
use database::{
    CatalogChange, Command, DatabaseSession, Event, OracleContext, Profile, ServerInfo,
    SessionPurpose,
};
#[cfg(windows)]
pub use legacy_client::instant_client_install_root;
pub use legacy_client::{ORACLE_CLIENT_LOAD_ERROR_PREFIX, instant_client_directory};
use oracledb::{Connection, ErrorKind};
use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, Failure>;

/// Also cap the lifetime of a reader request if a driver fails to acknowledge a break.
pub fn catalog_timeout() -> Duration {
    interrupt::timeout()
}

#[derive(Debug)]
enum Failure {
    Message(String),
    Driver(oracledb::Error),
    Oci(oracle::Error),
    Uncertain(String),
    Probe(String),
}

impl From<oracledb::Error> for Failure {
    fn from(error: oracledb::Error) -> Self {
        Self::Driver(error)
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

const STALE_READ_SNAPSHOT: &str = "A leitura encontrou uma versão anterior à alteração do objeto. Execute novamente após o término da alteração.";

impl std::fmt::Display for Failure {
    fn fmt(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(msg) | Self::Uncertain(msg) => fmt.write_str(msg),
            Self::Probe(msg) => write!(fmt, "Falha ao verificar a conexão Oracle. {msg}"),
            Self::Oci(err) if err.dpi_code() == Some(1067) => {
                write!(
                    fmt,
                    "Tempo limite da chamada Oracle excedido. Confira o resultado antes de repetir. {err}"
                )
            }
            Self::Oci(err) if err.oci_code() == Some(1466) => {
                write!(fmt, "{STALE_READ_SNAPSHOT} {err}")
            }
            Self::Oci(err) => write!(fmt, "{err}"),
            Self::Driver(err) if matches!(err.kind(), ErrorKind::LegacyVerifierDisabled) => {
                fmt.write_str(
                    "O Oracle solicitou o verificador de senha 10G (0x939). A senha não foi validada. No driver nativo, use TCPS com certificado e host verificados e autorize o 10G no perfil. Se o serviço usa TCP em rede confiável, selecione o driver Legado (OCI).",
                )
            }
            Self::Driver(err) if matches!(err.kind(), ErrorKind::AuthRequiresTcps) => {
                fmt.write_str("A autenticação Oracle exige TCPS com certificado e host verificados.")
            }
            Self::Driver(err) if matches!(err.kind(), ErrorKind::LegacyRedirect) => {
                fmt.write_str("Com 10G habilitado, o DBear recusa redirecionamentos para outro host.")
            }
            Self::Driver(err) if matches!(err.kind(), ErrorKind::InvalidAuthChallenge) => {
                fmt.write_str("O Oracle enviou um desafio de autenticação inválido ou incompatível.")
            }
            Self::Driver(err) if matches!(err.kind(), ErrorKind::InvalidServerProof) => {
                fmt.write_str("Não foi possível validar a resposta de autenticação do servidor Oracle.")
            }
            Self::Driver(err) if err.db_error_code() == Some(1466) => {
                write!(fmt, "{STALE_READ_SNAPSHOT} {err}")
            }
            Self::Driver(err) => {
                if matches!(err.kind(), ErrorKind::CallTimeoutExceeded) {
                    write!(
                        fmt,
                        "Tempo limite da chamada Oracle excedido. Confira o resultado antes de repetir. "
                    )?;
                } else if matches!(err.kind(), ErrorKind::UnableToRecover) {
                    write!(
                        fmt,
                        "A sessão Oracle foi encerrada durante a recuperação de uma interrupção ou de um tempo limite. Confira o resultado antes de repetir. "
                    )?;
                }
                write!(fmt, "{err}")?;
                if matches!(
                    err.kind(),
                    ErrorKind::StreamOperation | ErrorKind::TlsOperation
                ) && let Some(cause) = std::error::Error::source(err)
                {
                    write!(fmt, ". {cause}")?;
                }
                Ok(())
            }
        }
    }
}

impl Failure {
    fn disconnected(&self) -> bool {
        match self {
            Self::Driver(err) => {
                matches!(
                    err.kind(),
                    ErrorKind::DeadConnection
                        | ErrorKind::NotConnected
                        | ErrorKind::StreamOperation
                        | ErrorKind::UnableToRecover
                        | ErrorKind::LockPoisoned
                        | ErrorKind::TlsOperation
                ) || err.db_error_code().is_some_and(terminal_oracle_code)
            }
            Self::Oci(err) => {
                matches!(err.dpi_code(), Some(1010 | 1080))
                    || err
                        .oci_code()
                        .and_then(|code| usize::try_from(code).ok())
                        .is_some_and(terminal_oracle_code)
            }
            Self::Probe(_) => true,
            Self::Message(_) | Self::Uncertain(_) => false,
        }
    }
}

// A failed protocol ping cannot release queued SQL on an unverified socket.
// Keep recoverable timeouts on ordinary SQL in the normal error path.
fn ping_response(reply: std::result::Result<(), impl Into<Failure>>) -> Result<Event> {
    reply
        .map(|()| Event::Pong)
        .map_err(|error| Failure::Probe(error.into().to_string()))
}

fn terminal_oracle_code(code: usize) -> bool {
    matches!(
        code,
        28 | 45
            | 603
            | 1012
            | 1089
            | 1092
            | 2396
            | 3113
            | 3114
            | 3135
            | 12153
            | 12537
            | 12547
            | 12570
            | 12571
            | 12583
    )
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Connecting,
    Ready,
    Running,
    Closed,
}

struct Target {
    config: ClientConfig,
    verifier_type: Option<u32>,
    sid: i32,
    serial: i32,
    instance: usize,
}

#[derive(Default)]
struct Operation {
    expected: Option<database::SessionContext>,
    delivery: Option<database::PageDelivery>,
    metadata_query: Mutex<Option<&'static str>>,
    metadata_deadline: Option<Instant>,
    context: Option<OracleContext>,
    changes: context::Changes,
    autocommit: bool,
    cancelled: AtomicBool,
    cancel_issue: OnceLock<String>,
    lost_after_result: OnceLock<String>,
    saving: Option<Mutex<interrupt::SavePhase>>,
    // An in-flight ALTER SYSTEM must finish before the worker can publish
    // completion and accept another command on the same Oracle session.
    finished: Mutex<bool>,
    interruptible: bool,
    oci: OnceLock<std::sync::Weak<oracle::Connection>>,
}

impl Operation {
    fn read_only(&self) -> bool {
        self.delivery
            .as_ref()
            .is_some_and(|delivery| delivery.read_only)
    }

    // Metadata can fail after the server already returned the user's result.
    // Publish that result once, then retire the session on a transport failure.
    fn auxiliary_error(&self, error: Failure) -> String {
        let message = error.to_string();
        if error.disconnected() {
            self.lost_after_result.get_or_init(|| message.clone());
        }
        message
    }

    fn check_after_result(&self) -> Result<()> {
        match self.lost_after_result.get() {
            Some(message) => Err(message.clone().into()),
            None => Ok(()),
        }
    }

    fn set_oci(&self, connection: &Arc<oracle::Connection>) {
        let _ = self.oci.set(Arc::downgrade(connection));
    }

    fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(
                "Operação cancelada. Comandos anteriores podem ter sido executados.".into(),
            );
        }
        Ok(())
    }

    fn interrupt(&self, target: &Target) -> Result<()> {
        if *self.finished.lock().unwrap() {
            return Ok(());
        }
        let timeout = Duration::from_secs(4);
        let aux = target.config.open(timeout)?;
        aux.set_call_timeout(Some(timeout))?;
        // A service can route this new login to another RAC instance.
        if aux.instance_id()? != target.instance {
            return Err("A conexão auxiliar pertence a outra instância Oracle.".into());
        }
        let finished = self.finished.lock().unwrap();
        if !*finished {
            sessions::cancel(&aux, target.sid, target.serial, target.instance as i32)?;
        }
        Ok(())
    }
}

pub struct Session {
    requests: mpsc::Sender<(Command, Arc<Operation>)>,
    events: mpsc::Receiver<Event>,
    state: Cell<State>,
    purpose: SessionPurpose,
    change: RefCell<CatalogChange>,
    context_unknown: Cell<bool>,
    target: Arc<OnceLock<Target>>,
    current: RefCell<Option<Arc<Operation>>>,
}

impl Session {
    pub fn connect(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::start(profile, password, SessionPurpose::Editor, wake)
    }

    pub fn connect_monitor(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::start(profile, password, SessionPurpose::Monitor, wake)
    }

    fn start(
        profile: Profile,
        password: String,
        purpose: SessionPurpose,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let monitor = purpose == SessionPurpose::Monitor;
        let (requests, inbox) = mpsc::channel();
        let (sender, events) = mpsc::channel();
        let target = Arc::new(OnceLock::new());
        let destination = target.clone();
        let worker = sender.clone();
        let password = Zeroizing::new(password);
        let launched = thread::Builder::new().name("oracle".into()).spawn(move || {
            let emit = |event| {
                if worker.send(event).is_ok() {
                    wake();
                }
            };
            let result = (|| -> Result<()> {
                if profile.oracle_legacy {
                    return legacy::serve(&profile, password, monitor, inbox, &emit);
                }
                let started = Instant::now();
                let config = ClientConfig::new(&profile, &password)?;
                drop(password);
                let conn = config.login(monitor)?;
                let _ = destination.set(Target {
                    verifier_type: conn.password_verifier_type()?,
                    sid: conn.session_id()? as i32,
                    serial: conn.serial_num()? as i32,
                    instance: conn.instance_id()?,
                    config,
                });
                let workspace = database::SessionContext::from(context::workspace(
                    dictionary::Dictionary::Native(&conn),
                    &profile,
                )?);
                emit(Event::Connected(ServerInfo {
                    version: conn.version()?.to_string(),
                    context: workspace.clone(),
                    oracle_context: Some(crate::context::read_context(
                        dictionary::Dictionary::Native(&conn),
                        &Operation::default(),
                    )?),
                    connect_elapsed: started.elapsed(),
                }));
                serve(&conn, inbox, &emit, &workspace)
            })();
            if let Err(err) = result {
                emit(Event::Disconnected(err.to_string()));
            }
        });
        if let Err(err) = launched {
            let _ = sender.send(Event::Disconnected(err.to_string()));
        }
        Self {
            requests,
            events,
            state: Cell::new(State::Connecting),
            purpose,
            change: RefCell::default(),
            context_unknown: Cell::new(false),
            target,
            current: RefCell::default(),
        }
    }

    /// Type code from the native login, without any credential material.
    pub fn password_verifier_type(&self) -> Option<u32> {
        self.target.get().and_then(|target| target.verifier_type)
    }

    pub fn send(&self, command: Command) -> std::result::Result<(), String> {
        // Internal callers manage their own SQL transactions. A raw grid save
        // retains its historical behavior of committing a standalone batch.
        let autocommit = matches!(command, Command::SaveGrid(_));
        self.send_with_autocommit(command, autocommit)
    }

    pub fn send_with_autocommit(
        &self,
        command: Command,
        autocommit: bool,
    ) -> std::result::Result<(), String> {
        self.submit(command, autocommit, None)
    }

    fn submit(
        &self,
        command: Command,
        autocommit: bool,
        expected: Option<database::SessionContext>,
    ) -> std::result::Result<(), String> {
        let (command, delivery) = command.into_request(database::Engine::Oracle);
        match self.state.get() {
            State::Connecting => return Err("A conexão ainda está em andamento.".into()),
            State::Closed => return Err("A conexão foi encerrada.".into()),
            State::Running => return Err("Aguarde o término da operação atual.".into()),
            State::Ready => {}
        }
        if (self.purpose == SessionPurpose::Monitor)
            != matches!(
                command,
                Command::ListSessions
                    | Command::ControlSession(..)
                    | Command::ExplainSession(_)
                    | Command::ExplainSelection { .. }
            )
            || matches!(self.purpose, SessionPurpose::Catalog(_))
                && !matches!(command, Command::LoadMetadata(_))
        {
            return Err("Operação incompatível com o tipo de conexão.".into());
        }
        if let Command::Execute(sql)
        | Command::ApplyDdl(sql)
        | Command::GridQuery(sql)
        | Command::TableData(sql) = &command
            && sql.contains('\0')
        {
            return Err("O SQL contém um caractere nulo.".into());
        }
        // Saves check cancellation between rows and before commit. Never send a
        // network break while a rollback or commit is in progress.
        let op = Arc::new(Operation {
            expected,
            delivery,
            metadata_deadline: matches!(command, Command::LoadCatalog | Command::LoadMetadata(_))
                .then(|| Instant::now() + catalog_timeout()),
            context: match &self.purpose {
                SessionPurpose::Catalog(context) => context.clone(),
                _ => None,
            },
            autocommit: autocommit
                && matches!(
                    command,
                    Command::GridQuery(_) | Command::Execute(_) | Command::SaveGrid(_)
                ),
            // A native ping has no SQL to interrupt through ALTER SYSTEM.
            // Keep OCIBreak available for older clients without call timeouts.
            interruptible: !matches!(command, Command::SaveGrid(_) | Command::ControlSession(..))
                && !(matches!(command, Command::Ping) && self.target.get().is_some()),
            saving: matches!(command, Command::SaveGrid(_)).then(Mutex::default),
            ..Default::default()
        });
        if self.context_unknown.get() && matches!(command, Command::CheckTransaction) {
            op.changes.request_probe();
        }
        self.requests
            .send((command, op.clone()))
            .map_err(|_| "A conexão foi encerrada.".to_string())?;
        self.current.replace(Some(op));
        self.state.set(State::Running);
        Ok(())
    }

    pub fn try_recv(&self) -> Option<Event> {
        let mut event = match self.events.try_recv() {
            Ok(event) => event,
            Err(mpsc::TryRecvError::Disconnected) if self.state.get() != State::Closed => {
                Event::Disconnected("A sessão Oracle foi interrompida.".into())
            }
            Err(_) => return None,
        };
        let current = self.current.take();
        let change = current
            .as_ref()
            .map_or_else(CatalogChange::default, |op| op.changes.result());
        if let Some(context) = &change.context {
            self.context_unknown.set(context.is_err());
        }
        self.change.replace(change);
        if let Some(op) = current
            && let Some(issue) = op.cancel_issue.get()
        {
            match &mut event {
                Event::Finished(result) => result.notices.push_str(&format!("{issue}\n")),
                Event::Error(message) | Event::Disconnected(message) => {
                    *message = format!("{issue}\n{message}");
                }
                _ => {}
            }
        }
        self.state.set(if matches!(event, Event::Disconnected(_)) {
            State::Closed
        } else {
            State::Ready
        });
        Some(event)
    }

    pub fn cancel(&self) {
        let Some(op) = self.current.borrow().clone() else {
            return;
        };
        if !op.request_stop() {
            return;
        }
        let target = self.target.clone();
        // Without ALTER SYSTEM privileges cancellation remains cooperative.
        // The worker still waits for the actual outcome of any DML in flight.
        let request = op.clone();
        if let Err(error) = thread::Builder::new()
            .name("oracle-cancel".into())
            .spawn(move || {
                if let Some(target) = target.get() {
                    if let Err(error) = request.interrupt(target) {
                        request.report_failure(error);
                    }
                } else {
                    request.interrupt_oci();
                }
            })
        {
            op.report_failure(error);
        }
    }
}

pub struct Provider;

impl database::DatabaseProvider for Provider {
    fn open(
        &self,
        profile: Profile,
        password: String,
        purpose: database::SessionPurpose,
        wake: database::Wake,
    ) -> Box<dyn database::DatabaseSession> {
        Box::new(Session::start(profile, password, purpose, wake))
    }

    fn quick_sql(&self, query: database::QuickQuery) -> &'static str {
        match query {
            database::QuickQuery::Tables => {
                "SELECT owner, table_name\nFROM sys.all_tables\nWHERE owner = SYS_CONTEXT('USERENV','CURRENT_SCHEMA')\nORDER BY owner, table_name"
            }
            database::QuickQuery::Sizes => {
                "SELECT segment_name, segment_type, ROUND(SUM(bytes) / 1048576, 2) AS tamanho_mb\nFROM sys.user_segments\nWHERE segment_type LIKE 'TABLE%' AND USER = SYS_CONTEXT('USERENV','CURRENT_SCHEMA')\nGROUP BY segment_name, segment_type\nORDER BY tamanho_mb DESC"
            }
        }
    }
    fn workspace_quick_sql(
        &self,
        query: database::QuickQuery,
        delegated_schema: bool,
    ) -> &'static str {
        if delegated_schema && matches!(query, database::QuickQuery::Sizes) {
            "SELECT segment_name, segment_type, ROUND(SUM(bytes) / 1048576, 2) AS tamanho_mb\nFROM sys.dba_segments\nWHERE owner = SYS_CONTEXT('USERENV','CURRENT_SCHEMA') AND segment_type LIKE 'TABLE%'\nGROUP BY segment_name, segment_type\nORDER BY tamanho_mb DESC"
        } else {
            self.quick_sql(query)
        }
    }
}

impl DatabaseSession for Session {
    fn send(&self, command: Command) -> std::result::Result<(), String> {
        Session::send(self, command)
    }
    fn send_with_autocommit(
        &self,
        command: Command,
        autocommit: bool,
    ) -> std::result::Result<(), String> {
        Session::send_with_autocommit(self, command, autocommit)
    }
    fn send_scoped(
        &self,
        expected: &database::SessionContext,
        command: Command,
        mode: Option<bool>,
    ) -> std::result::Result<(), String> {
        self.submit(command, mode.unwrap_or(false), Some(expected.clone()))
    }
    fn try_recv(&self) -> Option<Event> {
        Session::try_recv(self)
    }
    fn cancel(&self) {
        Session::cancel(self)
    }
    fn operation_status(&self) -> Option<database::OperationStatus> {
        self.current.borrow().as_ref()?.status()
    }
    fn take_catalog_change(&self) -> CatalogChange {
        self.change.take()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn serve(
    conn: &Connection,
    inbox: mpsc::Receiver<(Command, Arc<Operation>)>,
    emit: &impl Fn(Event),
    workspace: &database::SessionContext,
) -> Result<()> {
    let mut cursor: Option<query::Active> = None;
    let mut lobs = lobs::Store::default();
    let mut read_transaction = false;
    let mut configured = false;
    conn.set_call_timeout(Some(interrupt::timeout()))?;
    loop {
        if read_transaction && cursor.is_none() && lobs.is_empty() {
            conn.rollback()?;
            read_transaction = false;
        }
        let request = if cursor.is_some() || !lobs.is_empty() {
            match inbox.recv_timeout(Duration::from_millis(250)) {
                Ok(request) => request,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    lobs.reap();
                    if cursor.as_mut().is_some_and(|c| c.expired()) {
                        cursor.take();
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(request) = inbox.recv() else { break };
            request
        };
        let (command, op) = request;
        let result = op.check().and_then(|_| {
            if op.expected.as_ref().is_some_and(|ctx| !ctx.same_session(workspace)) {
                return Err("A sessão Oracle pertence a outro workspace.".into());
            }
            workspace.check_command(&command)?;
            if matches!(command, Command::Ping) {
                return ping_response(conn.ping());
            }
            if !matches!(command, Command::FetchRows(_) | Command::FetchBulkBatch(_) | Command::FetchExportBatch(_) | Command::CheckTransaction | Command::LoadMetadata(_) | Command::LoadCatalog | Command::LoadLobs(_) | Command::SaveLob(_)) {
                cursor.take();
                lobs = lobs::Store::default();
                if read_transaction {
                    conn.rollback()?;
                    read_transaction = false;
                }
            }
            if let Some(expected) = &op.context {
                workspace.check_owner(&expected.schema)?;
                if workspace.container != expected.container { return Err("Contêiner diferente do workspace.".into()); }
            }
            if op.expected.is_some() || matches!(command, Command::SaveGrid(_) | Command::ApplyDdl(_)) {
                crate::context::check_write(dictionary::Dictionary::Native(conn), workspace)?;
            }
            op.configure_catalog(dictionary::Dictionary::Native(conn), &mut configured)?;
            match command {
                Command::Ping | Command::Interactive { .. } => unreachable!(),
                Command::LoadLobs(id) => lobs.load(id, &mut cursor, &op),
                Command::SaveLob(req) => lobs.save(req,&op),
                Command::LoadCatalog => catalog::load(conn, &op, database::CatalogScope::Full, &workspace.schema).map(Event::Catalog),
                Command::LoadMetadata(scope) => catalog::load(conn, &op, scope, &workspace.schema).map(Event::Catalog),
                // A read-only editor cursor owns its own transaction lifecycle.
                Command::CheckTransaction if read_transaction => Ok(Event::TransactionOpen(false)),
                Command::CheckTransaction => grid::transaction_open(conn).map(Event::TransactionOpen),
                Command::ListDatabases => Err("O Oracle usa o serviço definido no perfil.".into()),
                Command::ListSessions
                | Command::ControlSession(..)
                | Command::ExplainSelection { .. }
                | Command::ExplainSession(_) => sessions::run(conn, command).map_err(Into::into),
                Command::Execute(sql) => {
                    query::run(conn, &sql, query::Mode::Execute, &mut cursor, &mut lobs, &mut read_transaction, &op)
                }
                Command::ApplyTableDdl { .. } | Command::ReplaceDefinition { .. } | Command::GridScript(_) => {
                    Err("Operação exclusiva do PostgreSQL.".into())
                }
                Command::ApplyDdl(sql) => {
                    if grid::transaction_open(conn)? {
                        return Err("Há uma transação aberta. O DDL Oracle pode confirmar alterações pendentes. Execute COMMIT ou ROLLBACK antes de continuar.".into());
                    }
                    query::run(conn, &sql, query::Mode::Designer, &mut cursor, &mut lobs, &mut read_transaction, &op)
                }
                Command::GridQuery(sql) => {
                    query::run(conn, &sql, query::Mode::Editor, &mut cursor, &mut lobs, &mut read_transaction, &op)
                }
                Command::TableData(sql) => {
                    query::run(conn, &sql, query::Mode::Table, &mut cursor, &mut lobs, &mut read_transaction, &op)
                }
                Command::FetchRows(handle) => query::fetch(false,&mut cursor, handle, database::QUERY_BATCH_SIZE, &mut lobs, &op),
                Command::FetchBulkBatch(handle) => query::fetch(false,&mut cursor, handle, database::MAX_ROWS, &mut lobs, &op),
                Command::FetchExportBatch(handle) => query::fetch(true,&mut cursor, handle, database::MAX_ROWS, &mut lobs, &op),
                Command::SaveGrid(batch) => grid::apply(conn, batch, &op).map(Event::GridSaved),
            }
        });
        op.changes
            .capture(dictionary::Dictionary::Native(conn), &op);
        *op.finished.lock().unwrap() = true;
        if read_transaction && op.read_only() && result.is_err() {
            cursor = None;
            lobs = lobs::Store::default();
        }
        if read_transaction && cursor.is_none() && lobs.is_empty() {
            conn.rollback()?;
            read_transaction = false;
        }
        match result {
            Ok(Event::Finished(mut result)) if op.cancelled.load(Ordering::Acquire) => {
                result.notices.push_str("O Oracle concluiu o comando sem confirmar o cancelamento. Confira o resultado antes de repetir.\n");
                emit(Event::Finished(result));
            }
            Ok(Event::Finished(mut result)) => {
                if let Some(Ok(target)) = &result.grid
                    && let Err(error) = workspace.check_owner(&target.schema)
                {
                    result.grid = Some(Err(error));
                }
                emit(Event::Finished(result));
            }
            Ok(event) => emit(event),
            Err(err) if err.disconnected() => return Err(err),
            Err(Failure::Uncertain(msg)) => {
                emit(Event::GridSaveUncertain(msg));
                return Err("Sessão Oracle encerrada após uma gravação incerta. Confira os dados antes de tentar novamente.".into());
            }
            Err(err) => emit(Event::Error(err.to_string())),
        }
        op.check_after_result()?;
    }
    Ok(())
}

#[cfg(test)]
mod connection_tests {
    use super::*;

    #[test]
    fn optional_metadata_only_retires_the_connection_on_terminal_failure() {
        let op = Operation::default();
        assert_eq!(op.auxiliary_error("Sem chave".into()), "Sem chave");
        assert!(op.check_after_result().is_ok());
        let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
        let message = op.auxiliary_error(oracledb::Error::from(reset).into());
        assert_eq!(op.check_after_result().unwrap_err().to_string(), message);
    }

    #[test]
    fn reset_and_idle_expiry_are_terminal_but_an_interrupted_call_is_not() {
        let failed = |kind| {
            let driver = oracledb::Error::from(std::io::Error::from(kind));
            Failure::Driver(driver).disconnected()
        };
        assert!(failed(std::io::ErrorKind::ConnectionReset));
        assert!(failed(std::io::ErrorKind::UnexpectedEof));
        assert!(!failed(std::io::ErrorKind::TimedOut));
        let timeout = std::io::Error::from(std::io::ErrorKind::TimedOut);
        let probe = ping_response(Err(oracledb::Error::from(timeout)));
        assert!(probe.unwrap_err().disconnected());
        assert!(terminal_oracle_code(2396));
        assert!(terminal_oracle_code(3135));
        assert!(!terminal_oracle_code(1013));
        assert!(!terminal_oracle_code(942));
    }
}

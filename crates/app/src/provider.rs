//! Only this factory selects a concrete SQL connection. The GUI always uses
//! the same non-blocking contract, regardless of provider runtime.
use database::{Command, DatabaseSession, Engine, Event, Profile};

pub(crate) use database::QuickQuery;
use database::{DatabaseProvider, SessionPurpose};
#[cfg(all(windows, target_arch = "x86_64"))]
pub(crate) use dbear_oracle::ORACLE_CLIENT_LOAD_ERROR_PREFIX;
pub(crate) use dbear_oracle::instant_client_directory as oracle_client_directory;

fn provider(engine: Engine) -> &'static dyn DatabaseProvider {
    match engine {
        Engine::PostgreSql => &restgo_postgres::Provider,
        Engine::Oracle => &dbear_oracle::Provider,
        Engine::MySql => &dbear_mysql::Provider,
        Engine::SqlServer => &dbear_mssql::Provider,
    }
}

pub(crate) fn debug(
    profile: Profile,
    password: zeroize::Zeroizing<String>,
    target: database::debug::Target,
    commands: database::debug::Inbox,
    emit: impl Fn(database::debug::Event) + Send + Sync + 'static,
) -> Result<(), String> {
    match profile.engine {
        Engine::PostgreSql => {
            restgo_postgres::debug::run(profile, password, target, commands, emit)
        }
        Engine::Oracle => dbear_oracle::debug::run(profile, password, target, commands, emit),
        Engine::SqlServer => {
            Err("A depuração passo a passo não está disponível para SQL Server.".into())
        }
        Engine::MySql => {
            Err("O MySQL não oferece depuração passo a passo de rotinas nesta interface.".into())
        }
    }
}

pub(crate) fn title(query: QuickQuery) -> &'static str {
    match query {
        QuickQuery::Tables => "Listar tabelas",
        QuickQuery::Sizes => "Tamanho das tabelas",
    }
}

pub(crate) fn quick_sql_for(
    profile: &Profile,
    context: Option<&database::WorkspaceContext>,
    query: QuickQuery,
) -> &'static str {
    let delegated = context.map_or_else(
        || !profile.schema.is_empty() && profile.user != profile.schema,
        |c| c.user != c.schema,
    );
    provider(profile.engine).workspace_quick_sql(query, delegated)
}

pub(crate) struct Session {
    pub engine: Engine,
    pub(crate) manual_password: Option<zeroize::Zeroizing<String>>,
    worker: Box<dyn DatabaseSession>,
}

/// Resolve the vault off the UI thread. The resulting provider still owns
/// its session and cursors for exactly as long as this endpoint exists.
struct Saved {
    profile: Profile,
    purpose: SessionPurpose,
    secret: std::sync::mpsc::Receiver<Result<zeroize::Zeroizing<String>, String>>,
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
    worker: std::cell::OnceCell<Box<dyn DatabaseSession>>,
}

impl DatabaseSession for Saved {
    fn try_recv(&self) -> Option<Event> {
        if let Some(worker) = self.worker.get() {
            return worker.try_recv();
        }
        let mut password = match self.secret.try_recv() {
            Ok(Ok(password)) => password,
            Ok(Err(e)) => return Some(Event::Disconnected(e)),
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(_) => {
                return Some(Event::Disconnected(
                    "Não foi possível ler a senha salva.".into(),
                ));
            }
        };
        let wake = self.wake.clone();
        self.worker
            .get_or_init(|| {
                provider(self.profile.engine).open(
                    self.profile.clone(),
                    std::mem::take(&mut *password),
                    self.purpose.clone(),
                    Box::new(move || wake()),
                )
            })
            .try_recv()
    }
    fn send(&self, command: Command) -> Result<(), String> {
        self.worker
            .get()
            .ok_or("A conexão ainda está em andamento.")?
            .send(command)
    }
    fn send_with_autocommit(&self, command: Command, autocommit: bool) -> Result<(), String> {
        self.worker
            .get()
            .ok_or("A conexão ainda está em andamento.")?
            .send_with_autocommit(command, autocommit)
    }
    fn send_scoped(
        &self,
        expected: &database::SessionContext,
        command: Command,
        mode: Option<bool>,
    ) -> Result<(), String> {
        self.worker
            .get()
            .ok_or("A conexão ainda está em andamento.")?
            .send_scoped(expected, command, mode)
    }
    fn cancel(&self) {
        if let Some(worker) = self.worker.get() {
            worker.cancel();
        }
    }
    fn set_read_only(&self, enabled: bool) {
        if let Some(worker) = self.worker.get() {
            worker.set_read_only(enabled);
        }
    }
    fn operation_status(&self) -> Option<database::OperationStatus> {
        self.worker.get()?.operation_status()
    }
    fn take_catalog_change(&self) -> database::CatalogChange {
        self.worker
            .get()
            .map_or_else(Default::default, |w| w.take_catalog_change())
    }
}

impl Session {
    pub fn saved(
        profile: Profile,
        purpose: SessionPurpose,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (tx, secret) = std::sync::mpsc::sync_channel(1);
        let wake = std::sync::Arc::new(wake);
        let notify = wake.clone();
        let target = profile.clone();
        if std::thread::Builder::new()
            .name("dbear-vault".into())
            .spawn(move || {
                if tx
                    .send(settings::credentials::load(&target).map(zeroize::Zeroizing::new))
                    .is_ok()
                {
                    notify();
                }
            })
            .is_err()
        {
            wake();
        }
        Self {
            engine: profile.engine,
            manual_password: None,
            worker: Box::new(Saved {
                profile,
                purpose,
                secret,
                wake,
                worker: Default::default(),
            }),
        }
    }
    #[cfg(test)]
    pub(crate) fn fixture(engine: Engine, worker: impl DatabaseSession + 'static) -> Self {
        Self {
            engine,
            manual_password: None,
            worker: Box::new(worker),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_catalog(mut catalog: database::Catalog) -> Self {
        use std::{cell::RefCell, collections::VecDeque};

        struct Worker(RefCell<VecDeque<Event>>);
        impl DatabaseSession for Worker {
            fn send(&self, command: Command) -> Result<(), String> {
                assert!(matches!(command, Command::LoadCatalog));
                Ok(())
            }
            fn send_with_autocommit(&self, _: Command, _: bool) -> Result<(), String> {
                panic!("catalog fixture cannot run editor operations")
            }
            fn try_recv(&self) -> Option<Event> {
                self.0.borrow_mut().pop_front()
            }
            fn cancel(&self) {}
        }

        if catalog.default_schema.is_empty()
            && let [schema] = catalog.schemas.as_slice()
        {
            catalog.default_schema.clone_from(&schema.name);
        }
        let info = database::ServerInfo {
            version: String::new(),
            oracle_context: None,
            context: database::WorkspaceContext {
                engine: catalog.engine,
                schema: catalog.default_schema.clone(),
                ..Default::default()
            }
            .into(),
            connect_elapsed: Default::default(),
        };
        let engine = catalog.engine;
        let events = [Event::Connected(info), Event::Catalog(catalog)];
        Self {
            engine,
            manual_password: None,
            worker: Box::new(Worker(RefCell::new(events.into()))),
        }
    }

    pub fn connect(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let secret = (profile.credential_id.is_none() && !profile.integrated_login())
            .then(|| zeroize::Zeroizing::new(password.clone()));
        let mut session = Self::open(profile, password, wake, SessionPurpose::Editor);
        session.manual_password = secret;
        session
    }

    pub fn connect_monitor(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::open(profile, password, wake, SessionPurpose::Monitor)
    }

    pub(crate) fn open(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
        purpose: SessionPurpose,
    ) -> Self {
        let engine = profile.engine;
        let worker = provider(engine).open(profile, password, purpose, Box::new(wake));
        Self {
            engine,
            worker,
            manual_password: None,
        }
    }

    pub fn send(&self, command: Command) -> Result<(), String> {
        self.validate(&command)?;
        self.worker.send(command)
    }

    pub fn send_with_autocommit(&self, command: Command, autocommit: bool) -> Result<(), String> {
        self.validate(&command)?;
        self.worker.send_with_autocommit(command, autocommit)
    }

    pub fn send_scoped(
        &self,
        context: &database::SessionContext,
        command: Command,
        mode: Option<bool>,
    ) -> Result<(), String> {
        self.validate(&command)?;
        self.worker.send_scoped(context, command, mode)
    }
    fn validate(&self, command: &Command) -> Result<(), String> {
        let caps = self.engine.capabilities();
        let supported = match command {
            Command::ListDatabases => caps.list_databases,
            Command::ListSessions | Command::ExplainSelection { .. } => caps.sessions,
            Command::ControlSession(target, _) | Command::ExplainSession(target) => {
                caps.sessions && (self.engine == Engine::Oracle) == target.oracle.is_some()
            }
            Command::SaveGrid(_) => caps.grid_edit,
            _ => true,
        };
        if !supported {
            return Err(format!("Operação indisponível para {}.", self.engine));
        }
        Ok(())
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.worker.try_recv()
    }

    pub fn cancel(&self) {
        self.worker.cancel()
    }
    pub fn set_read_only(&self, enabled: bool) {
        self.worker.set_read_only(enabled);
    }

    pub fn take_catalog_change(&self) -> database::CatalogChange {
        self.worker.take_catalog_change()
    }

    pub fn operation_status(&self) -> Option<database::OperationStatus> {
        self.worker.operation_status()
    }
}

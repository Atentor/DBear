//! Only this factory selects a concrete SQL connection. The GUI always uses
//! the same non-blocking contract, regardless of provider runtime.
use database::{Command, DatabaseSession, Engine, Event, Profile};

pub(crate) use database::QuickQuery;
use database::{DatabaseProvider, SessionPurpose};

fn provider(engine: Engine) -> &'static dyn DatabaseProvider {
    match engine {
        Engine::PostgreSql => &restgo_postgres::Provider,
        Engine::Oracle => &dbear_oracle::Provider,
    }
}

pub(crate) fn title(query: QuickQuery) -> &'static str {
    match query {
        QuickQuery::Tables => "Listar tabelas",
        QuickQuery::Sizes => "Tamanho das tabelas",
    }
}

pub(crate) fn quick_sql(engine: Engine, query: QuickQuery) -> &'static str {
    provider(engine).quick_sql(query)
}

pub(crate) struct Session {
    pub engine: Engine,
    worker: Box<dyn DatabaseSession>,
}

impl Session {
    pub fn connect(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::open(profile, password, wake, SessionPurpose::Editor)
    }

    pub fn connect_monitor(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::open(profile, password, wake, SessionPurpose::Monitor)
    }

    fn open(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
        purpose: SessionPurpose,
    ) -> Self {
        let engine = profile.engine;
        let worker = provider(engine).open(profile, password, purpose, Box::new(wake));
        Self { engine, worker }
    }

    pub fn send(&self, command: Command) -> Result<(), String> {
        let caps = self.engine.capabilities();
        let supported = match &command {
            Command::ListDatabases => caps.list_databases,
            Command::ListSessions => caps.sessions,
            Command::ControlSession(target, _) | Command::ExplainSession(target) => {
                caps.sessions && (self.engine == Engine::Oracle) == target.oracle.is_some()
            }
            Command::SaveGrid(_) => caps.grid_edit,
            _ => true,
        };
        if !supported {
            return Err(format!("Operação indisponível para {}.", self.engine));
        }
        self.worker.send(command)
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.worker.try_recv()
    }

    pub fn cancel(&self) {
        self.worker.cancel()
    }
}

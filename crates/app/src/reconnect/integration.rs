//! Opt-in, real desktop model tests. Only use disposable loopback databases.
//! An independent control connection creates a unique table and closes only
//! the physical session identified by the SQL tab under test.
use crate::model::{App, Dialog, Live, LoginPurpose, Output, Transaction};
use crate::provider::Session;
use database::{
    CatalogScope, Command, Engine, Event, ObjectKind, Profile, QueryResult, SessionContext, TlsMode,
};
use settings::Settings;
use std::{
    env, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

fn pause(started: Instant, operation: &str) {
    assert!(
        started.elapsed() < Duration::from_secs(45),
        "timeout during {operation}"
    );
    thread::sleep(Duration::from_millis(3));
}

fn receive(session: &Session) -> Event {
    let started = Instant::now();
    loop {
        if let Some(e) = session.try_recv() {
            match e {
                Event::Error(e) | Event::Disconnected(e) => panic!("control connection: {e}"),
                Event::TransactionOpen(_) | Event::Catalog(_) => continue,
                e => return e,
            }
        }
        pause(started, "control command");
    }
}

fn control(session: &Session, sql: String) -> QueryResult {
    session
        .send_with_autocommit(Command::Execute(sql), true)
        .unwrap();
    let Event::Finished(result) = receive(session) else {
        panic!("unexpected control response")
    };
    result
}

fn login(profile: Profile, password: String) -> App {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut app = App::new(&ctx, Ok(Settings::default()));
    app.settings_writer = None;
    app.login(None);
    let Some(Dialog::Login(login)) = &mut app.dialog else {
        panic!("manual login expected")
    };
    login.form = ui::ConnectionForm::new(profile.clone(), false);
    login.form.remember_password = false;
    login.form.password.clone_from(&password);
    login.authenticate(&ctx, profile, LoginPurpose::Connect, password);
    let started = Instant::now();
    while matches!(app.dialog, Some(Dialog::Login(_))) {
        ctx.run_ui(Default::default(), |_| app.poll_login(&ctx))
            .drop_without_applying_deltas();
        if let Some(Dialog::Login(l)) = &app.dialog
            && let Some(Err(e)) = &l.form.status
        {
            panic!("manual login: {e}");
        }
        pause(started, "manual login");
    }
    assert_eq!(app.connections.len(), 1);
    assert!(!app.connections[0].saved);
    assert!(app.connections[0].profile.credential_id.is_none());
    app
}

struct Fixture {
    app: App,
    control: Session,
    engine: Engine,
    table: String,
}

impl Fixture {
    fn new(engine: Engine) -> Self {
        Self::with_client(engine, None)
    }

    fn with_client(engine: Engine, oracle_client: Option<String>) -> Self {
        let var = |key| env::var(key).unwrap();
        let (host, port, database, user, password, tls) = match engine {
            Engine::PostgreSql => {
                assert_eq!(var("PGSSLMODE"), "disable");
                (
                    var("PGHOST"),
                    var("PGPORT"),
                    var("PGDATABASE"),
                    var("PGUSER"),
                    var("PGPASSWORD"),
                    TlsMode::Disable,
                )
            }
            Engine::Oracle => (
                var("ORACLE_HOST"),
                var("ORACLE_PORT"),
                var("ORACLE_SERVICE"),
                var("ORACLE_USER"),
                var("ORACLE_PASSWORD"),
                TlsMode::Disable,
            ),
            Engine::SqlServer => (
                "127.0.0.1".into(),
                var("DBEAR_MSSQL_PORT"),
                "dbear".into(),
                "sa".into(),
                var("DBEAR_MSSQL_PASSWORD"),
                TlsMode::Require,
            ),
            Engine::MySql => (
                "127.0.0.1".into(),
                var("DBEAR_MYSQL_PORT"),
                "dbear".into(),
                "root".into(),
                var("DBEAR_MYSQL_PASSWORD"),
                TlsMode::Require,
            ),
        };
        let profile = Profile {
            engine,
            name: "Disposable reconnect".into(),
            host,
            port: port.parse().unwrap(),
            database,
            user,
            oracle_legacy: oracle_client.is_some(),
            oracle_client_dir: oracle_client.clone().unwrap_or_default(),
            tls,
            ..Default::default()
        };
        assert_eq!(profile.host, "127.0.0.1");
        let session = Session::connect(profile.clone(), password.clone(), || {});
        let Event::Connected(server) = receive(&session) else {
            panic!("expected control connection")
        };
        let tag = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .subsec_nanos();
        let table = format!("DBEAR_RC_{:X}_{tag:X}", std::process::id());
        let table = if engine != Engine::Oracle {
            table.to_ascii_lowercase()
        } else {
            table
        };
        control(
            &session,
            format!("CREATE TABLE {table} (id INT PRIMARY KEY, note VARCHAR(60))"),
        );
        control(&session, format!("INSERT INTO {table} VALUES (1,'before')"));
        let app = login(profile, password);
        assert!(!app.connections[0].open);
        assert_eq!(
            server.context.workspace(),
            app.connections[0]
                .live
                .as_ref()
                .unwrap()
                .info
                .context
                .workspace()
        );
        let connected = &app.connections[0].profile;
        assert_eq!(connected.oracle_legacy, oracle_client.is_some());
        if let Some(path) = oracle_client {
            assert_eq!(connected.oracle_client_dir, path);
        }
        let mut f = Self {
            app,
            control: session,
            engine,
            table,
        };
        f.open_catalog("initial catalog");
        f
    }

    fn open_catalog(&mut self, operation: &str) {
        // Login and reconnect leave the profile collapsed. Simulate expanding
        // it in the Explorer before waiting for its lazy catalog request.
        self.app.sidebar = true;
        self.app.connections[0].open = true;
        self.wait(operation, |l| {
            !l.loading && l.catalog.loaded(&CatalogScope::Roots)
        });
    }

    fn live(&self) -> &Live {
        self.app.connections[0].live.as_ref().expect("live session")
    }

    fn context(&self) -> SessionContext {
        self.live().info.context.clone()
    }

    fn wait(&mut self, operation: &str, done: impl Fn(&Live) -> bool) {
        let start = Instant::now();
        loop {
            self.app.poll();
            assert!(
                !matches!(self.app.dialog, Some(Dialog::Login(_))),
                "second login requested during {operation}"
            );
            let tab = self.app.tab().unwrap();
            if let Output::Error(e) = &tab.output {
                panic!("{operation}: {e}, {:?}", self.app.notice);
            }
            if let Some(live) = &self.app.connections[0].live
                && !live.busy()
                && !tab.running()
                && done(live)
            {
                return;
            }
            if start.elapsed().as_secs() >= 44 {
                panic!("timeout during {operation}: {:?}", self.app.notice);
            }
            pause(start, operation);
        }
    }

    fn result(&self) -> &QueryResult {
        match &self.app.tab().unwrap().output {
            Output::Finished(r) => r,
            Output::Error(e) => panic!("{e}"),
            _ => panic!("no result: {:?}", self.app.notice),
        }
    }

    fn run(&mut self, sql: String, operation: &str) {
        let id = self.app.connections[0].id;
        self.app.new_tab(None, sql, Some(id));
        self.app.execute(false);
        self.wait(operation, |_| true);
        self.result();
    }

    fn identify(&mut self, marker: u32) -> (i32, i32) {
        let sql = match self.engine {
            Engine::PostgreSql => format!("SELECT pg_backend_pid(), 0, current_schema(), {marker}"),
            Engine::SqlServer => format!(
                "SELECT @@SPID, CHECKSUM(connection_id), SCHEMA_NAME(), {marker} FROM sys.dm_exec_requests WHERE session_id=@@SPID"
            ),
            Engine::MySql => format!(
                "SELECT CONNECTION_ID(), THREAD_ID, DATABASE(), {marker} FROM performance_schema.threads WHERE PROCESSLIST_ID=CONNECTION_ID()"
            ),
            Engine::Oracle => format!(
                "SELECT sid, serial#, SYS_CONTEXT('USERENV','CURRENT_SCHEMA'), {marker} FROM SYS.V_$SESSION WHERE sid = TO_NUMBER(SYS_CONTEXT('USERENV','SID'))"
            ),
        };
        self.run(sql.clone(), "session identity SQL");
        let rows = &self.result().sets[0].rows;
        assert_eq!(rows.len(), 1);
        let field = |i: usize| rows[0][i].as_deref().unwrap();
        assert_eq!(field(2), self.context().schema);
        assert_eq!(field(3), marker.to_string());
        assert_eq!(
            self.app.history.iter().filter(|e| e.sql == sql).count(),
            1,
            "each requested SQL should run once"
        );
        (field(0).parse().unwrap(), field(1).parse().unwrap())
    }

    fn terminate(&self, victim: (i32, i32)) {
        let (id, serial) = victim;
        assert!(id > 0);
        if self.engine == Engine::PostgreSql {
            let result = control(
                &self.control,
                format!(
                    "SELECT pg_terminate_backend(pid,5000) FROM pg_stat_activity WHERE pid={id} AND pid<>pg_backend_pid() AND datname=current_database() AND usename=current_user"
                ),
            );
            assert!(matches!(
                result.sets[0].rows[0][0].as_deref(),
                Some("t" | "true")
            ));
        } else if self.engine == Engine::SqlServer {
            control(
                &self.control,
                format!(
                    "IF EXISTS (SELECT 1 FROM sys.dm_exec_sessions WHERE session_id={id} AND session_id<>@@SPID AND session_id IN (SELECT session_id FROM sys.dm_exec_connections WHERE CHECKSUM(connection_id)={serial}) AND database_id=DB_ID() AND program_name=N'DBear') KILL {id}"
                ),
            );
        } else if self.engine == Engine::MySql {
            assert!(serial > 0);
            let check = control(
                &self.control,
                format!(
                    "SELECT 1 FROM performance_schema.threads WHERE PROCESSLIST_ID={id} AND THREAD_ID={serial} AND PROCESSLIST_DB=DATABASE() AND PROCESSLIST_ID<>CONNECTION_ID()"
                ),
            );
            assert_eq!(check.sets[0].rows, vec![vec![Some("1".to_owned())]]);
            control(&self.control, format!("KILL CONNECTION {id}"));
        } else {
            assert!(serial > 0);
            control(
                &self.control,
                format!("ALTER SYSTEM KILL SESSION '{id},{serial}' IMMEDIATE"),
            );
        }
    }

    fn age_connection(&mut self) {
        self.app.connections[0]
            .live
            .as_mut()
            .unwrap()
            .health
            .last_response = Instant::now() - Duration::from_secs(120);
    }

    fn check_workspace(&self, old: &SessionContext) {
        assert_eq!(self.app.connections.len(), 1);
        let c = &self.app.connections[0];
        assert!(!c.saved && c.profile.credential_id.is_none());
        assert_eq!(self.app.tab().unwrap().connection, Some(c.id));
        let current = self.context();
        assert_eq!(old.workspace(), current.workspace());
        assert!(!old.same_session(&current));
    }

    fn inspector(&mut self, victim: (i32, i32)) {
        let id = self.app.connections[0].id;
        let old = self.context();
        self.open_catalog("catalog roots");
        let scope = CatalogScope::Group(old.schema.clone(), ObjectKind::Table);
        self.app.connections[0].open_tables_for_test(&old.schema);
        self.app.request_scope(id, scope.clone());
        self.wait("table names", |l| !l.loading && l.catalog.loaded(&scope));
        let catalog = &self.live().catalog;
        let table = catalog
            .schemas
            .iter()
            .find(|s| s.name == old.schema)
            .unwrap()
            .objects
            .iter()
            .find(|o| o.name == self.table)
            .expect("test table missing");
        let spec = explorer::ObjectSpec::relation(catalog, table.oid).unwrap();
        self.app.open_object(id, spec.clone(), Some("Dados"));
        self.wait("first table read", |_| true);
        let active = self.app.active;
        let set = &self.result().sets[0];
        assert_eq!(set.rows.len(), 1, "expected committed test row");
        assert_eq!(set.rows[0][1].as_deref(), Some("before"));
        // A fresh value rules out a false pass from a previously cached page.
        control(
            &self.control,
            format!("UPDATE {} SET note='after' WHERE id=1", self.table),
        );
        self.terminate(victim);
        // Do not simulate inactivity here. Exercise a broken socket on the
        // inspector read itself, without clicking refresh a second time.
        self.app.reload_object();
        self.wait("Data tab reload", |_| true);
        self.check_workspace(&old);
        assert_eq!(self.app.active, active);
        let object = self.app.tab().unwrap().object.as_ref().unwrap();
        assert!(object.data_page() && object.spec.same_object(&spec));
        let set = &self.result().sets[0];
        assert_eq!(set.rows.len(), 1);
        assert_eq!(set.rows[0][1].as_deref(), Some("after"));
        assert_ne!(self.identify(303), victim);
    }

    fn idle_and_inspector(mut self) {
        let old = self.context();
        let victim = self.identify(101);
        self.age_connection();
        self.terminate(victim);
        // The first opportunity to poll the disconnected editor is after
        // the user action. PostgreSQL can already have a disconnect queued.
        let reconnected = self.identify(202);
        self.check_workspace(&old);
        assert_ne!(victim, reconnected);
        self.inspector(reconnected);
        self.cleanup();
    }

    fn lost_transaction(mut self) {
        let victim = self.identify(404);
        self.app.connections[0].profile.autocommit = false;
        self.run(
            format!("INSERT INTO {} VALUES (2,'uncommitted')", self.table),
            "open transaction",
        );
        assert_eq!(self.live().activity.transaction, Transaction::Open);
        self.age_connection();
        self.terminate(victim);
        let id = self.app.connections[0].id;
        let pending = format!("INSERT INTO {} VALUES (3,'after loss')", self.table);
        self.app.new_tab(None, pending.clone(), Some(id));
        self.app.execute(false);
        let start = Instant::now();
        loop {
            self.app.poll();
            let tab = self.app.tab().unwrap();
            assert!(
                !matches!(tab.output, Output::Finished(_)),
                "a request from the lost transaction ran in a replacement session"
            );
            if !tab.running() && self.app.connections[0].connecting.is_none() {
                assert!(
                    matches!(&tab.output, Output::Error(e) if e.contains("transação"))
                        || self
                            .app
                            .notice
                            .as_deref()
                            .is_some_and(|e| e.contains("transação")),
                    "transaction loss should be reported explicitly"
                );
                break;
            }
            pause(start, "transaction disconnect");
        }
        assert!(self.app.connections[0].live.is_none());
        assert!(self.app.dialog.is_none());
        assert!(!self.app.history.iter().any(|entry| entry.sql == pending));
        let check = control(
            &self.control,
            format!("SELECT id FROM {} ORDER BY id", self.table),
        );
        assert_eq!(check.sets[0].rows, vec![vec![Some("1".to_owned())]]);
        self.cleanup();
    }

    fn cleanup(self) {
        let sql = if self.engine != Engine::Oracle {
            format!("DROP TABLE {}", self.table)
        } else {
            // Oracle can still be rolling back the killed transaction.
            control(
                &self.control,
                "ALTER SESSION SET ddl_lock_timeout=15".into(),
            );
            format!("DROP TABLE {} PURGE", self.table)
        };
        drop(self.app);
        control(&self.control, sql);
    }
}

#[test]
#[ignore = "Requires disposable loopback PostgreSQL (PG*), CREATE TABLE and pg_terminate_backend"]
fn postgres_idle_sql_then_inspector_reload() {
    Fixture::new(Engine::PostgreSql).idle_and_inspector();
}

#[test]
#[ignore = "Requires disposable loopback MySQL 8+ with TLS, DBEAR_MYSQL_PORT and DBEAR_MYSQL_PASSWORD"]
fn mysql_idle_sql_then_inspector_reload() {
    Fixture::new(Engine::MySql).idle_and_inspector();
}

#[test]
#[ignore = "SQL Server local descartável"]
fn mssql_idle_and_inspector() {
    Fixture::new(Engine::SqlServer).idle_and_inspector();
}

#[test]
#[ignore = "SQL Server local descartável"]
fn mssql_lost_transaction() {
    Fixture::new(Engine::SqlServer).lost_transaction();
}

#[cfg(windows)]
#[test]
#[ignore = "Requires disposable loopback PostgreSQL (PG*) and creates a temporary Windows credential"]
fn postgres_recovery_reads_saved_password_without_manual_login() {
    use settings::credentials;
    struct TemporaryEntry(Profile);
    impl Drop for TemporaryEntry {
        fn drop(&mut self) {
            let _ = credentials::delete(&self.0);
        }
    }
    let mut f = Fixture::new(Engine::PostgreSql);
    let victim = f.identify(701);
    let old = f.context();
    let c = &mut f.app.connections[0];
    let mut saved = TemporaryEntry(c.profile.clone());
    let password = c.live.as_mut().unwrap().session_password.take().unwrap();
    saved.0.credential_id = Some(credentials::save(&saved.0, &password).unwrap());
    drop(password);
    c.profile.clone_from(&saved.0);
    c.saved = true;
    f.age_connection();
    f.terminate(victim);
    assert_ne!(f.identify(702), victim);
    assert!(f.live().session_password.is_none());
    assert_eq!(old.workspace(), f.context().workspace());
    assert!(!old.same_session(&f.context()));
    f.cleanup();
    let check = saved.0.clone();
    drop(saved);
    assert!(credentials::check(&check).is_err());
}

#[test]
#[ignore = "Requires disposable loopback PostgreSQL 14+ (PG*) with CREATE TABLE"]
fn postgres_idle_session_timeout_waits_for_the_next_request() {
    let mut f = Fixture::new(Engine::PostgreSql);
    let old = f.context();
    let victim = f.identify(505);
    f.run(
        "SET SESSION idle_session_timeout = '1s'".into(),
        "enable timeout on the editor only",
    );
    let active = f.app.active;
    let start = Instant::now();
    while f.app.connections[0].live.is_some() {
        f.app.poll();
        pause(start, "idle disconnect notification");
    }
    for _ in 0..5 {
        f.app.poll();
        let c = &f.app.connections[0];
        assert!(c.live.is_none() && c.can_resume() && c.connecting.is_none());
    }
    assert!(f.app.dialog.is_none());
    f.app.tab_mut().unwrap().editor.text = "SELECT pg_backend_pid(), current_schema(), 606".into();
    f.app.execute(false);
    f.wait("same SQL tab after disconnect", |_| true);
    f.check_workspace(&old);
    assert_eq!(f.app.active, active);
    let rows = &f.result().sets[0].rows;
    assert_eq!(rows.len(), 1);
    assert_ne!(
        rows[0][0].as_deref().unwrap().parse::<i32>().unwrap(),
        victim.0
    );
    assert_eq!(rows[0][1].as_deref(), Some(old.schema.as_str()));
    assert_eq!(rows[0][2].as_deref(), Some("606"));
    f.cleanup();
}

#[test]
#[ignore = "Requires disposable loopback Oracle (ORACLE_*), CREATE TABLE, SELECT V_$SESSION and ALTER SYSTEM"]
fn oracle_idle_sql_then_inspector_reload() {
    Fixture::new(Engine::Oracle).idle_and_inspector();
}

#[test]
#[ignore = "Requires DBEAR_TEST_OCI and disposable loopback Oracle (ORACLE_*), CREATE TABLE, SELECT V_$SESSION and ALTER SYSTEM"]
fn oracle_legacy_oci_idle_sql_then_inspector_reload() {
    let directory =
        env::var("DBEAR_TEST_OCI").expect("provide the Oracle Instant Client directory");
    let path = std::path::Path::new(&directory);
    assert!(
        path.is_absolute() && path.is_dir(),
        "invalid DBEAR_TEST_OCI"
    );
    Fixture::with_client(Engine::Oracle, Some(directory)).idle_and_inspector();
}

#[test]
#[ignore = "Requires disposable loopback PostgreSQL (PG*), CREATE TABLE and pg_terminate_backend"]
fn postgres_transaction_loss_does_not_repeat_writes() {
    Fixture::new(Engine::PostgreSql).lost_transaction();
}

#[test]
#[ignore = "Requires disposable loopback MySQL 8+ with TLS, DBEAR_MYSQL_PORT and DBEAR_MYSQL_PASSWORD"]
fn mysql_transaction_loss_does_not_repeat_writes() {
    Fixture::new(Engine::MySql).lost_transaction();
}

#[test]
#[ignore = "Requires disposable loopback Oracle (ORACLE_*), CREATE TABLE, SELECT V_$SESSION and ALTER SYSTEM"]
fn oracle_transaction_loss_does_not_repeat_writes() {
    Fixture::new(Engine::Oracle).lost_transaction();
}

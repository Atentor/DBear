//! Only use disposable Oracle PDBs and a dedicated, empty Data Pump schema.
use database::{Command, Engine, Event, Profile, SessionAction, TlsMode};
use dbear_oracle::{Session, pump};
use std::{
    env,
    sync::mpsc,
    time::{Duration, Instant},
};

fn profile() -> Profile {
    assert_eq!(
        env::var("ORACLE_HOST").as_deref(),
        Ok("127.0.0.1"),
        "Use a disposable Oracle instance on loopback"
    );
    Profile {
        engine: Engine::Oracle,
        host: env::var("ORACLE_HOST").unwrap(),
        port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
        database: env::var("ORACLE_SERVICE").unwrap(),
        user: env::var("ORACLE_USER").unwrap(),
        tls: TlsMode::Disable,
        ..Profile::default()
    }
}

struct Client(Session, mpsc::Receiver<()>);
impl Client {
    fn new(p: &Profile, monitor: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let wake = move || {
            let _ = tx.send(());
        };
        let password = env::var("ORACLE_PASSWORD").unwrap();
        let session = if monitor {
            Session::connect_monitor(p.clone(), password, wake)
        } else {
            Session::connect(p.clone(), password, wake)
        };
        let c = Self(session, rx);
        let event = c.recv();
        assert!(matches!(event, Event::Connected(_)), "{event:?}");
        c
    }
    fn recv(&self) -> Event {
        self.1.recv_timeout(Duration::from_secs(35)).unwrap();
        self.0.try_recv().unwrap()
    }
    fn run(&self, cmd: Command) -> Event {
        self.0.send(cmd).unwrap();
        self.recv()
    }
    fn exec(&self, sql: &str) -> database::QueryResult {
        let event = self.run(Command::Execute(sql.into()));
        let Event::Finished(result) = event else {
            panic!("{event:?}")
        };
        result
    }
}

#[test]
#[ignore = "Requires disposable Oracle with monitoring views and ALTER SYSTEM"]
fn current_session_is_protected_and_controls_are_scoped() {
    let p = profile();
    let monitor = Client::new(&p, true);
    let other = Client::new(&p, false);
    let sid: i32 = other
        .exec("select sys_context('USERENV','SID') from dual")
        .sets[0]
        .rows[0][0]
        .as_ref()
        .unwrap()
        .parse()
        .unwrap();
    other
        .0
        .send(Command::Execute(
            "BEGIN DBMS_SESSION.SLEEP(20); END;".into(),
        ))
        .unwrap();
    let start = Instant::now();
    let target = loop {
        let event = monitor.run(Command::ListSessions);
        let Event::Sessions(rows) = event else {
            panic!("{event:?}")
        };
        let this = rows.iter().find(|s| s.is_current).unwrap();
        assert!(this.target(SessionAction::Terminate).is_none());
        let own = rows.iter().find(|s| s.pid == sid).unwrap();
        if own
            .query
            .as_deref()
            .is_some_and(|q| q.contains("DBMS_SESSION.SLEEP"))
            && let Some(t) = own.target(SessionAction::CancelQuery)
        {
            break t;
        }
        assert!(start.elapsed() < Duration::from_secs(7), "{own:?}");
        std::thread::sleep(Duration::from_millis(80));
    };
    let mut old = target.clone();
    old.oracle.as_mut().unwrap().instance += 1;
    assert!(matches!(
        monitor.run(Command::ControlSession(old, SessionAction::CancelQuery)),
        Event::Error(_)
    ));
    let cancel = monitor.run(Command::ControlSession(
        target.clone(),
        SessionAction::CancelQuery,
    ));
    assert!(matches!(cancel, Event::SessionControlled), "{cancel:?}");
    let cancelled = other.recv();
    assert!(matches!(cancelled, Event::Error(_)), "{cancelled:?}");
    assert!(start.elapsed() < Duration::from_secs(15));
    assert!(matches!(
        monitor.run(Command::ControlSession(target, SessionAction::CancelQuery)),
        Event::Error(_)
    ));
    other.exec("SELECT 1 FROM dual");
    let start = Instant::now();
    other
        .0
        .send(Command::Execute(
            "BEGIN DBMS_SESSION.SLEEP(20); END;".into(),
        ))
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    other.0.cancel();
    let cancelled = other.recv();
    assert!(matches!(cancelled, Event::Error(_)), "{cancelled:?}");
    assert!(start.elapsed() < Duration::from_secs(15));
    other.exec("SELECT 1 FROM dual");
    let Event::Sessions(rows) = monitor.run(Command::ListSessions) else {
        panic!()
    };
    let idle = rows.into_iter().find(|s| s.pid == sid).unwrap();
    let target = idle.target(SessionAction::Terminate).unwrap();
    let killed = monitor.run(Command::ControlSession(target, SessionAction::Terminate));
    assert!(matches!(killed, Event::SessionControlled), "{killed:?}");
    let event = other.run(Command::Execute("SELECT 1 FROM dual".into()));
    assert!(
        matches!(event, Event::Disconnected(_) | Event::Error(_)),
        "{event:?}"
    );
}

#[test]
#[ignore = "Requires local Oracle Free with access to DBMS_XPLAN, V$SESSION and V$SQL"]
fn plan_uses_existing_cursor() {
    let p = profile();
    let monitor = Client::new(&p, true);
    let other = Client::new(&p, false);
    let function = format!("DBEAR_DELAY_{}", std::process::id());
    other.exec(&format!(
        "CREATE FUNCTION {function} RETURN NUMBER AS BEGIN DBMS_SESSION.SLEEP(6); RETURN 73; END;"
    ));
    other
        .0
        .send(Command::Execute(format!("SELECT {function}() FROM dual")))
        .unwrap();
    let start = Instant::now();
    let target = loop {
        let event = monitor.run(Command::ListSessions);
        let Event::Sessions(rows) = event else {
            panic!("{event:?}")
        };
        if let Some(t) = rows
            .iter()
            .find(|s| {
                s.query
                    .as_deref()
                    .is_some_and(|q| q.starts_with(&format!("SELECT {function}")))
            })
            .and_then(|s| s.plan_target())
        {
            break t;
        }
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(50));
    };
    let event = monitor.run(Command::ExplainSession(target));
    let complete = other.recv();
    other.exec(&format!("DROP FUNCTION {function}"));
    assert!(matches!(complete, Event::Finished(_)));
    let Event::SessionPlan(lines) = event else {
        panic!("{event:?}")
    };
    assert!(
        lines.iter().any(|s| s.contains("SELECT STATEMENT")),
        "{lines:?}"
    );
}

#[test]
#[ignore = "DBEAR_PUMP disposable empty Oracle schema with DATA_PUMP_DIR, uses ORACLE_PASSWORD"]
fn export_and_restore_schema() {
    let mut p = profile();
    p.user = "DBEAR_PUMP".into();
    if let Ok(path) = env::var("DBEAR_TEST_OCI") {
        p.oracle_legacy = true;
        p.oracle_client_dir = path;
    }
    let client = Client::new(&p, false);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let name = format!("DBEAR_{stamp}");
    let file = format!("{name}.dmp");
    let run = |import| {
        let request = pump::Request {
            import,
            directory: "DATA_PUMP_DIR".into(),
            file: file.clone(),
        };
        let job =
            pump::Job::start(p.clone(), env::var("ORACLE_PASSWORD").unwrap(), request).unwrap();
        let started = Instant::now();
        loop {
            if let Some(pump::Status::Finished(result)) = job.poll() {
                return result;
            }
            assert!(started.elapsed() < Duration::from_secs(180));
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    client.exec(&format!(
        "CREATE TABLE {name} (id NUMBER PRIMARY KEY, txt VARCHAR2(20))"
    ));
    client.exec(&format!("INSERT INTO {name} VALUES (1,'DBear')"));
    client.exec("COMMIT");
    run(false).unwrap();
    assert!(run(false).is_err(), "must not replace a prior dump");
    client.exec(&format!("DROP TABLE {name} PURGE"));
    run(true).unwrap();
    assert_eq!(
        client.exec(&format!("SELECT txt FROM {name}")).sets[0].rows[0][0].as_deref(),
        Some("DBear")
    );
    client.exec(&format!("DROP TABLE {name} PURGE"));
}

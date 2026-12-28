use database::{Command, Event, Profile, SessionAction, SessionActivity, TlsMode};
use restgo_postgres::Session;
use std::{
    env,
    sync::mpsc,
    time::{Duration, Instant},
};

struct Worker {
    session: Session,
    events: mpsc::Receiver<()>,
}

impl Worker {
    fn next(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(10)).unwrap();
        self.session.try_recv().unwrap()
    }

    fn request(&self, command: Command) -> Event {
        self.session.send(command).unwrap();
        self.next()
    }

    fn sessions(&self) -> Vec<SessionActivity> {
        match self.request(Command::ListSessions) {
            Event::Sessions(rows) => rows,
            unexpected => panic!("{unexpected:?}"),
        }
    }
}

#[test]
#[ignore = "Requires PGHOST, PGPORT, PGDATABASE, PGUSER, PGPASSWORD and a disposable database"]
fn session_controls() {
    let profile = Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        user: env::var("PGUSER").unwrap(),
        tls: match env::var("PGSSLMODE").as_deref() {
            Ok("disable") => TlsMode::Disable,
            Ok("require") => TlsMode::Require,
            Ok("verify-full") | Err(_) => TlsMode::VerifyFull,
            _ => panic!("unknown PGSSLMODE"),
        },
        ca_file: env::var("PGSSLROOTCERT").unwrap_or_default(),
        ..Profile::default()
    };
    let connect = |monitor| {
        let (sender, events) = mpsc::channel();
        let open = if monitor {
            Session::connect_monitor
        } else {
            Session::connect
        };
        let session = open(
            profile.clone(),
            env::var("PGPASSWORD").unwrap(),
            move || {
                let _ = sender.send(());
            },
        );
        let worker = Worker { session, events };
        assert!(matches!(worker.next(), Event::Connected(_)));
        worker
    };
    let observer = connect(true);
    let client = connect(false);
    let Event::Finished(result) =
        client.request(Command::Execute("SELECT pg_backend_pid()".into()))
    else {
        panic!("no PID");
    };
    let pid: i32 = result.sets[0].rows[0][0].as_ref().unwrap().parse().unwrap();
    let initial = observer.sessions();
    let monitor_index = initial.iter().position(|row| row.is_current).unwrap();
    assert!(initial[..monitor_index].iter().any(|row| row.pid == pid));
    assert!(
        initial[..monitor_index]
            .iter()
            .all(|row| row.backend_type.as_deref() == Some("client backend")
                || (row.backend_type.is_none() && row.user.is_some() && row.database.is_some()))
    );
    let own = initial.iter().find(|r| r.is_current).unwrap();
    assert_eq!(own.application.as_deref(), Some("DBear - Sessoes"));
    assert!(own.target(SessionAction::Terminate).is_none());
    let idle = initial.iter().find(|r| r.pid == pid).unwrap();
    assert_eq!(idle.user.as_ref(), Some(&profile.user));
    assert_eq!(idle.database.as_ref(), Some(&profile.database));
    assert!(idle.target(SessionAction::CancelQuery).is_none());
    let mut wrong = idle.target(SessionAction::Terminate).unwrap();
    wrong.backend_start = "stale".into();
    assert!(matches!(
        observer.request(Command::ControlSession(wrong, SessionAction::Terminate)),
        Event::Error(_)
    ));

    // Planning the query must finish while the other worker is still asleep.
    let sql = "SELECT pg_catalog.pg_sleep(30)";
    client.session.send(Command::Execute(sql.into())).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let active = loop {
        if let Some(row) = observer.sessions().into_iter().find(|r| {
            r.pid == pid && r.query.as_deref() == Some(sql) && r.state.as_deref() == Some("active")
        }) {
            break row;
        }
        assert!(Instant::now() < deadline, "query did not start");
        std::thread::sleep(Duration::from_millis(20));
    };
    let plan = observer.request(Command::ExplainSession(active.plan_target().unwrap()));
    assert!(
        matches!(plan, Event::SessionPlan(ref lines) if !lines.is_empty()),
        "{plan:?}"
    );
    let target = active.target(SessionAction::CancelQuery).unwrap();
    let mut stale = target.clone();
    stale.query_start = idle.query_start.clone();
    assert!(matches!(
        observer.request(Command::ControlSession(stale, SessionAction::CancelQuery)),
        Event::Error(_)
    ));
    assert!(matches!(
        observer.request(Command::ControlSession(target, SessionAction::CancelQuery)),
        Event::SessionControlled
    ));
    assert!(matches!(client.next(), Event::Error(e) if e.contains("57014")));
    assert!(matches!(
        client.request(Command::Execute("SELECT 1".into())),
        Event::Finished(_)
    ));
    assert!(matches!(
        observer.request(Command::ExplainSession(active.plan_target().unwrap())),
        Event::Error(_)
    ));
    assert!(matches!(
        observer.request(Command::ControlSession(
            idle.target(SessionAction::Terminate).unwrap(),
            SessionAction::Terminate
        )),
        Event::SessionControlled
    ));
    assert!(matches!(client.next(), Event::Disconnected(_)));
}

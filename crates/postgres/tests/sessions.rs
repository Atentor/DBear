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
    for measure in [false, true] {
        let plan = observer.request(Command::ExplainSelection {
            sql: "SELECT 42".into(),
            measure,
        });
        assert!(
            matches!(&plan,Event::SessionPlan(lines) if lines[0].contains("Node Type") && lines[0].contains("Actual Rows")==measure),
            "{plan:?}"
        );
    }
    assert!(matches!(
        observer.request(Command::ExplainSelection {
            sql: "SELECT 1; SELECT 2".into(),
            measure: true
        }),
        Event::Error(_)
    ));
    {
        let a = connect(false);
        let b = connect(false);
        let c = connect(false);
        let table = format!("dbear_session_chain_{}", std::process::id());
        let exec = |w: &Worker, sql: &str| {
            let event = w.request(Command::Execute(sql.into()));
            let Event::Finished(result) = event else {
                panic!("{event:?}")
            };
            result
        };
        let pid = |w: &Worker| {
            exec(w, "SELECT pg_backend_pid()").sets[0].rows[0][0]
                .as_ref()
                .unwrap()
                .parse::<i32>()
                .unwrap()
        };
        let (aid, bid, cid) = (pid(&a), pid(&b), pid(&c));
        exec(
            &a,
            &format!(
                "CREATE TABLE {table} (id integer primary key); INSERT INTO {table} VALUES(1),(2)"
            ),
        );
        for (w, id) in [(&a, 1), (&b, 2)] {
            exec(
                w,
                &format!("BEGIN;SELECT * FROM {table} WHERE id={id} FOR UPDATE"),
            );
        }
        for (w, id) in [(&b, 1), (&c, 2)] {
            w.session
                .send(Command::Execute(format!(
                    "SELECT * FROM {table} WHERE id={id} FOR UPDATE"
                )))
                .unwrap();
        }
        let until = Instant::now() + Duration::from_secs(4);
        loop {
            let rows = observer.sessions();
            let waits = |pid, parent| {
                rows.iter().any(|r| {
                    r.pid == pid
                        && r.diagnostics.blockers.iter().any(|p| p.pid == parent)
                        && r.diagnostics.transaction_ms.is_some()
                        && r.diagnostics.wait_ms.is_some()
                })
            };
            if waits(bid, aid) && waits(cid, bid) {
                break;
            }
            assert!(Instant::now() < until, "cadeia incompleta");
            std::thread::sleep(Duration::from_millis(30));
        }
        let reporter = connect(false);
        let health = restgo_postgres::admin::report(database::admin::Report::Health).unwrap();
        let complete = exec(&reporter, health);
        let role = format!("dbear_health_{}", std::process::id());
        exec(&reporter, &format!("CREATE ROLE {role}"));
        exec(&reporter, &format!("SET ROLE {role}"));
        let partial = exec(&reporter, health);
        exec(&reporter, "RESET ROLE");
        exec(&reporter, &format!("DROP ROLE {role}"));
        let complete = &complete.sets[0].rows[0];
        let partial = &partial.sets[0].rows[0];
        for (col, minimum) in [(2, 2), (3, 1), (4, 2)] {
            assert!(complete[col].as_deref().unwrap().parse::<u64>().unwrap() >= minimum);
            assert_eq!(partial[col], None);
        }
        assert_eq!(complete[5], partial[5], "total de sessões disponível");
        assert_eq!(complete.last().unwrap().as_deref(), Some("Completa"));
        assert!(
            partial
                .last()
                .unwrap()
                .as_deref()
                .is_some_and(|value| value.starts_with("Parcial"))
        );
        exec(&a, "ROLLBACK");
        assert!(matches!(b.next(), Event::Finished(_)));
        exec(&b, "ROLLBACK");
        assert!(matches!(c.next(), Event::Finished(_)));
        exec(&c, "ROLLBACK");
        assert!(
            observer
                .sessions()
                .iter()
                .filter(|r| [aid, bid, cid].contains(&r.pid))
                .all(|r| r.diagnostics.blockers.is_empty())
        );
        exec(&a, &format!("DROP TABLE {table}"));
    }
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

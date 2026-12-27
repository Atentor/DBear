//! Opt in with a disposable PostgreSQL instance. All test DDL is rolled back.
use database::{Command, Event, MAX_ROWS, ObjectKind, Profile, QueryResult, TlsMode};
use restgo_postgres::Session;
use std::env;
use std::sync::mpsc;
use std::time::Duration;

#[test]
#[ignore = "Requires PGHOST, PGPORT, PGDATABASE, PGUSER, PGPASSWORD and a disposable database"]
fn native_session() {
    let profile = Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        user: env::var("PGUSER").unwrap(),
        tls: match env::var("PGSSLMODE").as_deref() {
            Ok("disable") => TlsMode::Disable,
            Ok("verify-full") | Err(_) => TlsMode::VerifyFull,
            _ => panic!("PGSSLMODE must be verify-full or disable"),
        },
        ca_file: env::var("PGSSLROOTCERT").unwrap_or_default(),
        ..Default::default()
    };
    let (wake, events) = mpsc::channel();
    let session = Session::connect(
        profile.clone(),
        env::var("PGPASSWORD").unwrap(),
        move || {
            let _ = wake.send(());
        },
    );
    let next = || {
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        session.try_recv().unwrap()
    };
    let execute = |sql: &str| -> QueryResult {
        session.send(Command::Execute(sql.into())).unwrap();
        match next() {
            Event::Finished(result) => result,
            event => panic!("expected query results, got {event:?}"),
        }
    };
    match next() {
        Event::Connected(server) => {
            assert_eq!(server.user, profile.user);
            assert_eq!(server.database, profile.database);
            assert!(!server.version.is_empty());
        }
        event => panic!("expected connection, got {event:?}"),
    }
    let result = execute(
        "SELECT ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_backend_pid();
                          SELECT NULL, '', 'NULL', 42, 'café', '[1]'::jsonb;
                          SELECT 0 AS id WHERE false",
    );
    assert_eq!(result.sets.len(), 3);
    let expected_tls = if profile.tls == TlsMode::VerifyFull {
        "t"
    } else {
        "f"
    };
    assert_eq!(result.sets[0].rows[0][0].as_deref(), Some(expected_tls));
    assert_eq!(
        result.sets[1].rows[0],
        [
            None,
            Some("".into()),
            Some("NULL".into()),
            Some("42".into()),
            Some("café".into()),
            Some("[1]".into()),
        ]
    );
    assert_eq!(result.sets[2].columns, ["id"]);
    assert!(result.sets[2].rows.is_empty());

    execute(
        r#"BEGIN;
               CREATE SCHEMA dbadmin_native_test;
               CREATE TABLE dbadmin_native_test."Itens" (id bigint PRIMARY KEY, valor numeric(10,2));
               CREATE VIEW dbadmin_native_test.resumo AS SELECT id FROM dbadmin_native_test."Itens";"#,
    );
    session.send(Command::LoadCatalog).unwrap();
    match next() {
        Event::Catalog(catalog) => {
            assert!(!catalog.schemas.iter().any(|s| s.name.starts_with("pg_")));
            let schema = catalog
                .schemas
                .iter()
                .find(|s| s.name == "dbadmin_native_test")
                .unwrap();
            let table = schema.objects.iter().find(|o| o.name == "Itens").unwrap();
            assert_eq!(table.kind, ObjectKind::Table);
            assert_eq!(table.columns.len(), 2);
            assert!(table.columns[0].primary_key);
            assert!(!table.columns[0].nullable);
            assert!(table.columns[1].nullable);
            assert_eq!(table.columns[1].data_type, "numeric(10,2)");
            assert!(schema.objects.iter().any(|o| o.kind == ObjectKind::View));
        }
        event => panic!("expected catalog, got {event:?}"),
    }
    execute("ROLLBACK");

    let result = execute("SELECT generate_series(1, 2500)");
    assert_eq!(result.affected, 2500);
    assert_eq!(result.sets[0].rows.len(), MAX_ROWS);
    assert!(result.truncated);
    session
        .send(Command::Execute(
            "SELECT generate_series(1, 2500); SELECT 1/0".into(),
        ))
        .unwrap();
    assert!(matches!(next(), Event::Error(message) if message.contains("22012")));

    session
        .send(Command::Execute("SELECT pg_sleep(20)".into()))
        .unwrap();
    assert!(session.send(Command::LoadCatalog).is_err());
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0..5 {
        session.cancel();
    }
    assert!(session.send(Command::LoadCatalog).is_err());
    match next() {
        Event::Error(message) => assert!(message.contains("57014"), "{message}"),
        event => panic!("expected cancellation, got {event:?}"),
    }
    assert_eq!(execute("SELECT 1").affected, 1);
    verify_drop_during_query(profile.clone(), execute);
    execute("SET idle_session_timeout = '300ms'");
    assert!(matches!(next(), Event::Disconnected(_)));
    assert!(session.send(Command::LoadCatalog).is_err());

    for sql in [
        "CREATE TEMP TABLE copy_test (n int); COPY copy_test FROM STDIN",
        "COPY (SELECT 1) TO STDOUT",
    ] {
        let (wake, events) = mpsc::channel();
        let session = Session::connect(
            profile.clone(),
            env::var("PGPASSWORD").unwrap(),
            move || {
                let _ = wake.send(());
            },
        );
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        assert!(matches!(session.try_recv(), Some(Event::Connected(_))));
        session.send(Command::Execute(sql.into())).unwrap();
        events
            .recv_timeout(Duration::from_secs(3))
            .expect("COPY left the worker waiting for input");
        match session.try_recv() {
            Some(Event::Disconnected(message)) => assert!(message.contains("COPY"), "{message}"),
            event => panic!("expected immediate disconnect for {sql}, got {event:?}"),
        }
        assert!(session.send(Command::LoadCatalog).is_err());
    }

    // Optional: the same disposable server under an address absent from its SAN.
    if profile.tls == TlsMode::VerifyFull
        && let Ok(host) = env::var("DBADMIN_TEST_MISMATCH_HOST")
    {
        let (wake, events) = mpsc::channel();
        let session = Session::connect(Profile { host, ..profile }, String::new(), move || {
            let _ = wake.send(());
        });
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        match session.try_recv() {
            Some(Event::Disconnected(error)) => {
                assert!(
                    error.contains("TLS") && error.contains("valid for"),
                    "{error}"
                );
            }
            other => panic!("expected TLS hostname failure, got {other:?}"),
        }
    }
}

/// Closing a connection with an active query must interrupt work on the server.
fn verify_drop_during_query(profile: Profile, observe: impl Fn(&str) -> QueryResult) {
    let (wake, events) = mpsc::channel();
    let session = Session::connect(profile, env::var("PGPASSWORD").unwrap(), move || {
        let _ = wake.send(());
    });
    events.recv_timeout(Duration::from_secs(15)).unwrap();
    assert!(matches!(session.try_recv(), Some(Event::Connected(_))));
    session
        .send(Command::Execute("SELECT pg_backend_pid()".into()))
        .unwrap();
    events.recv_timeout(Duration::from_secs(5)).unwrap();
    let Some(Event::Finished(result)) = session.try_recv() else {
        panic!("expected backend pid");
    };
    let pid: i32 = result.sets[0].rows[0][0].as_ref().unwrap().parse().unwrap();
    let state_matches = |expected: Option<&str>| {
        (0..60).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            let result = observe(&format!(
                "SELECT state FROM pg_stat_activity WHERE pid = {pid}"
            ));
            let state = result.sets[0]
                .rows
                .first()
                .and_then(|row| row[0].as_deref());
            state == expected
        })
    };
    session
        .send(Command::Execute("SELECT pg_sleep(20)".into()))
        .unwrap();
    assert!(state_matches(Some("active")));
    drop(session);
    assert!(state_matches(None), "backend still executing after drop");
}

//! Opt in on a disposable loopback server with CREATEDB and compatible PostgreSQL tools.
use database::{Command, Event, Profile, QueryResult, TlsMode};
use restgo_postgres::{
    Session,
    backup::{Job, Operation, ReviewJob, Scope, Selection},
};
use std::{
    env, fs,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

fn connect(profile: &Profile) -> impl Fn(&str) -> Result<QueryResult, String> + use<> {
    let (wake, events) = mpsc::channel();
    let session = Session::connect(
        profile.clone(),
        env::var("PGPASSWORD").unwrap(),
        move || {
            let _ = wake.send(());
        },
    );
    let next = move |session: &Session| {
        events
            .recv_timeout(Duration::from_secs(15))
            .map_err(|e| e.to_string())?;
        session
            .try_recv()
            .ok_or_else(|| "missing session event".to_string())
    };
    match next(&session).unwrap() {
        Event::Connected(_) => {}
        event => panic!("expected connection, got {event:?}"),
    }
    move |sql| {
        session.send(Command::Execute(sql.into()))?;
        match next(&session)? {
            Event::Finished(result) => Ok(result),
            event => Err(format!("{sql}: {event:?}")),
        }
    }
}

struct TestDatabase<'a> {
    admin: &'a dyn Fn(&str) -> Result<QueryResult, String>,
    profile: Profile,
}

impl Drop for TestDatabase<'_> {
    fn drop(&mut self) {
        let name = &self.profile.database;
        if let Err(error) = (self.admin)(&format!(r#"DROP DATABASE "{name}""#)) {
            if !std::thread::panicking() {
                panic!("{error}");
            }
            eprintln!("{error}");
        }
    }
}

#[test]
#[ignore = "Requires disposable loopback PostgreSQL, PG connection variables and DBADMIN_PG_BIN"]
fn reindex_and_restore_custom_archive() {
    let bin = PathBuf::from(env::var_os("DBADMIN_PG_BIN").unwrap());
    let profile = Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        user: env::var("PGUSER").unwrap(),
        tls: match env::var("PGSSLMODE").as_deref() {
            Ok("disable") => TlsMode::Disable,
            Ok("require") => TlsMode::Require,
            Ok("verify-full") | Err(_) => TlsMode::VerifyFull,
            _ => panic!("PGSSLMODE must be verify-full, require or disable"),
        },
        ca_file: env::var("PGSSLROOTCERT").unwrap_or_default(),
        ..Profile::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("DBear cópia 国.backup");
    let suffix = dir.path().file_name().unwrap().to_str().unwrap();
    let admin = connect(&profile);
    let create = |role: &str| {
        let database = format!("DBear {role} café国?x=y' {suffix}");
        admin(&format!(r#"CREATE DATABASE "{database}""#)).unwrap();
        TestDatabase {
            admin: &admin,
            profile: Profile {
                database,
                ..profile.clone()
            },
        }
    };
    let source = create("source");
    let target = create("target");
    let start = |db: &Profile, operation| {
        Job::start(
            db.clone(),
            env::var("PGPASSWORD").unwrap(),
            bin.clone(),
            file.clone(),
            operation,
        )
        .unwrap()
    };
    let finish = |mut job: Job| {
        let started = Instant::now();
        loop {
            if let Some(result) = job.poll() {
                break result;
            }
            assert!(started.elapsed() < Duration::from_secs(45), "job timed out");
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let run = |db, operation| finish(start(db, operation));
    let review = |profile: &Profile, operation, selection| {
        let job = ReviewJob::start(
            profile.clone(),
            || Ok(zeroize::Zeroizing::new(env::var("PGPASSWORD").unwrap())),
            bin.clone(),
            file.clone(),
            operation,
            selection,
            true,
        )
        .unwrap();
        let start = Instant::now();
        loop {
            if let Some(result) = job.poll() {
                break result;
            }
            assert!(start.elapsed() < Duration::from_secs(45));
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let apply = |profile: &Profile, review| {
        finish(
            Job::start_reviewed(
                profile.clone(),
                || Ok(zeroize::Zeroizing::new(env::var("PGPASSWORD").unwrap())),
                review,
            )
            .unwrap(),
        )
    };
    let sql = connect(&source.profile);
    sql("CREATE TABLE antes (id int);
         CREATE TABLE itens (id int PRIMARY KEY, nome text);
         INSERT INTO itens VALUES (1, 'café')")
    .unwrap();
    let reindex = sql(&format!(
        r#"REINDEX (VERBOSE) DATABASE "{}""#,
        source.profile.database
    ))
    .unwrap();
    assert!(
        reindex.notices.contains("itens_pkey"),
        "{}",
        reindex.notices
    );
    for command in [
        "ANALYZE VERBOSE itens",
        "VACUUM (VERBOSE)",
        "VACUUM (VERBOSE) itens",
        "VACUUM (ANALYZE, VERBOSE) itens",
        "REINDEX (VERBOSE) TABLE itens",
        "REINDEX (VERBOSE) INDEX itens_pkey",
    ] {
        assert!(sql(command).unwrap().notices.contains("itens"), "{command}");
        assert!(sql("SELECT 1").unwrap().notices.is_empty());
    }
    run(&source.profile, Operation::Dump(Scope::All)).unwrap();
    let archive = fs::read(&file).unwrap();
    assert!(archive.starts_with(b"PGDMP"));
    let secret = env::var("PGPASSWORD").unwrap();
    if secret.len() >= 16 {
        assert!(
            !archive
                .windows(secret.len())
                .any(|v| v == secret.as_bytes()),
            "Unexpected test credential in the dump"
        );
    }
    let missing = Profile {
        database: format!("missing {suffix}"),
        ..profile
    };
    assert!(run(&missing, Operation::Dump(Scope::All)).is_err());
    assert_eq!(fs::read(&file).unwrap(), archive);
    sql("BEGIN; LOCK TABLE itens IN ACCESS EXCLUSIVE MODE").unwrap();
    let job = start(&source.profile, Operation::Dump(Scope::All));
    let wait = Instant::now();
    loop {
        let blocked =
            sql("SELECT count(*) FROM pg_locks WHERE NOT granted AND relation = 'itens'::regclass")
                .unwrap();
        if blocked.sets[0].rows[0][0].as_deref() == Some("1") {
            break;
        }
        assert!(
            wait.elapsed() < Duration::from_secs(15),
            "pg_dump did not reach the lock"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    job.cancel();
    assert!(finish(job).unwrap_err().contains("cancelado"));
    sql("ROLLBACK").unwrap();
    sql("BEGIN; LOCK TABLE itens IN ACCESS EXCLUSIVE MODE").unwrap();
    // Terminate only the client's own pg_dump worker on this test's locked
    // table. A transport loss must never replace the last known good file.
    let observe = connect(&source.profile);
    let mut job = start(&source.profile, Operation::Dump(Scope::All));
    let wait = Instant::now();
    let mut killed = false;
    loop {
        if let Some(result) = job.poll() {
            assert!(killed && result.is_err());
            break;
        }
        let drop_worker = observe(
            "SELECT pg_terminate_backend(a.pid)
            FROM pg_stat_activity a JOIN pg_locks l ON l.pid=a.pid
            WHERE a.datname=current_database() AND a.usename=current_user
              AND a.application_name IN ('DBear','pg_dump') AND a.pid<>pg_backend_pid()
              AND l.database=(SELECT oid FROM pg_database WHERE datname=current_database())
              AND l.relation='itens'::regclass AND NOT l.granted",
        )
        .unwrap();
        killed |= !drop_worker.sets[0].rows.is_empty();
        assert!(wait.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(50));
    }
    sql("ROLLBACK").unwrap();
    drop(sql);
    assert_eq!(fs::read(&file).unwrap(), archive);

    let restore = |clean| {
        run(
            &target.profile,
            Operation::Restore {
                clean,
                ownership: false,
            },
        )
    };
    let import = Operation::Restore {
        clean: false,
        ownership: false,
    };
    let inspected = review(&target.profile, import, Selection::Database).unwrap();
    assert!(inspected.summary.contains("TABLE DATA public itens"));
    assert!(inspected.preview.contains("CREATE TABLE"));
    let report = apply(&target.profile, inspected).unwrap();
    assert!(report.contains("Inventário verificado"), "{report}");
    if secret.len() >= 16 {
        assert!(!report.contains(&secret));
    }
    let sql = connect(&target.profile);
    let state = || {
        let result =
            sql("SELECT nome, to_regclass('antes'), to_regclass('itens_pkey') FROM itens").unwrap();
        result.sets.into_iter().next().unwrap().rows
    };
    let expected = [["café", "antes", "itens_pkey"].map(|s| Some(s.to_owned()))];
    assert_eq!(state(), expected);
    // A conflict on itens must also roll back the earlier CREATE TABLE antes.
    sql("DROP TABLE antes; UPDATE itens SET nome = 'local'").unwrap();
    assert!(restore(false).is_err());
    assert_eq!(
        state(),
        [[Some("local".into()), None, Some("itens_pkey".into())]]
    );
    restore(true).unwrap();
    assert_eq!(state(), expected);

    run(&source.profile, Operation::Dump(Scope::Schema)).unwrap();
    restore(true).unwrap();
    assert!(state().is_empty());
    run(&source.profile, Operation::Dump(Scope::Data)).unwrap();
    restore(false).unwrap();
    assert_eq!(state(), expected);
    let source_sql = connect(&source.profile);
    source_sql(
        r#"CREATE SCHEMA "Me.*"; CREATE SCHEMA "Me.other";
        CREATE TABLE "Me.*".items (n int); CREATE TABLE "Me.other".items (n int);
        INSERT INTO "Me.*".items VALUES (11); INSERT INTO "Me.other".items VALUES (22)"#,
    )
    .unwrap();
    sql(r#"CREATE SCHEMA "Me.*"; CREATE SCHEMA "Me.other";
        CREATE TABLE "Me.*".items (n int); CREATE TABLE "Me.other".items (n int);
        INSERT INTO "Me.other".items VALUES (99)"#)
    .unwrap();
    let scoped_source = Profile {
        schema: "Me.*".into(),
        ..source.profile.clone()
    };
    let scoped_target = Profile {
        schema: scoped_source.schema.clone(),
        ..target.profile.clone()
    };
    run(&scoped_source, Operation::Dump(Scope::Data)).unwrap();
    let missing_schema = Profile {
        schema: "Me.other".into(),
        ..target.profile.clone()
    };
    assert!(
        run(&missing_schema, import).is_err(),
        "An empty selection must fail"
    );
    assert!(
        review(
            &target.profile,
            import,
            Selection::Schemas(vec!["Me.other".into()])
        )
        .is_err()
    );
    let listing = std::process::Command::new(
        Operation::Restore {
            clean: false,
            ownership: false,
        }
        .executable(&bin),
    )
    .arg("--list")
    .stdin(fs::File::open(&file).unwrap())
    .output()
    .unwrap();
    assert!(
        listing.status.success(),
        "{}",
        String::from_utf8_lossy(&listing.stderr)
    );
    let listing = String::from_utf8_lossy(&listing.stdout);
    assert!(listing.contains("TABLE DATA Me.* items"));
    assert!(!listing.contains("Me.other"));
    // A wider archive must still restore only the selected namespace.
    run(&source.profile, Operation::Dump(Scope::Data)).unwrap();
    run(
        &scoped_target,
        Operation::Restore {
            clean: false,
            ownership: false,
        },
    )
    .unwrap();
    let contents =
        sql(r#"SELECT (SELECT sum(n) FROM "Me.*".items), (SELECT sum(n) FROM "Me.other".items)"#)
            .unwrap();
    assert_eq!(
        contents.sets[0].rows[0],
        [Some("11".into()), Some("99".into())]
    );
    source_sql(r#"CREATE VIEW "Me.*".other_items AS SELECT * FROM "Me.other".items"#).unwrap();
    let prepared = review(
        &source.profile,
        Operation::Dump(Scope::All),
        Selection::Schemas(vec!["Me.*".into()]),
    )
    .unwrap();
    assert!(prepared.summary.contains("other_items") && prepared.summary.contains("Me.other"));
    let prepared = review(
        &source.profile,
        Operation::Dump(Scope::All),
        Selection::Schemas(vec!["Me.*".into(), "Me.other".into()]),
    )
    .unwrap();
    apply(&source.profile, prepared).unwrap();
    let selected = review(
        &target.profile,
        import,
        Selection::Tables {
            schema: "Me.*".into(),
            names: vec!["items".into()],
        },
    )
    .unwrap();
    assert!(selected.summary.contains("TABLE Me.* items"));
    assert!(!selected.summary.contains("TABLE Me.other items"));
    sql(r#"ALTER TABLE "Me.*".items RENAME TO was_items; CREATE TABLE "Me.*".items (n int)"#)
        .unwrap();
    assert!(
        apply(&target.profile, selected)
            .unwrap_err()
            .contains("mudaram")
    );
    let selected = review(
        &target.profile,
        import,
        Selection::Schemas(vec!["Me.*".into()]),
    )
    .unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .and_then(|mut f| std::io::Write::write_all(&mut f, b"changed"))
        .unwrap();
    assert!(
        apply(&target.profile, selected)
            .unwrap_err()
            .contains("arquivo mudou")
    );
}

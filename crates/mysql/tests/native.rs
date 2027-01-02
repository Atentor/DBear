//! Opt-in, disposable MySQL on loopback. Tests use only uniquely named tables
//! in the dedicated 'dbear' database.
use database::{
    Command, DatabaseProvider, DatabaseSession, Engine, Event, GridBatch, GridChange, PageDelivery,
    Profile, QueryResult, SessionContext, SessionPurpose, TlsMode,
};
use dbear_mysql::Provider;
use std::time::{Duration, Instant};

fn profile() -> Profile {
    let tls = if std::env::var("DBEAR_MYSQL_TEST_PLAINTEXT").as_deref() == Ok("1") {
        TlsMode::Disable
    } else {
        TlsMode::Require
    };
    Profile {
        engine: Engine::MySql,
        host: "127.0.0.1".into(),
        port: std::env::var("DBEAR_MYSQL_PORT").unwrap().parse().unwrap(),
        user: "root".into(),
        database: "dbear".into(),
        show_all_databases: true,
        tls,
        ..Default::default()
    }
}
fn recv(s: &dyn DatabaseSession) -> Event {
    let start = Instant::now();
    loop {
        if let Some(event) = s.try_recv() {
            return event;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "timeout");
        std::thread::sleep(Duration::from_millis(3));
    }
}
fn open(profile: Profile) -> Box<dyn DatabaseSession> {
    Provider.open(
        profile,
        std::env::var("DBEAR_MYSQL_PASSWORD").unwrap(),
        SessionPurpose::Editor,
        Box::new(|| {}),
    )
}
fn login() -> (Box<dyn DatabaseSession>, SessionContext) {
    let s = open(profile());
    let context = match recv(&*s) {
        Event::Connected(info) => info.context,
        other => panic!("{other:?}"),
    };
    assert_eq!(context.schema, "dbear");
    (s, context)
}
fn send(s: &dyn DatabaseSession, c: Command) -> Event {
    s.send(c).unwrap();
    recv(s)
}
fn result(e: Event) -> QueryResult {
    match e {
        Event::Finished(r) => r,
        other => panic!("{other:?}"),
    }
}
fn sql(s: &dyn DatabaseSession, q: &str) -> QueryResult {
    result(send(s, Command::GridQuery(q.into())))
}
fn bound(q: &str, values: Vec<Option<String>>, read_only: bool) -> Command {
    let (mut delivery, _) = PageDelivery::new(Box::new(|| {}), false);
    delivery.binds = values;
    delivery.read_only = read_only;
    Command::Interactive {
        sql: q.into(),
        script: false,
        delivery,
    }
}
fn name(suffix: &str) -> String {
    format!("dbear_test_{}_{suffix}", std::process::id())
}

#[test]
#[ignore = "Local DBEAR_MYSQL_PORT, DBEAR_MYSQL_PASSWORD, DBEAR_MYSQL_READER (SELECT on dbear.* only)"]
fn limited_catalog_and_monitor() {
    let mut p = profile();
    p.user = std::env::var("DBEAR_MYSQL_READER").unwrap();
    p.read_only = true;
    let s = open(p.clone());
    let context = match recv(&*s) {
        Event::Connected(info) => info.context,
        other => panic!("{other:?}"),
    };
    assert!(
        matches!(send(&*s,Command::LoadCatalog),Event::Catalog(cat) if cat.matches_context(&context))
    );
    result(send(
        &*s,
        bound("SHOW GRANTS FOR CURRENT_USER()", vec![], true),
    ));
    let r = result(send(
        &*s,
        bound("SELECT REPLACE('ab','b','c')", vec![], true),
    ));
    assert_eq!(r.sets[0].rows[0][0].as_deref(), Some("ac"));
    let measure = || Command::ExplainSelection {
        sql: "SELECT 1".into(),
        measure: true,
    };
    assert!(s.send(measure()).is_err());
    p.expected_workspace = Some(Box::new(context.workspace().clone()));
    let monitor = Provider.open(
        p,
        std::env::var("DBEAR_MYSQL_PASSWORD").unwrap(),
        SessionPurpose::Monitor,
        Box::new(|| {}),
    );
    assert!(matches!(recv(&*monitor), Event::Connected(_)));
    assert!(monitor.send(measure()).is_err());
    let event = send(&*monitor, Command::ListSessions);
    let Event::Sessions(rows) = event else {
        panic!("{event:?}")
    };
    assert!(rows.iter().any(|r| r.is_current));
    assert!(
        rows.iter()
            .all(|r| r.target(database::SessionAction::Terminate).is_none())
    );
}

#[test]
#[ignore = "DBEAR_MYSQL_TLS_DIR with local CA, client PEM and dbear_cert REQUIRE X509"]
fn mutual_tls_and_verified_server() {
    let dir = std::path::PathBuf::from(std::env::var("DBEAR_MYSQL_TLS_DIR").unwrap());
    let path = |name: &str| dir.join(name).display().to_string();
    let mut p = profile();
    p.user = "dbear_cert".into();
    p.tls = TlsMode::VerifyFull;
    p.ca_file = path("ca.pem");
    assert!(matches!(recv(&*open(p.clone())), Event::Disconnected(_)));
    p.mysql_cert_file = path("client-cert.pem");
    p.mysql_key_file = path("client-key.pem");
    let s = open(p);
    match recv(&*s) {
        Event::Connected(info) => assert!(info.user.starts_with("dbear_cert@")),
        other => panic!("{other:?}"),
    }
    assert!(matches!(send(&*s, Command::Ping), Event::Pong));
}

#[test]
#[ignore = "DBEAR_MYSQL_PORT, DBEAR_MYSQL_PASSWORD"]
fn native_session_tls_catalog_scopes_and_cancellation() {
    let (s, ctx) = login();
    let s = &*s;
    let ssl = sql(s, "SHOW SESSION STATUS LIKE 'Ssl_cipher'");
    assert_eq!(
        ssl.sets[0].rows[0][1].as_ref().unwrap().is_empty(),
        profile().tls == TlsMode::Disable
    );
    assert!(
        matches!(send(s,Command::ListDatabases),Event::Databases(db) if db.contains(&"dbear".into()))
    );
    assert!(
        matches!(send(s,Command::LoadMetadata(database::CatalogScope::Roots)),Event::Catalog(c) if c.matches_context(&ctx) && c.databases.contains(&"dbear".into()))
    );
    assert!(
        s.send_scoped(
            &ctx,
            Command::LoadMetadata(database::CatalogScope::Group(
                "mysql".into(),
                database::ObjectKind::Table
            )),
            None
        )
        .is_err()
    );
    let other = SessionContext::from(ctx.workspace().clone());
    let mut wrong = ctx.workspace().clone();
    wrong.mysql_server_uuid = Some("outro-servidor".into());
    let mut p = profile();
    p.expected_workspace = Some(Box::new(wrong));
    assert!(matches!(recv(&*open(p)), Event::Disconnected(_)));
    s.send_scoped(&other, Command::Execute("SELECT 1".into()), None)
        .unwrap();
    assert!(matches!(recv(s), Event::Error(_)));
    sql(s, "USE information_schema");
    s.send_scoped(&ctx, Command::Execute("SELECT 1".into()), None)
        .unwrap();
    assert!(matches!(recv(s), Event::Error(_)));
    sql(s, "USE dbear");
    assert!(matches!(send(s, Command::Ping), Event::Pong));
    s.send(Command::Execute("SELECT SLEEP(30)".into())).unwrap();
    assert!(s.send(Command::Ping).is_err());
    std::thread::sleep(Duration::from_millis(300));
    s.cancel();
    assert!(matches!(recv(s), Event::Error(_)));
    assert_eq!(
        sql(s, "SELECT 42").sets[0].rows[0][0].as_deref(),
        Some("42")
    );
    let mut p = profile();
    p.tls = TlsMode::VerifyFull;
    assert!(matches!(recv(&*open(p)), Event::Disconnected(_)));
}

#[test]
#[ignore = "DBEAR_MYSQL_PORT, DBEAR_MYSQL_PASSWORD"]
fn script_bind_results_cursor_and_read_only() {
    let (s, _ctx) = login();
    let s = &*s;
    let r = result(send(
        s,
        bound(
            "SELECT ? AS txt, ? AS missing, ? + 2 AS n",
            vec![Some("á🐻'; DROP TABLE x;".into()), None, Some("40".into())],
            true,
        ),
    ));
    assert_eq!(
        r.sets[0].rows[0],
        [Some("á🐻'; DROP TABLE x;".into()), None, Some("42".into())]
    );
    for rejected in [
        "DELETE FROM t",
        "SELECT 1; DROP TABLE t",
        "SELECT 1 INTO OUTFILE 't'",
        "WITH x AS (SELECT 1) UPDATE t SET a=0",
        "DELIMITER //\nSELECT 1; DELETE FROM t//",
    ] {
        assert!(matches!(
            send(s, bound(rejected, vec![], true)),
            Event::Error(_)
        ));
    }
    let p = name("proc");
    let script = format!(
        "DELIMITER //\nCREATE PROCEDURE {p}() BEGIN SELECT 'a;b'; SELECT 'end'; END//\nDELIMITER ;\nCALL {p}(); DROP PROCEDURE {p};"
    );
    let r = result(send(s, Command::GridScript(script)));
    assert_eq!(r.sets.len(), 2);
    assert_eq!(r.sets[1].rows[0][0].as_deref(), Some("end"));
    assert!(s.take_catalog_change().ddl);
    assert!(!s.take_catalog_change().ddl);
    let (delivery, preview) = PageDelivery::new(Box::new(|| {}), false);
    let digits = "(SELECT 0 n UNION ALL SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3 UNION ALL SELECT 4 UNION ALL SELECT 5 UNION ALL SELECT 6 UNION ALL SELECT 7)";
    let script = format!(
        "SELECT 1 FROM {digits} a CROSS JOIN {digits} b CROSS JOIN {digits} c CROSS JOIN {digits} d; SELECT 42"
    );
    let r = result(send(s, Command::GridScript(script)));
    assert!(r.truncated);
    assert_eq!(r.sets[0].rows.len(), database::MAX_ROWS);
    assert_eq!(r.sets[1].rows[0][0].as_deref(), Some("42"));
    let long = "SELECT 1;".repeat(101) + "SET @dbear_end = 42;";
    let r = result(send(s, Command::GridScript(long)));
    assert!(r.truncated);
    assert_eq!(r.sets.len(), 100);
    assert_eq!(
        sql(s, "SELECT @dbear_end").sets[0].rows[0][0].as_deref(),
        Some("42")
    );
    let page_sql = format!(
        "SELECT 1+a.n+8*b.n+64*c.n AS n,NULL,REPEAT('🐻',2) FROM {digits} a CROSS JOIN {digits} b CROSS JOIN {digits} c ORDER BY n"
    );
    let mut r = result(send(
        s,
        Command::Interactive {
            sql: page_sql,
            script: false,
            delivery,
        },
    ));
    assert_eq!(r.sets[0].rows.len(), 100);
    assert_eq!(preview.try_recv().unwrap().set.rows, r.sets[0].rows);
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
    assert!(matches!(send(s, Command::Ping), Event::Pong));
    let mut r = result(send(s, Command::FetchRows(r.cursor.take().unwrap())));
    assert_eq!(r.sets[0].rows[0][0].as_deref(), Some("101"));
    let r = result(send(s, Command::FetchExportBatch(r.cursor.take().unwrap())));
    assert_eq!(r.sets[0].rows.len(), 312);
    assert_eq!(r.sets[0].rows.last().unwrap()[0].as_deref(), Some("512"));
    assert!(r.cursor.is_none());

    let mut first = sql(
        s,
        &format!("SELECT a.n FROM {digits} a CROSS JOIN {digits} b CROSS JOIN {digits} c"),
    );
    let stale = first.cursor.take().unwrap();
    let page = result(send(
        s,
        bound(
            &format!("SELECT n FROM {digits} AS d ORDER BY n LIMIT ? OFFSET ?"),
            vec![Some("2".into()), Some("3".into())],
            false,
        ),
    ));
    assert_eq!(
        page.sets[0].rows,
        [vec![Some("3".to_owned())], vec![Some("4".to_owned())]]
    );
    assert!(matches!(
        send(s, Command::FetchRows(stale)),
        Event::Error(_)
    ));

    // A failed step aborts the remaining script without losing the session.
    let script = format!(
        "SET @done=1; SELECT * FROM {}; SET @done=2",
        name("missing")
    );
    assert!(
        matches!(send(s, Command::GridScript(script)), Event::Error(e) if e.contains("2 de 3"))
    );
    assert_eq!(
        sql(s, "SELECT @done").sets[0].rows[0][0].as_deref(),
        Some("1")
    );
}

#[test]
#[ignore = "DBEAR_MYSQL_PORT, DBEAR_MYSQL_PASSWORD"]
fn editable_grid_and_transaction_ownership() {
    let (s, ctx) = login();
    let s = &*s;
    let t = name("grid");
    sql(
        s,
        &format!(
            "CREATE TABLE {t}(id BIGINT UNSIGNED PRIMARY KEY AUTO_INCREMENT,nome VARCHAR(120) NOT NULL, b BLOB, dt DATETIME(3) DEFAULT '2023-04-12 00:00:00', n DECIMAL(16,3), doc JSON, g INT GENERATED ALWAYS AS (CHAR_LENGTH(nome)) STORED) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4"
        ),
    );
    let select = format!("SELECT id,nome AS apelido,b,dt,n,doc,g FROM {t} ORDER BY id");
    let data = sql(s, &select);
    let target = data.grid.unwrap().unwrap();
    assert!(target.columns[0].key && target.columns[0].defaulted && target.columns[6].generated);
    assert!(data.sets[0].column_keys[0].primary);
    assert_eq!(target.columns[1].name, "nome");
    let batch = |changes| {
        Command::SaveGrid(GridBatch {
            target: target.clone(),
            changes,
        })
    };
    let insert = || GridChange::Insert {
        values: vec![
            (1, Some("Ação 🐻".into())),
            (2, Some("0x00A1FF".into())),
            (4, Some("123.450".into())),
            (5, Some("[1,2]".into())),
        ],
    };
    let saved = match send(s, batch(vec![insert()])) {
        Event::GridSaved(g) => g,
        other => panic!("{other:?}"),
    };
    assert!(!saved.in_transaction);
    let original = saved.rows[0].clone().unwrap();
    assert_eq!(original, sql(s, &select).sets[0].rows[0]);
    assert_eq!(original[2].as_deref(), Some("0x00A1FF"));
    assert_eq!(original[6].as_deref(), Some("6"));
    let update = || GridChange::Update {
        original: original.clone(),
        values: vec![(1, Some("Outro".into())), (2, None)],
    };
    s.send_scoped(&ctx, batch(vec![update()]), Some(false))
        .unwrap();
    match recv(s) {
        Event::GridSaved(g) => assert!(g.in_transaction),
        other => panic!("{other:?}"),
    };
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    assert!(
        matches!(send(s,batch(vec![insert(),update()])),Event::Error(e) if e.contains("outra sessão"))
    );
    assert_eq!(sql(s, &select).sets[0].rows.len(), 1);
    assert_eq!(sql(s, &select).sets[0].rows[0][1].as_deref(), Some("Outro"));
    assert!(matches!(
        send(s, Command::ApplyDdl(format!("DROP TABLE {t}"))),
        Event::Error(_)
    ));
    sql(s, "ROLLBACK");
    assert_eq!(sql(s, &select).sets[0].rows[0], original);
    let (other, _) = login();
    sql(
        &*other,
        &format!("UPDATE {t} SET nome='concorrente' WHERE id=1"),
    );
    assert!(matches!(send(s,batch(vec![update()])),Event::Error(e) if e.contains("outra sessão")));
    let original = sql(s, &select).sets.remove(0).rows.remove(0);
    assert!(matches!(
        send(s, batch(vec![GridChange::Delete { original }])),
        Event::GridSaved(_)
    ));
    assert!(sql(s, &select).sets[0].rows.is_empty());
    assert!(
        sql(s, &format!("SELECT nome FROM {t}"))
            .grid
            .unwrap()
            .is_err()
    );
    assert!(
        sql(s, &format!("SELECT id,1 AS nome FROM {t}"))
            .grid
            .unwrap()
            .is_err()
    );
    sql(
        s,
        &format!(
            "CREATE TEMPORARY TABLE {t}(id BIGINT PRIMARY KEY,nome TEXT,b BLOB,dt DATETIME,n INT,doc TEXT,g INT) ENGINE=MyISAM"
        ),
    );
    assert!(sql(s, &select).grid.unwrap().is_err());
    assert!(matches!(send(s,batch(vec![insert()])), Event::Error(e) if e.contains("permanente")));
    sql(s, &format!("DROP TEMPORARY TABLE {t}"));
    s.send_with_autocommit(
        Command::GridQuery(format!("INSERT INTO {t}(nome) VALUES('teste')")),
        false,
    )
    .unwrap();
    result(recv(s));
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    sql(
        s,
        "SAVEPOINT sv; ROLLBACK TO SAVEPOINT sv; RELEASE SAVEPOINT sv",
    );
    sql(s, &format!("DROP TABLE {t}"));
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));

    verify_unique_grid_with_typed_values(s);
}

fn verify_unique_grid_with_typed_values(s: &dyn DatabaseSession) {
    let table = name("typed_grid");
    sql(
        s,
        &format!(
            "CREATE TABLE {table} (
            city VARCHAR(50) CHARACTER SET latin1 NOT NULL, code BIGINT UNSIGNED NOT NULL,
            alt VARCHAR(10) UNIQUE, note TEXT, at_time TIME(6), flags BIT(8), dt DATE,
            amount DECIMAL(25,5), UNIQUE KEY city_code(city,code)
         ) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;
         INSERT INTO {table} VALUES ('Belém',18446744073709551615,NULL,'primeiro',
             '-28:19:01.000100',b'10000001','2024-02-29',12345678901234567890.12345)"
        ),
    );
    for projection in ["alt,note", "city,note", "code,note"] {
        assert!(
            sql(s, &format!("SELECT {projection} FROM {table}"))
                .grid
                .unwrap()
                .is_err()
        );
    }
    let select = format!("SELECT * FROM {table}");
    let mut read = sql(s, &select);
    let original = read.sets[0].rows.remove(0);
    assert_eq!(original[5].as_deref(), Some("0x81"));
    assert_eq!(original[7].as_deref(), Some("12345678901234567890.12345"));
    let target = read.grid.unwrap().unwrap();
    assert!(target.columns[0].key && target.columns[1].key && !target.columns[2].key);
    let update = |original| {
        Command::SaveGrid(GridBatch {
            target: target.clone(),
            changes: vec![GridChange::Update {
                original,
                values: vec![(3, Some("novo 🐻".into()))],
            }],
        })
    };
    let Event::GridSaved(saved) = send(s, update(original)) else {
        panic!("failed to update composite UNIQUE key");
    };
    let row = sql(s, &select).sets.remove(0).rows.remove(0);
    assert_eq!(row[3].as_deref(), Some("novo 🐻"));
    assert_eq!(saved.rows[0].as_ref(), Some(&row));
    sql(s, &format!("ALTER TABLE {table} DROP INDEX city_code"));
    assert!(matches!(send(s, update(row)), Event::Error(_)));
    sql(s, &format!("DROP TABLE {table}"));
}

//! Opt-in, disposable SQL Server on loopback. Tests use only uniquely named tables
//! in the dedicated 'dbear' database.
use database::{
    Command, DatabaseProvider, DatabaseSession, Engine, Event, GridBatch, GridChange, PageDelivery,
    Profile, QueryResult, SessionContext, SessionPurpose, TlsMode,
};
use dbear_mssql::Provider;
use std::time::{Duration, Instant};

fn profile() -> Profile {
    let tls = TlsMode::Require;
    Profile {
        engine: Engine::SqlServer,
        host: "127.0.0.1".into(),
        port: std::env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
        user: "sa".into(),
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
        std::env::var("DBEAR_MSSQL_PASSWORD").unwrap(),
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
    assert_eq!(context.schema, "dbo");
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
#[ignore = "SQL Server local descartável"]
fn tls_and_workspace() {
    let mut p = profile();
    p.tls = TlsMode::VerifyFull;
    assert!(matches!(recv(&*open(p)), Event::Disconnected(_)));
    if let Ok(cert) = std::env::var("DBEAR_MSSQL_CERT") {
        let mut pinned = profile();
        pinned.tls = TlsMode::VerifyFull;
        pinned.ca_file = cert;
        let event = recv(&*open(pinned));
        assert!(matches!(event, Event::Connected(_)), "{event:?}");
    }
    let (s, ctx) = login();
    let s = &*s;
    assert!(
        matches!(send(s,Command::ListDatabases),Event::Databases(d) if d.contains(&"dbear".into()))
    );
    let mut p = profile();
    let mut wrong = ctx.workspace().clone();
    wrong.sql_server_instance = Some("outro".into());
    p.expected_workspace = Some(Box::new(wrong));
    assert!(matches!(recv(&*open(p)), Event::Disconnected(_)));
    sql(s, "USE master");
    s.send_scoped(&ctx, Command::LoadCatalog, None).unwrap();
    assert!(matches!(recv(s), Event::Error(_)));
    sql(s, "USE dbear");
    assert!(matches!(send(s, Command::Ping), Event::Pong));
}
#[test]
#[ignore = "SQL Server local descartável"]
fn native_types_go_messages_and_binds() {
    let (s, _) = login();
    let s = &*s;
    let r = sql(
        s,
        "CREATE TABLE #x (n int);\nGO\nINSERT INTO #x VALUES(1);\nGO 3\nPRINT N'Olá'; DECLARE @n int=2; SELECT SUM(n)+@n FROM #x; SELECT CAST(-2345678.9123 AS money),CAST(-1.23 AS smallmoney),CAST(123456.789 AS decimal(38,3)),0x00FF,CAST(1 AS bit),CAST('2024-02-29' AS date),CAST('2024-02-29T16:30:00-03:00' AS datetimeoffset),CAST('12:34:56.1234567' AS time),CAST('<r/>' AS xml)",
    );
    assert_eq!(r.affected, 3);
    assert!(r.notices.contains("Olá"), "{r:?}");
    assert_eq!(r.sets.len(), 2);
    assert_eq!(r.sets[0].rows[0][0].as_deref(), Some("5"));
    let row = &r.sets[1].rows[0];
    for (i, expected) in [
        "-2345678.9123",
        "-1.2300",
        "123456.789",
        "0x00FF",
        "1",
        "2024-02-29",
        "2024-02-29 16:30:00 -03:00",
        "12:34:56.1234567",
        "<r/>",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(row[i].as_deref(), Some(*expected), "{row:?}");
    }
    assert_eq!(
        sql(s, "SELECT CAST(N'João' AS varchar(10))").sets[0].rows[0][0].as_deref(),
        Some("João")
    );
    let val = Some("Olá ' -- 🐻".to_owned());
    let r = result(send(
        s,
        bound("SELECT @P1, @P2", vec![val.clone(), None], true),
    ));
    assert_eq!(r.sets[0].rows[0], vec![val, None]);
    assert!(matches!(
        send(s, bound("SELECT 1 DELETE FROM #x", vec![], true)),
        Event::Error(_)
    ));
    assert!(matches!(
        send(s, Command::Execute("SELECT 1; THROW 50123,'oops',1".into())),
        Event::Error(_)
    ));
    assert!(matches!(send(s, Command::Ping), Event::Pong));
}
#[test]
#[ignore = "SQL Server local descartável"]
fn pages_cancel_and_reuse() {
    let (s, _) = login();
    let s = &*s;
    let mut r = sql(
        s,
        "SELECT TOP(323) ROW_NUMBER() OVER(ORDER BY object_id) AS n FROM sys.all_objects ORDER BY n",
    );
    let mut n = r.sets[0].rows.len();
    assert_eq!(n, database::QUERY_BATCH_SIZE);
    while let Some(h) = r.cursor {
        r = result(send(s, Command::FetchRows(h)));
        n += r.sets[0].rows.len();
    }
    assert_eq!(n, 323);
    let start = Instant::now();
    s.send(Command::GridQuery("WAITFOR DELAY '00:00:15'".into()))
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    s.cancel();
    let event = recv(s);
    assert!(matches!(event, Event::Error(_)), "{event:?}");
    assert!(start.elapsed() < Duration::from_secs(7));
    assert!(matches!(send(s, Command::Ping), Event::Pong));
}
#[test]
#[ignore = "SQL Server local descartável"]
fn grid_edit_rollback_and_conflict() {
    let (s, _) = login();
    let s = &*s;
    let t = name("grid");
    sql(
        s,
        &format!(
            "CREATE TABLE dbo.{t}(id int IDENTITY PRIMARY KEY, txt nvarchar(200) DEFAULT N'D', val varbinary(30), ver rowversion, n AS LEN(txt))"
        ),
    );
    let query = format!("SELECT id AS [chave],txt,val,ver,n FROM dbo.{t}");
    let r = sql(s, &query);
    assert!(r.sets[0].column_keys[0].primary);
    let target = r.grid.unwrap().unwrap();
    assert!(
        target.columns[0].generated && target.columns[3].generated && target.columns[4].generated
    );
    let save = |change| {
        Command::SaveGrid(GridBatch {
            target: target.clone(),
            changes: vec![change],
        })
    };
    let e = send(
        s,
        save(GridChange::Insert {
            values: vec![(2, Some("0xA102".into()))],
        }),
    );
    let Event::GridSaved(mut saved) = e else {
        panic!("{e:?}")
    };
    assert!(!saved.in_transaction);
    let original = saved.rows.pop().unwrap().unwrap();
    assert_eq!(original[1].as_deref(), Some("D"));
    assert_eq!(original[2].as_deref(), Some("0xA102"));
    let update = || GridChange::Update {
        original: original.clone(),
        values: vec![(1, Some("João ' 生".into()))],
    };
    s.send_with_autocommit(save(update()), false).unwrap();
    let e = recv(s);
    assert!(
        matches!(&e,Event::GridSaved(s) if s.in_transaction),
        "{e:?}"
    );
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    assert!(matches!(send(s, save(update())), Event::Error(_)));
    sql(s, "ROLLBACK TRANSACTION");
    let r = result(send(
        s,
        bound(
            &format!("{query} WHERE id=@P1"),
            vec![Some("1".into())],
            false,
        ),
    ));
    assert_eq!(r.grid.unwrap().unwrap(), target);
    assert_eq!(r.sets[0].rows[0], original);
    let (other, _) = login();
    sql(&*other, &format!("UPDATE dbo.{t} SET txt=N'outro'"));
    assert!(matches!(send(s, save(update())), Event::Error(_)));
    let last = sql(s, &query).sets.remove(0).rows.remove(0);
    assert!(matches!(
        send(s, save(GridChange::Delete { original: last })),
        Event::GridSaved(_)
    ));
    sql(s, &format!("DROP TABLE dbo.{t}"));
}

#[test]
#[ignore = "SQL Server Linux local descartável"]
fn backup_and_restore_to_a_new_database() {
    let (s, _) = login();
    let s = &*s;
    let newdb = name("restored");
    let file = format!("/var/opt/mssql/data/{}'s.bak", name("qa"));
    use dbear_mssql::backup;
    sql(s, &backup::backup("dbear", &file, true).unwrap());
    let check = sql(s, &backup::verify(&file, 1).unwrap());
    assert!(check.sets.len() >= 2);
    let restore = backup::restore("dbear", &file, &newdb, 1).unwrap();
    sql(s, &restore);
    assert!(matches!(
        send(s, Command::GridQuery(restore)),
        Event::Error(_)
    ));
    assert_eq!(
        sql(
            s,
            &format!("SELECT COUNT(*) FROM sys.databases WHERE name=N'{newdb}' AND state=0")
        )
        .sets[0]
            .rows[0][0]
            .as_deref(),
        Some("1")
    );
    sql(s, &format!("DROP DATABASE [{newdb}]"));
}

#[test]
#[ignore = "SQL Server local descartável"]
fn lock_toggle_manual_ddl_and_savepoint() {
    let (s, _) = login();
    let s = &*s;
    s.set_read_only(true);
    let allowed = ";WITH cte AS (SELECT 1 AS value) SELECT CASE WHEN value=1 THEN 2 END FROM cte ORDER BY 1 OFFSET 0 ROWS FETCH NEXT 1 ROWS ONLY";
    assert_eq!(sql(s, allowed).sets[0].rows[0][0].as_deref(), Some("2"));
    for q in [
        "SELECT 1 INTO #invalid",
        "SELECT 1; DELETE FROM dummy",
        "SELECT NEXT /*comment*/ VALUE FOR seq",
        "EXEC sys.sp_help",
        "SELECT 1\nGO\nCREATE TABLE #invalid(id int)",
    ] {
        let event = send(s, Command::GridScript(q.into()));
        assert!(
            matches!(&event,Event::Error(e) if e.contains("somente leitura")),
            "{q}: {event:?}"
        );
    }
    s.set_read_only(false);
    s.send_with_autocommit(
        Command::ApplyDdl("CREATE TABLE #manual(id int PRIMARY KEY)".into()),
        false,
    )
    .unwrap();
    result(recv(s));
    sql(
        s,
        "INSERT INTO #manual VALUES(1); SAVE TRANSACTION DBR_1; INSERT INTO #manual VALUES(2); ROLLBACK TRANSACTION DBR_1",
    );
    assert_eq!(
        sql(s, "SELECT * FROM #manual").sets[0].rows,
        vec![vec![Some("1".into())]]
    );
    sql(s, "ROLLBACK");
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
    assert_eq!(
        sql(s, "SELECT OBJECT_ID('tempdb..#manual')").sets[0].rows[0][0],
        None
    );
    s.send_with_autocommit(Command::GridScript("SET NOCOUNT ON; BEGIN TRY CREATE TABLE #batch(id int) END TRY BEGIN CATCH THROW; END CATCH".into()),false).unwrap();
    result(recv(s));
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    sql(s, "ROLLBACK");
}
#[test]
#[ignore = "SQL Server local descartável"]
fn cancel_locked_grid_and_release_transaction() {
    let (s, _) = login();
    let s = &*s;
    let (other, _) = login();
    let t = name("locked");
    sql(
        s,
        &format!("CREATE TABLE dbo.{t} (id int PRIMARY KEY); INSERT INTO dbo.{t} VALUES(1)"),
    );
    let mut r = sql(s, &format!("SELECT id FROM dbo.{t}"));
    let batch = GridBatch {
        target: r.grid.unwrap().unwrap(),
        changes: vec![GridChange::Delete {
            original: r.sets[0].rows.pop().unwrap(),
        }],
    };
    sql(
        &*other,
        &format!("BEGIN TRANSACTION; UPDATE dbo.{t} SET id=2 WHERE id=1"),
    );
    s.send(Command::SaveGrid(batch)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    s.cancel();
    let e = recv(s);
    sql(&*other, "ROLLBACK");
    assert!(matches!(e, Event::Error(_)), "{e:?}");
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
    assert_eq!(
        sql(s, &format!("SELECT id FROM dbo.{t}")).sets[0].rows[0][0].as_deref(),
        Some("1")
    );
    sql(s, &format!("DROP TABLE dbo.{t}"));
}

#[test]
#[ignore = "SQL Server local descartável"]
fn review_pages_survive_tabs_and_catalog_reads() {
    let (s, _) = login();
    let s = &*s;
    let first = sql(s, "SELECT TOP(150) 41 AS n FROM sys.all_objects");
    let second = sql(s, "SELECT TOP(180) 62 AS n FROM sys.all_objects");
    assert!(matches!(
        send(s, Command::ListDatabases),
        Event::Databases(_)
    ));
    for (r, n, v) in [(first, 50, "41"), (second, 80, "62")] {
        let tail = result(send(s, Command::FetchRows(r.cursor.unwrap())));
        assert_eq!(tail.sets[0].rows.len(), n);
        assert!(tail.sets[0].rows.iter().all(|r| r[0].as_deref() == Some(v)));
    }
}

#[test]
#[ignore = "SQL Server local descartável"]
fn review_multiple_sets_and_large_procedure() {
    let (s, _) = login();
    let s = &*s;
    let r = sql(
        s,
        "SELECT TOP(275) N'🐻' AS nome FROM sys.all_objects; SELECT 2 AS id",
    );
    assert_eq!(r.sets.len(), 2);
    assert_eq!(r.sets[0].rows.len(), 275);
    assert_eq!(r.sets[0].rows[274][0].as_deref(), Some("🐻"));
    assert!(!r.truncated);
    let r = sql(
        s,
        "EXEC sys.sp_executesql N'SELECT TOP(1200) 1 AS n FROM sys.all_objects'",
    );
    assert_eq!(r.sets[0].rows.len(), database::QUERY_BATCH_SIZE);
    assert!(!r.truncated && r.cursor.is_some());
}
#[test]
#[ignore = "SQL Server local descartável"]
fn review_manual_try_catch_preserves_user_transaction() {
    let (s, _) = login();
    let s = &*s;
    sql(s, "CREATE TABLE #test(i int)");
    s.send_with_autocommit(Command::GridQuery("BEGIN TRY INSERT INTO #test VALUES(1); END TRY BEGIN CATCH IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION; THROW; END CATCH".into()),false).unwrap();
    result(recv(s));
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    sql(s, "ROLLBACK TRANSACTION");
    assert!(sql(s, "SELECT * FROM #test").sets[0].rows.is_empty());
}

#[test]
#[ignore = "SQL Server local descartável"]
fn review_grid_schema_precision_change_aborts_save() {
    let (s, _) = login();
    let s = &*s;
    let t = name("precision");
    sql(
        s,
        &format!("CREATE TABLE dbo.{t} (id int PRIMARY KEY, price decimal(18,2))"),
    );
    let target = sql(s, &format!("SELECT * FROM dbo.{t}"))
        .grid
        .unwrap()
        .unwrap();
    sql(
        s,
        &format!("ALTER TABLE dbo.{t} ALTER COLUMN price decimal(18,0)"),
    );
    let e = send(
        s,
        Command::SaveGrid(GridBatch {
            target,
            changes: vec![GridChange::Insert {
                values: vec![(0, Some("1".into())), (1, Some("19.95".into()))],
            }],
        }),
    );
    sql(s, &format!("DROP TABLE dbo.{t}"));
    assert!(matches!(e, Event::Error(_)), "{e:?}");
}

#[test]
#[ignore = "SQL Server local descartável com porta UDP 1434 livre em loopback"]
fn sql_server_named_instance_browser_fixture_and_real_tds() {
    // Only the one local discovery reply is simulated. The login, TLS and
    // statement still go to the actual server on its random Docker port.
    let mut p = profile();
    let port = p.port;
    p.host = r"127.0.0.1\DBEAR_TEST".into();
    p.port = 1433;
    let browser = std::net::UdpSocket::bind(("127.0.0.1", 1434)).unwrap();
    browser
        .set_read_timeout(Some(Duration::from_secs(6)))
        .unwrap();
    let service = std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        let (n, source) = browser.recv_from(&mut buf).unwrap();
        assert!(source.ip().is_loopback());
        assert!(buf[..n].eq_ignore_ascii_case(b"\x04DBEAR_TEST\0"));
        let payload = format!(
            "ServerName;localhost;InstanceName;DBEAR_TEST;IsClustered;No;Version;16.0.0;tcp;{port};;"
        );
        let mut packet = vec![5];
        packet.extend_from_slice(&(payload.len() as u16).to_le_bytes());
        packet.extend_from_slice(payload.as_bytes());
        browser.send_to(&packet, source).unwrap();
    });
    let conn = open(p);
    let event = recv(&*conn);
    service.join().unwrap();
    assert!(matches!(event, Event::Connected(_)), "{event:?}");
    assert_eq!(
        sql(&*conn, "SELECT DB_NAME()").sets[0].rows[0][0].as_deref(),
        Some("dbear")
    );
}

#[test]
#[ignore = "SQL Server local descartável"]
fn review_grid_conversion_must_not_lose_text_or_numeric_precision() {
    let (s, _) = login();
    let s = &*s;
    let t = name("lossless");
    sql(
        s,
        &format!(
            "CREATE TABLE dbo.{t} (id int PRIMARY KEY, title varchar(16) COLLATE Latin1_General_100_CI_AS, price decimal(9,2), b bit, guid uniqueidentifier)"
        ),
    );
    let target = sql(s, &format!("SELECT * FROM dbo.{t}"))
        .grid
        .unwrap()
        .unwrap();
    let insert = |id: usize, idx, val: &str| {
        Command::SaveGrid(GridBatch {
            target: target.clone(),
            changes: vec![GridChange::Insert {
                values: vec![(0, Some(id.to_string())), (idx, Some(val.into()))],
            }],
        })
    };
    for (i, v) in [
        "東京",
        "12.345",
        "2",
        "c23934b8-9855-41c8-9ad4-c8b9dd52cef2EXTRA",
    ]
    .into_iter()
    .enumerate()
    {
        let event = send(s, insert(i + 1, i + 1, v));
        assert!(
            matches!(&event,Event::Error(e) if e.contains("codificação")||e.contains("Coluna")),
            "{v}: {event:?}"
        );
    }
    let e = send(s, insert(5, 1, "Ação"));
    assert!(matches!(e, Event::GridSaved(_)), "{e:?}");
    let r = sql(s, &format!("SELECT title FROM dbo.{t}"));
    assert_eq!(r.sets[0].rows, vec![vec![Some("Ação".into())]]);
    sql(s, &format!("DROP TABLE dbo.{t}"));
}

#[test]
#[ignore = "SQL Server local descartável"]
fn sql_server_cancel_catalog_blocked_by_ddl() {
    let (s, _) = login();
    let (other, _) = login();
    let t = name("ddl_lock");
    sql(
        &*other,
        &format!("CREATE TABLE dbo.{t} (id int PRIMARY KEY)"),
    );
    sql(
        &*other,
        &format!("BEGIN TRANSACTION; ALTER TABLE dbo.{t} ADD pending int NULL"),
    );
    s.send(Command::LoadCatalog).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    s.cancel();
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut answer = None;
    while Instant::now() < deadline {
        answer = s.try_recv();
        if answer.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    sql(
        &*other,
        &format!("ROLLBACK TRANSACTION; DROP TABLE dbo.{t}"),
    );
    assert!(
        matches!(&answer,Some(Event::Error(e)) if e.contains("cancelad")),
        "{answer:?}"
    );
    assert!(matches!(send(&*s, Command::Ping), Event::Pong));
}

#[test]
#[ignore = "SQL Server local descartável"]
fn sql_server_deep_types_binds_errors_and_transaction_health() {
    let (s, _) = login();
    let s = &*s;
    let val = "Juiz de Fora 🐻".repeat(1500);
    let r = result(send(s, bound("SELECT @P1", vec![Some(val.clone())], false)));
    assert_eq!(
        r.sets[0].rows[0][0].as_deref().map(str::len),
        Some(val.len())
    );
    let r = sql(
        s,
        "SELECT CAST(12345678901234567890123456789012345678 AS decimal(38,0)),CONVERT(datetime2(7),'2025-01-01T16:20:01.0000001'), CAST(-922337203685477.5808 AS money),CONVERT(datetimeoffset(7),'2025-01-01T23:56:01.1234567-03:00')",
    );
    for (i, v) in [
        "12345678901234567890123456789012345678",
        "2025-01-01 16:20:01.0000001",
        "-922337203685477.5808",
        "2025-01-01 23:56:01.1234567 -03:00",
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(r.sets[0].rows[0][i].as_deref(), Some(*v));
    }
    let event=send(s,Command::GridScript("SELECT 1\nGO\nPRINT N'Mensagem anterior'; THROW 50100, N'Falha no segundo lote', 1;\nGO\nSELECT 2".into()));
    assert!(
        matches!(&event,Event::Error(e) if e.contains("Lote 2")&&e.contains("Falha no segundo lote")),
        "{event:?}"
    );
    let r = sql(s, "SELECT 3");
    assert!(!r.notices.contains("Mensagem anterior"));
    assert!(matches!(
        send(s, Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
}

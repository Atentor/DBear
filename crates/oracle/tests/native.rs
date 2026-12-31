//! Opt-in only. Point ORACLE_HOST, ORACLE_PORT, ORACLE_SERVICE, ORACLE_USER
//! and ORACLE_PASSWORD at a disposable local Oracle test PDB with CREATE TABLE
//! and CREATE TRIGGER. The optional restricted account test uses DBEAR_PUMP.
use database::{
    CatalogScope, Command, Engine, Event, GridBatch, GridChange, GridTarget, ObjectKind, Profile,
    QueryResult, TlsMode,
};
use dbear_oracle::Session;
use std::{env, sync::mpsc, time::Duration};

struct Db {
    session: Session,
    wake: mpsc::Receiver<()>,
}

#[test]
#[ignore = "Requires disposable Oracle"]
fn read_only_editor_guards_sql_and_releases_its_transaction() {
    let db = Db::connect();
    let guarded = |sql: &str| {
        let (mut delivery, _) = database::PageDelivery::new(Box::new(|| {}), true);
        delivery.read_only = true;
        db.run(Command::Interactive {
            sql: sql.into(),
            script: true,
            delivery,
        })
    };
    db.sql("CREATE TABLE DBEAR_RO_EDITOR (ID NUMBER) SEGMENT CREATION IMMEDIATE");
    // Oracle can reject a read-only snapshot taken just after the fixture DDL
    // with ORA-01466, even in SQL*Plus. Wait until this fixture can be read;
    // allocate its segment up front so the first insert does not change it.
    let fixture_select = "SELECT id FROM DBEAR_RO_EDITOR";
    let start = std::time::Instant::now();
    loop {
        match guarded(fixture_select) {
            Event::Finished(result) if result.sets[0].rows.is_empty() => break,
            Event::Error(error)
                if error.contains("ORA-01466") && start.elapsed() < Duration::from_secs(15) =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            event => panic!("read-only fixture: {event:?}"),
        }
    }
    for sql in [
        "INSERT INTO DBEAR_RO_EDITOR VALUES (1)",
        "SELECT 1 FROM dual; DROP TABLE DBEAR_RO_EDITOR",
        "SELECT id FROM DBEAR_RO_EDITOR FOR /* lock */ UPDATE",
        "BEGIN NULL; END;",
    ] {
        assert!(
            matches!(guarded(sql), Event::Error(e) if e.contains("somente leitura")),
            "{sql}"
        );
    }
    let page = guarded(
        "WITH numbers AS (SELECT level AS n FROM dual CONNECT BY level <= 250) SELECT n FROM numbers",
    );
    let Event::Finished(mut page) = page else {
        panic!("{page:?}")
    };
    assert!(matches!(
        db.run(Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
    let Some(handle) = page.cursor.take() else {
        panic!("expected cursor")
    };
    assert!(
        matches!(db.run(Command::FetchRows(handle)), Event::Finished(next) if !next.sets[0].rows.is_empty())
    );
    db.sql("INSERT INTO DBEAR_RO_EDITOR VALUES (2)");
    assert!(matches!(guarded("SELECT 1 FROM dual"), Event::Error(e) if e.contains("ORA-01453")));
    assert!(matches!(
        db.run(Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    db.sql("ROLLBACK");
    let Event::Finished(lob_page) = guarded("SELECT TO_CLOB('consulta') FROM dual") else {
        panic!("expected a LOB result")
    };
    let lob = lob_page.pending_lobs.unwrap();
    assert!(
        matches!(db.run(Command::LoadLobs(lob.id)), Event::LobsLoaded { cells, .. }
        if cells[0].value == "consulta")
    );
    let after_lob = guarded(fixture_select);
    assert!(
        matches!(&after_lob, Event::Finished(r) if r.sets[0].rows.is_empty()),
        "{after_lob:?}"
    );
    db.sql("DROP TABLE DBEAR_RO_EDITOR PURGE");
}

#[test]
#[ignore = "Requires disposable Oracle"]
fn export_cursor_larger_than_grid_budget() {
    let db = Db::connect();
    let mut page = db.sql("SELECT level, rpad('x',3800,'x') FROM dual CONNECT BY level<=20000");
    let mut count = 0;
    loop {
        assert!(!page.truncated);
        for row in &page.sets[0].rows {
            count += 1;
            assert_eq!(row[0].as_ref().unwrap(), &count.to_string());
            assert_eq!(row[1].as_ref().unwrap().len(), 3800);
        }
        let Some(cursor) = page.cursor.take() else {
            break;
        };
        let event = db.run(Command::FetchExportBatch(cursor));
        let Event::Finished(next) = event else {
            panic!("{event:?}")
        };
        page = next;
    }
    assert_eq!(count, 20000);
}

impl Db {
    fn connect() -> Self {
        Self::login(env::var("ORACLE_USER").unwrap())
    }

    fn login(user: String) -> Self {
        let db = Self::start(user, env::var("ORACLE_PASSWORD").unwrap());
        match db.event() {
            Event::Connected(server) => assert!(!server.version.is_empty()),
            other => panic!("connect: {other:?}"),
        }
        db
    }

    fn start(user: String, password: String) -> Self {
        let host = env::var("ORACLE_HOST").unwrap();
        assert!(matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1"));
        let profile = Profile {
            engine: Engine::Oracle,
            host,
            port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
            database: env::var("ORACLE_SERVICE").unwrap(),
            user,
            tls: TlsMode::Disable,
            ..Default::default()
        };
        let (sender, wake) = mpsc::channel();
        let session = Session::connect(profile, password, move || {
            let _ = sender.send(());
        });
        Self { session, wake }
    }

    fn event(&self) -> Event {
        self.wake.recv_timeout(Duration::from_secs(45)).unwrap();
        self.session.try_recv().unwrap()
    }

    fn run(&self, command: Command) -> Event {
        self.session.send(command).unwrap();
        self.event()
    }

    fn sql(&self, sql: &str) -> QueryResult {
        match self.run(Command::GridQuery(sql.to_owned())) {
            Event::Finished(result) => result,
            event => panic!("SQL failed: {sql}\n{event:?}"),
        }
    }

    fn interactive(&self, sql: &str, defer_lobs: bool) -> QueryResult {
        let (delivery, rx) = database::PageDelivery::new(Box::new(|| {}), defer_lobs);
        let event = self.run(Command::Interactive {
            sql: sql.to_owned(),
            script: false,
            delivery,
        });
        let Event::Finished(result) = event else {
            panic!("interactive: {event:?}");
        };
        let first = rx.try_recv().unwrap();
        assert!(first.elapsed > Duration::ZERO);
        assert_eq!(first.set.rows, result.sets[0].rows);
        assert!(result.read_query);
        result
    }

    fn edit(&self, target: &GridTarget, changes: Vec<GridChange>) -> Event {
        self.run(Command::SaveGrid(GridBatch {
            target: target.clone(),
            changes,
        }))
    }
}

#[test]
#[ignore = "requires a disposable local Oracle account, includes one invalid password attempt"]
fn native_login_rejection_and_reconnect() {
    let user = env::var("ORACLE_USER").unwrap();
    let password = env::var("ORACLE_PASSWORD").unwrap();
    let db = Db::connect();
    let result = db.sql("SELECT banner FROM v$version WHERE banner LIKE 'Oracle%'");
    let code = db.session.password_verifier_type().unwrap();
    assert!(matches!(code, 0xb152 | 0x1b25 | 0x4815));
    println!(
        "Native login: {}, verifier=0x{code:x}",
        result.sets[0].rows[0][0].as_deref().unwrap()
    );
    drop(db);

    let wrong = if password.eq_ignore_ascii_case("invalid") {
        "other"
    } else {
        "invalid"
    };
    let denied = Db::start(user, wrong.into());
    match denied.event() {
        Event::Disconnected(error) => assert!(error.contains("ORA-01017"), "{error}"),
        event => panic!("Expected ORA-01017, got {event:?}"),
    }
    assert!(denied.session.send(Command::CheckTransaction).is_err());
    assert_eq!(denied.session.password_verifier_type(), None);

    let db = Db::connect();
    assert_eq!(db.session.password_verifier_type(), Some(code));
    let result = db.sql("SELECT 1 FROM dual");
    assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("1"));
    db.sql("SAVEPOINT dbear_login");
    db.sql("ROLLBACK TO dbear_login");
    db.sql("COMMIT");
    match db.run(Command::LoadMetadata(CatalogScope::Roots)) {
        Event::Catalog(catalog) => assert!(!catalog.schemas.is_empty()),
        event => panic!("catalog: {event:?}"),
    }
}

struct Fixture<'a> {
    db: &'a Db,
    name: String,
}

impl<'a> Fixture<'a> {
    fn new(db: &'a Db, prefix: &str) -> Self {
        let name = format!("DBEAR_{prefix}_{}", std::process::id());
        db.sql(&format!(
            r#"CREATE TABLE {name} (
            id NUMBER GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            "note" VARCHAR2(120 CHAR) NOT NULL,
            price NUMBER(16,2) DEFAULT 3.14,
            parent_id NUMBER REFERENCES {name}(id),
            created_at DATE DEFAULT DATE '2024-01-01',
            calc NUMBER GENERATED ALWAYS AS (price * 2) VIRTUAL
        )"#
        ));
        Self { db, name }
    }
}

impl Drop for Fixture<'_> {
    fn drop(&mut self) {
        if self
            .db
            .session
            .send(Command::Execute(format!("DROP TABLE {} PURGE", self.name)))
            .is_ok()
        {
            let _ = self.db.wake.recv_timeout(Duration::from_secs(10));
        }
    }
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn statements_results_and_cursor() {
    let db = Db::connect();
    let result = db.sql("select 1 from dual; begin dbms_output.put_line(q'[olá; mundo]'); end;\n/\nselect 'abc;xyz' from dual;");
    assert_eq!(result.sets.len(), 2);
    assert_eq!(result.sets[1].rows[0][0].as_deref(), Some("abc;xyz"));
    assert!(result.notices.contains("olá; mundo"), "{result:?}");
    let result =
        db.sql("SELECT to_clob('ação 😀'), to_blob(hextoraw('00ABCD')), to_clob(null) FROM dual");
    assert_eq!(
        result.sets[0].rows[0],
        vec![Some("ação 😀".into()), Some("00ABCD".into()), None]
    );
    let result = db.sql("select date '2026-12-29', timestamp '2024-01-01 12:13:14.001',
        cast(null as number), 12345678901234567890.25, hextoraw('00aaff'), to_clob('texto') from dual");
    assert_eq!(
        result.sets[0].rows[0],
        vec![
            Some("2026-12-29T00:00:00".into()),
            Some("2024-01-01T12:13:14.001000000".into()),
            None,
            Some("12345678901234567890.25".into()),
            Some("00AAFF".into()),
            Some("texto".into()),
        ]
    );
    let result = db.sql("select level n from dual connect by level <= 205");
    assert_eq!(result.sets[0].rows.len(), 100);
    let Event::Finished(next) = db.run(Command::FetchRows(result.cursor.unwrap())) else {
        panic!("fetch")
    };
    assert_eq!(next.sets[0].rows.len(), 100);
    assert_eq!(next.sets[0].rows[0][0].as_deref(), Some("101"));
    match db.run(Command::FetchRows(next.cursor.unwrap())) {
        Event::Finished(last) => {
            assert_eq!(last.sets[0].rows.len(), 5);
            assert_eq!(last.sets[0].rows[4][0].as_deref(), Some("205"));
            assert!(last.cursor.is_none());
        }
        other => panic!("fetch: {other:?}"),
    }
    let page = db.sql("select level n from dual connect by level <= 1101");
    let Event::Finished(bulk) = db.run(Command::FetchBulkBatch(page.cursor.unwrap())) else {
        panic!("bulk fetch")
    };
    assert_eq!(bulk.sets[0].rows.len(), 1000);
    assert_eq!(bulk.sets[0].rows[0][0].as_deref(), Some("101"));
    let result = db.sql("select level n from dual connect by level <= 1100");
    let cursor = result.cursor.unwrap();
    db.sql("SELECT USER FROM DUAL");
    assert!(cursor.lease.is_closed());
    assert!(matches!(
        db.run(Command::FetchRows(cursor)),
        Event::Error(_)
    ));
    assert!(
        matches!(db.run(Command::GridQuery("select dbear_missing_column from dual".into())), Event::Error(ref msg) if msg.contains("ORA-00904"))
    );
    db.sql("SELECT 1 FROM DUAL");
}

mod common;

#[test]
#[ignore = "requires disposable Oracle Free"]
fn buffered_output_preserves_long_empty_and_unicode_lines() {
    let db = Db::connect();
    let text = db.sql(
        "BEGIN DBMS_OUTPUT.PUT_LINE('olá'); DBMS_OUTPUT.NEW_LINE;
             DBMS_OUTPUT.PUT_LINE(RPAD('x', 32767, 'x')); END;
         /
         BEGIN DBMS_OUTPUT.PUT_LINE('🐻界'); END;",
    );
    assert_eq!(
        text.notices,
        format!("olá\n\n{}\n🐻界\n", "x".repeat(32767))
    );
    let large = db.sql("BEGIN FOR i IN 1..1010 LOOP DBMS_OUTPUT.PUT_LINE(i); END LOOP; END;");
    assert_eq!(large.notices.lines().nth(999), Some("1000"));
    assert_eq!(large.notices.lines().count(), 1001);
    assert!(large.notices.contains("limitada a 1.000 linhas"));
    assert!(db.sql("BEGIN NULL; END;").notices.is_empty());

    // A single supplementary character can cross the UTF-8 byte budget even
    // when the CLOB is well below the server's UTF-16 transfer limit.
    let unlimited = db.sql(
        "DECLARE s VARCHAR2(32767) := '🐻';
         BEGIN DBMS_OUTPUT.ENABLE(NULL);
             FOR i IN 1..12 LOOP s := s || s; END LOOP;
             FOR i IN 1..70 LOOP DBMS_OUTPUT.PUT_LINE(s); END LOOP;
         END;",
    );
    let payload = unlimited
        .notices
        .strip_suffix("Saída DBMS_OUTPUT limitada a 1.000 linhas ou 1 MiB.\n")
        .unwrap();
    assert_eq!(payload.len(), 1024 * 1024);
    assert_eq!(payload.lines().count(), 64);
    assert_eq!(payload.lines().next().unwrap(), "🐻".repeat(4096));
    assert_eq!(payload.lines().next_back().unwrap(), "🐻".repeat(4080));
    assert_eq!(
        db.sql("BEGIN DBMS_OUTPUT.PUT_LINE('ok'); END;").notices,
        "ok\n"
    );
}

#[test]
#[ignore = "requires disposable Oracle Free with access to V$SESSTAT and V$STATNAME"]
fn editor_round_trips() {
    let db = Db::connect();
    let observer = Db::connect();
    let sid: u32 = db.sql("SELECT SYS_CONTEXT('USERENV','SID') FROM dual").sets[0].rows[0][0]
        .as_deref()
        .unwrap()
        .parse()
        .unwrap();
    let stats = format!(
        "SELECT s.value FROM sys.v_$sesstat s JOIN sys.v_$statname n ON s.statistic# = n.statistic#
         WHERE s.sid = {sid} AND n.name = 'SQL*Net roundtrips to/from client'"
    );
    let count = || -> u64 {
        observer.sql(&stats).sets[0].rows[0][0]
            .as_deref()
            .unwrap()
            .parse()
            .unwrap()
    };
    let fixture = Fixture::new(&db, "TRIPS");
    let table = &fixture.name;
    db.sql(&format!(
        r#"INSERT INTO {table} ("note") SELECT 'item ' || LEVEL FROM dual CONNECT BY LEVEL <= 205; COMMIT;"#
    ));
    let grid = format!(r#"SELECT id, "note", parent_id FROM {table} ORDER BY id"#);
    for (name, sql, budget) in [
        (
            "select-100",
            "SELECT level FROM dual CONNECT BY level <= 205",
            1,
        ),
        ("grid-100", grid.as_str(), 2),
        (
            "plsql-200",
            "BEGIN FOR i IN 1..200 LOOP DBMS_OUTPUT.PUT_LINE(i); END LOOP; END;",
            10,
        ),
    ] {
        // Count only the editor request. The observer never touches the
        // editor's cursor, including during the following-page check.
        let mut trips = Vec::new();
        for i in 0..4 {
            let before = count();
            db.session
                .send_with_autocommit(Command::GridQuery(sql.into()), true)
                .unwrap();
            let event = db.event();
            let Event::Finished(result) = event else {
                panic!("{name}: {event:?}")
            };
            let calls = count() - before;
            if i != 0 {
                trips.push(calls);
            }
            if name == "plsql-200" {
                assert_eq!(result.notices.lines().count(), 200);
                assert_eq!(result.notices.lines().next_back(), Some("200"));
                continue;
            }
            assert_eq!(result.sets[0].rows.len(), database::QUERY_BATCH_SIZE);
            if name == "grid-100" {
                assert!(matches!(result.grid, Some(Ok(_))), "{:?}", result.grid);
                assert!(result.sets[0].column_keys[0].primary);
                assert_eq!(result.sets[0].column_keys[2].references.len(), 1);
            }
            let Event::Finished(next) = db.run(Command::FetchRows(result.cursor.unwrap())) else {
                panic!("missing next page for {name}")
            };
            assert_eq!(next.sets[0].rows[0][0].as_deref(), Some("101"));
        }
        trips.sort_unstable();
        println!("{name} median trips {}", trips[1]);
        assert!((1..=budget).contains(&trips[1]), "{name}: {trips:?}");
    }
    let before = count();
    let result = db.interactive(
        "SELECT TO_CLOB('item ' || level) FROM dual CONNECT BY level <= 205",
        true,
    );
    let calls = count() - before;
    println!("deferred-clob-100 trips {calls}");
    assert!(result.pending_lobs.is_some());
    assert_eq!(result.sets[0].rows.len(), database::QUERY_BATCH_SIZE);
    assert!((1..=4).contains(&calls), "deferred-clob-100: {calls}");
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn deferred_lobs_distinguish_null_and_empty_and_require_a_live_lease() {
    let db = Db::connect();
    let sql = "SELECT TO_CLOB('ação 🐻'), TO_NCLOB('界🐻'), TO_BLOB(HEXTORAW('00ABCD')),
                      EMPTY_CLOB(), EMPTY_BLOB(), TO_CLOB(NULL) FROM dual";
    let result = db.interactive(sql, true);
    assert!(result.cursor.is_none());
    let lease = result.pending_lobs.unwrap();
    let row = &result.sets[0].rows[0];
    for (cell, kind) in row.iter().zip(["CLOB", "NCLOB", "BLOB"]) {
        let marker = cell.as_deref().unwrap();
        assert!(
            marker.starts_with(&format!("[{kind} não carregado")),
            "{marker}"
        );
    }
    assert_eq!(row[3].as_deref(), Some(""));
    assert_eq!(row[4].as_deref(), Some(""));
    assert_eq!(row[5], None);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lob.value");
    for (column, expected) in ["ação 🐻".as_bytes(), "界🐻".as_bytes(), &[0, 0xab, 0xcd]]
        .into_iter()
        .enumerate()
    {
        let event = db.run(Command::SaveLob(database::LobExport {
            id: lease.id,
            row: 0,
            column,
            path: path.clone(),
        }));
        assert!(
            matches!(event,Event::LobSaved { bytes,.. } if bytes==expected.len() as u64),
            "{event:?}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), expected);
    }
    assert!(matches!(db.run(Command::LoadLobs(0)), Event::Error(_)));
    assert!(!lease.lease.is_closed());
    let Event::LobsLoaded { id, cells } = db.run(Command::LoadLobs(lease.id)) else {
        panic!("missing deferred LOB contents");
    };
    assert_eq!(id, lease.id);
    assert_eq!(cells.len(), 3);
    for (col, expected) in ["ação 🐻", "界🐻", "00ABCD"].iter().enumerate() {
        let cell = &cells[col];
        assert_eq!(
            (cell.row, cell.col, cell.value.as_str()),
            (0, col, *expected)
        );
    }
    assert!(lease.lease.is_closed());
    assert!(matches!(db.run(Command::LoadLobs(id)), Event::Error(_)));
    let full = db.interactive(sql, false);
    assert!(full.pending_lobs.is_none());
    assert_eq!(full.sets[0].rows[0][0].as_deref(), Some("ação 🐻"));

    let old = db.interactive(sql, true).pending_lobs.unwrap();
    let current = db.interactive(sql, true).pending_lobs.unwrap();
    assert!(old.lease.is_closed());
    assert!(matches!(db.run(Command::LoadLobs(old.id)), Event::Error(_)));
    assert!(!current.lease.is_closed());
    let id = current.id;
    drop(current);
    assert!(matches!(db.run(Command::LoadLobs(id)), Event::Error(_)));
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn deferred_lobs_share_one_lease_and_use_global_row_offsets() {
    let db = Db::connect();
    let sql = "SELECT level, TO_CLOB('linha ' || level) FROM dual CONNECT BY level <= 205";
    let first = db.interactive(sql, true);
    let lease = first.pending_lobs.unwrap();
    let cursor = first.cursor.unwrap();
    assert_ne!(lease.id, cursor.id);
    assert!(matches!(db.run(Command::Ping), Event::Pong));
    let Event::Finished(second) = db.run(Command::FetchRows(cursor)) else {
        panic!("second page");
    };
    assert!(second.pending_lobs.is_none());
    assert!(
        second.sets[0].rows[0][1]
            .as_deref()
            .unwrap()
            .starts_with("[CLOB não carregado")
    );
    let event = db.run(Command::LoadLobs(lease.id));
    let Event::LobsLoaded { id, cells } = event else {
        panic!("load failed: {event:?}");
    };
    assert_eq!(id, lease.id);
    assert_eq!(cells.len(), 200);
    for (row, cell) in cells.iter().enumerate() {
        assert_eq!((cell.row, cell.col), (row, 1));
        assert_eq!(cell.value, format!("linha {}", row + 1));
    }
    // Once editing can start, later pages never establish a new lease.
    let Event::Finished(last) = db.run(Command::FetchRows(second.cursor.unwrap())) else {
        panic!("last page");
    };
    assert!(last.pending_lobs.is_none() && last.cursor.is_none());
    assert_eq!(last.sets[0].rows[4][1].as_deref(), Some("linha 205"));

    let first = db.interactive(
        "SELECT TO_CLOB(CASE WHEN level > 100 THEN TO_CHAR(level) END)
           FROM dual CONNECT BY level <= 101",
        true,
    );
    assert!(first.pending_lobs.is_none());
    let Event::Finished(next) = db.run(Command::FetchRows(first.cursor.unwrap())) else {
        panic!("first non-null LOB");
    };
    assert!(next.pending_lobs.is_none());
    assert_eq!(next.sets[0].rows[0][0].as_deref(), Some("101"));

    let first = db.interactive(sql, true);
    let Event::Finished(bulk) = db.run(Command::FetchBulkBatch(first.cursor.unwrap())) else {
        panic!("bulk read");
    };
    assert!(bulk.pending_lobs.is_none());
    assert_eq!(bulk.sets[0].rows[0][1].as_deref(), Some("linha 101"));
    assert_eq!(bulk.sets[0].rows[104][1].as_deref(), Some("linha 205"));
    let id = first.pending_lobs.as_ref().unwrap().id;
    assert!(
        matches!(db.run(Command::LoadLobs(id)), Event::LobsLoaded { cells, .. } if cells.len() == 100)
    );
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn deferred_lobs_enforce_the_combined_read_budget() {
    // The budget is lazily initialized once per process. Keep this override
    // isolated from all other editor and cursor tests.
    if env::var("DBEAR_QUERY_LIMIT_MIB").as_deref() != Ok("1") {
        let status = std::process::Command::new(env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "deferred_lobs_enforce_the_combined_read_budget",
            ])
            .env("DBEAR_QUERY_LIMIT_MIB", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let db = Db::connect();
    let table = Fixture::new(&db, "LOBBUDGET");
    let name = &table.name;
    db.sql(&format!("ALTER TABLE {name} ADD payload BLOB"));
    db.sql(&format!(r#"DECLARE data BLOB;
        BEGIN
            FOR i IN 1..2 LOOP
                INSERT INTO {name} ("note", payload) VALUES ('budget', EMPTY_BLOB()) RETURNING payload INTO data;
                SYS.DBMS_LOB.WRITE(data, 1, 300000, HEXTORAW('AB'));
            END LOOP;
        END;"#));
    let first = db.interactive(&format!("SELECT id, payload FROM {name}"), true);
    let pending = first.pending_lobs.unwrap();
    let event = db.run(Command::LoadLobs(pending.id));
    assert!(
        matches!(event, Event::Error(ref e) if e.contains("limite de memória")),
        "{event:?}"
    );
    assert!(pending.lease.is_closed());
    db.sql("ROLLBACK");
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn editor_autocommit() {
    let db = Db::connect();
    let other = Db::connect();
    common::verify_autocommit(&db.session, || db.event(), |sql| other.sql(sql));
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn catalog_and_generated_page() {
    let db = Db::connect();
    let table = Fixture::new(&db, "META");
    let t = &table.name;
    let catalog = match db.run(Command::LoadCatalog) {
        Event::Catalog(c) => c,
        other => panic!("catalog: {other:?}"),
    };
    assert_eq!(catalog.engine, Engine::Oracle);
    let schema = &catalog.schemas[0];
    assert_eq!(schema.name, catalog.default_schema);
    let object = schema
        .objects
        .iter()
        .find(|obj| obj.kind == ObjectKind::Table && &obj.name == t)
        .unwrap();
    assert!(object.oid > 0);
    common::verify_fragments(|command| db.run(command), &schema.name, object);
    assert_eq!(object.columns.len(), 6);
    assert_eq!(object.columns[0].details.identity, "a");
    assert!(object.columns[0].primary_key);
    assert_eq!(object.columns[1].data_type, "VARCHAR2(120 CHAR)");
    assert_eq!(
        object.columns[2].details.default_sql.as_deref(),
        Some("3.14")
    );
    assert_eq!(object.columns[5].details.generated, "v");
    for section in [
        "Índices",
        "Restrições",
        "Chaves estrangeiras",
        "Referências",
    ] {
        assert!(!object.sections[section].is_empty());
    }
    let sql = Engine::Oracle.page_sql(
        &format!("SELECT * FROM \"{}\".\"{t}\" ORDER BY \"ID\"", schema.name),
        201,
        0,
    );
    let page = match db.run(Command::TableData(sql)) {
        Event::Finished(p) => p,
        other => panic!("table: {other:?}"),
    };
    let target = page.grid.unwrap().unwrap();
    assert_eq!(target.oid, object.oid);
    assert!(target.columns[0].generated && target.columns[0].key && target.columns[5].generated);
    assert!(page.sets[0].column_keys[0].primary);
    assert_eq!(page.sets[0].column_keys[3].references[0].oid, object.oid);
}

fn insert(note: &str) -> GridChange {
    GridChange::Insert {
        values: vec![(1, Some(note.into()))],
    }
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn grid_commits_conflicts_and_savepoints() {
    let db = Db::connect();
    let other = Db::connect();
    let table = Fixture::new(&db, "EDIT");
    let t = &table.name;
    let sql = format!("SELECT * FROM {t} ORDER BY id");
    let target = db.sql(&sql).grid.unwrap().unwrap();
    let inserted = match db.edit(&target, vec![insert("olá ' mundo")]) {
        Event::GridSaved(saved) => {
            assert!(!saved.in_transaction);
            saved.rows.into_iter().next().unwrap().unwrap()
        }
        event => panic!("insert: {event:?}"),
    };
    assert_eq!(inserted[1].as_deref(), Some("olá ' mundo"));
    assert_eq!(inserted[5].as_deref(), Some("6.28"));
    assert_eq!(other.sql(&sql).sets[0].rows[0], inserted);
    let change = GridChange::Update {
        original: inserted,
        values: vec![
            (1, Some("novo".into())),
            (2, Some("13.8".into())),
            (4, Some("2025-11-12T15:16:17".into())),
        ],
    };
    let updated = match db.edit(&target, vec![change]) {
        Event::GridSaved(saved) => saved.rows.into_iter().next().unwrap().unwrap(),
        event => panic!("update: {event:?}"),
    };
    assert_eq!(updated[1].as_deref(), Some("novo"));
    assert_eq!(updated[5].as_deref(), Some("27.6"));
    assert_eq!(other.sql(&sql).sets[0].rows[0], updated);
    other.sql(&format!("UPDATE {t} SET price = 5; COMMIT;"));
    let conflict = GridChange::Delete { original: updated };
    let result = db.edit(&target, vec![insert("reverter"), conflict]);
    assert!(
        matches!(result, Event::Error(ref message) if message.contains("Conflito")),
        "{result:?}"
    );
    assert_eq!(db.sql(&sql).sets[0].rows.len(), 1);
    db.sql(&format!("UPDATE {t} SET price = 8"));
    let result = db.edit(&target, vec![insert("pendente")]);
    assert!(
        matches!(result, Event::GridSaved(ref saved) if saved.in_transaction),
        "{result:?}"
    );
    let bad = GridChange::Insert {
        values: vec![(1, None)],
    };
    assert!(matches!(
        db.edit(&target, vec![insert("falha"), bad]),
        Event::Error(_)
    ));
    assert_eq!(db.sql(&sql).sets[0].rows.len(), 2);
    assert_eq!(other.sql(&sql).sets[0].rows.len(), 1);
    db.sql("ROLLBACK");
    let mut rows = db.sql(&sql).sets.remove(0).rows;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0][2].as_deref(), Some("5"));
    let delete = GridChange::Delete {
        original: rows.remove(0),
    };
    assert!(matches!(
        db.edit(&target, vec![delete]),
        Event::GridSaved(_)
    ));
    assert!(other.sql(&sql).sets[0].rows.is_empty());
    let readonly = db.sql(&format!("SELECT id, UPPER(\"note\") AS label FROM {t}"));
    assert!(readonly.grid.unwrap().is_err());
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn edits_follow_physical_names_and_recheck_metadata() {
    let db = Db::connect();
    let table = Fixture::new(&db, "ALIAS");
    let t = &table.name;
    let sql = format!(r#"SELECT a."note" AS label, a.price AS total FROM {t} a"#);
    assert!(db.sql(&sql).grid.unwrap().is_err());
    db.sql(&format!(r#"ALTER TABLE {t} ADD UNIQUE ("note")"#));
    let target = db.sql(&sql).grid.unwrap().unwrap();
    assert_eq!(target.columns[0].name, "note");
    assert!(target.columns[0].key);
    let change = GridChange::Insert {
        values: vec![(0, Some("chave".into()))],
    };
    let result = db.edit(&target, vec![change]);
    assert!(matches!(result, Event::GridSaved(_)), "{result:?}");
    let original = db.sql(&sql).sets.remove(0).rows.remove(0);
    db.sql(&format!(
        r#"ALTER TABLE {t} MODIFY "note" VARCHAR2(140 CHAR)"#
    ));
    let result = db.edit(&target, vec![GridChange::Delete { original }]);
    assert!(
        matches!(result, Event::Error(ref e) if e.contains("mudaram")),
        "{result:?}"
    );
    assert_eq!(db.sql(&sql).sets[0].rows.len(), 1);
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn designer_protects_pending_changes_and_reports_invalid_plsql() {
    let db = Db::connect();
    let table = Fixture::new(&db, "DDL");
    let t = &table.name;
    let unsafe_script =
        format!("INSERT INTO {t} (\"note\") VALUES ('não executar');\nSET SERVEROUTPUT ON");
    assert!(matches!(
        db.run(Command::GridQuery(unsafe_script)),
        Event::Error(_)
    ));
    assert!(
        db.sql(&format!("SELECT id FROM {t}")).sets[0]
            .rows
            .is_empty()
    );
    db.sql(&format!("INSERT INTO {t} (\"note\") VALUES ('pendente')"));
    assert!(matches!(
        db.run(Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    let alter = format!("ALTER TABLE {t} ADD extra NUMBER");
    let result = db.run(Command::ApplyDdl(alter.clone()));
    assert!(
        matches!(result, Event::Error(ref e) if e.contains("COMMIT") && e.contains("ROLLBACK")),
        "{result:?}"
    );
    db.sql("ROLLBACK");
    assert!(matches!(
        db.run(Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
    assert!(
        db.sql(&format!("SELECT id FROM {t}")).sets[0]
            .rows
            .is_empty()
    );
    assert!(matches!(
        db.run(Command::ApplyDdl(alter)),
        Event::Finished(_)
    ));
    let invalid = format!(
        "CREATE TRIGGER {t}_TR BEFORE INSERT ON {t} FOR EACH ROW BEGIN nonexistent_proc_dbear; END;"
    );
    let result = db.run(Command::ApplyDdl(invalid));
    assert!(
        matches!(result, Event::Error(ref e) if e.contains("compila") || e.contains("ORA-24344")),
        "{result:?}"
    );
    let valid = format!(
        "CREATE OR REPLACE TRIGGER {t}_TR BEFORE INSERT ON {t} FOR EACH ROW BEGIN :new.extra := 12; END;"
    );
    let result = db.run(Command::ApplyDdl(valid));
    assert!(matches!(result, Event::Finished(_)), "{result:?}");
    db.sql(&format!(
        "INSERT INTO {t} (\"note\") VALUES ('teste'); COMMIT;"
    ));
    assert_eq!(
        db.sql(&format!("SELECT extra FROM {t}")).sets[0].rows[0][0].as_deref(),
        Some("12")
    );
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn very_large_lob_is_rejected_before_loading_it() {
    let db = Db::connect();
    let table = Fixture::new(&db, "LOB");
    let t = &table.name;
    db.sql(&format!("ALTER TABLE {t} ADD payload BLOB"));
    db.sql(&format!(r#"DECLARE
        data BLOB;
    BEGIN
        INSERT INTO {t} ("note", payload) VALUES ('large', EMPTY_BLOB()) RETURNING payload INTO data;
        SYS.DBMS_LOB.WRITE(data, 1, 5000000, HEXTORAW('AB'));
    END;"#));
    for command in [Command::TableData, Command::GridQuery] {
        let result = db.run(command(format!("SELECT * FROM {t}")));
        assert!(
            matches!(result, Event::Error(ref e) if e.contains("8 MiB")),
            "{result:?}"
        );
    }
    let first = db.interactive(&format!("SELECT * FROM {t}"), true);
    let pending = first.pending_lobs.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.bin");
    std::fs::write(&path, "prior").unwrap();
    let save = |id| {
        db.run(Command::SaveLob(database::LobExport {
            id,
            row: 0,
            column: first.sets[0].columns.len() - 1,
            path: path.clone(),
        }))
    };
    assert!(matches!(save(0), Event::Error(_)));
    assert_eq!(std::fs::read(&path).unwrap(), b"prior");
    let event = save(pending.id);
    assert!(
        matches!(
            event,
            Event::LobSaved {
                bytes: 5_000_000,
                ..
            }
        ),
        "{event:?}"
    );
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(bytes.len(), 5_000_000);
    assert!(bytes[..4_999_999].iter().all(|&b| b == 0));
    assert_eq!(bytes.last(), Some(&0xab));
    let result = db.run(Command::LoadLobs(pending.id));
    assert!(
        matches!(result, Event::Error(ref e) if e.contains("8 MiB")),
        "{result:?}"
    );
    assert!(pending.lease.is_closed());
    db.sql(&format!(
        "DECLARE data BLOB;
        BEGIN SELECT payload INTO data FROM {t} FOR UPDATE;
              SYS.DBMS_LOB.TRIM(data, 3000000);
        END;"
    ));
    let first = db.interactive(&format!("SELECT payload, payload, payload FROM {t}"), true);
    let pending = first.pending_lobs.unwrap();
    let event = db.run(Command::LoadLobs(pending.id));
    assert!(
        matches!(event, Event::Error(ref e) if e.contains("16 MiB")),
        "{event:?}"
    );
    assert!(pending.lease.is_closed());
    db.sql("ROLLBACK");
    db.sql("SELECT 1 FROM dual");
}

#[test]
#[ignore = "requires restricted DBEAR_PUMP schema in disposable Oracle Free"]
fn catalog_without_monitor_privileges() {
    let db = Db::login("DBEAR_PUMP".into());
    let monitor = db.run(Command::Execute("SELECT COUNT(*) FROM v$session".into()));
    assert!(matches!(monitor, Event::Error(_)), "{monitor:?}");
    let catalog = match db.run(Command::LoadCatalog) {
        Event::Catalog(c) => c,
        other => panic!("catalog: {other:?}"),
    };
    assert_eq!(catalog.default_schema, "DBEAR_PUMP");
    assert!(!catalog.sections.contains_key("Sessões"));
    assert_eq!(
        db.sql("SELECT 1 FROM dual").sets[0].rows[0][0].as_deref(),
        Some("1")
    );
}

#[test]
#[ignore = "requires restricted DBEAR_PUMP schema in disposable Oracle Free"]
fn restricted_cancellation_reports_failure_without_replaying_a_blocked_update() {
    let owner = Db::login("DBEAR_PUMP".into());
    let blocked = Db::login("DBEAR_PUMP".into());
    let witness = Db::connect();
    let table = format!("DBEAR_WAIT_{}", std::process::id());
    let sid = blocked
        .sql("SELECT SYS_CONTEXT('USERENV','SID') FROM dual")
        .sets[0]
        .rows[0][0]
        .clone()
        .unwrap()
        .parse::<i32>()
        .unwrap();
    owner.sql(&format!(
        "CREATE TABLE {table} (id NUMBER PRIMARY KEY, n NUMBER)"
    ));
    owner.sql(&format!("INSERT INTO {table} VALUES (1,0)"));
    owner.sql("COMMIT");
    owner.sql(&format!("UPDATE {table} SET n=1 WHERE id=1"));
    blocked
        .session
        .send(Command::GridQuery(format!(
            "UPDATE {table} SET n=n+1 WHERE id=1"
        )))
        .unwrap();
    let start = std::time::Instant::now();
    while witness
        .sql(&format!(
            "SELECT COUNT(*) FROM v$session WHERE sid={sid} AND blocking_session IS NOT NULL"
        ))
        .sets[0]
        .rows[0][0]
        .as_deref()
        != Some("1")
    {
        assert!(start.elapsed() < Duration::from_secs(6));
        std::thread::sleep(Duration::from_millis(50));
    }
    blocked.session.cancel();
    let start = std::time::Instant::now();
    loop {
        let status = database::DatabaseSession::operation_status(&blocked.session).unwrap();
        assert!(!status.can_cancel);
        if status.message.contains("não confirmou a interrupção") {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{}",
            status.message
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        blocked
            .session
            .send(Command::GridQuery("COMMIT".into()))
            .is_err()
    );
    owner.sql("ROLLBACK");
    let event = blocked.event();
    assert!(
        matches!(&event, Event::Finished(r) if r.notices.contains("não confirmou a interrupção")),
        "{event:?}"
    );
    let sql = format!("SELECT n FROM {table}");
    assert_eq!(blocked.sql(&sql).sets[0].rows[0][0].as_deref(), Some("1"));
    blocked.sql("ROLLBACK");
    assert_eq!(owner.sql(&sql).sets[0].rows[0][0].as_deref(), Some("0"));
    owner.sql(&format!("DROP TABLE {table} PURGE"));
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn oracle_editor_calls_have_a_timeout() {
    // Isolate the short timeout from the parallel integration suite.
    if env::var("DBEAR_ORACLE_CALL_TIMEOUT_SECS").as_deref() != Ok("1") {
        let status = std::process::Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "oracle_editor_calls_have_a_timeout"])
            .env("DBEAR_ORACLE_CALL_TIMEOUT_SECS", "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let db = Db::connect();
    let start = std::time::Instant::now();
    let event = db.run(Command::GridQuery(
        "BEGIN DBMS_SESSION.SLEEP(10); END;".into(),
    ));
    assert!(start.elapsed() < Duration::from_secs(8));
    // If the server cannot answer the driver's interrupt within a second
    // timeout, the driver closes the connection. Do not reuse that session.
    match event {
        Event::Error(message) if message.contains("Tempo limite") => {
            db.sql("SELECT 1 FROM dual");
        }
        Event::Disconnected(message) if message.contains("tempo limite") => {
            assert!(db.session.send(Command::LoadCatalog).is_err());
        }
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "requires disposable Oracle Free"]
fn memory_limits_apply_to_scripts_tables_and_cursor_lifetime() {
    let db = Db::connect();
    let sql = "SELECT LEVEL, RPAD('x',4000,'x') FROM dual CONNECT BY LEVEL <= 18000";
    let Event::Finished(page) = db.run(Command::TableData(sql.into())) else {
        panic!("table failed")
    };
    assert!(page.truncated && page.notices.contains("64 MiB"));
    let expected = page.sets[0].rows.len();
    assert!(expected > 15000 && expected < 17000);
    drop(page);
    let mut result = db.sql(sql);
    let mut loaded = result.sets[0].rows.len();
    while let Some(cursor) = result.cursor.take() {
        let Event::Finished(batch) = db.run(Command::FetchRows(cursor)) else {
            panic!("fetch failed")
        };
        loaded += batch.sets[0].rows.len();
        result = batch;
    }
    assert!(result.truncated && result.notices.contains("64 MiB"));
    assert_eq!(expected, loaded);
    let script = "SELECT LEVEL, RPAD('x',4000,'x') FROM dual CONNECT BY LEVEL <= 1000;\n".repeat(5);
    let result = db.sql(&script);
    assert!(result.truncated && result.notices.contains("16 MiB"));
    assert!(result.sets.iter().map(|set| set.rows.len()).sum::<usize>() < 5000);
}

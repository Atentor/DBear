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
    let result = db.run(Command::TableData(format!("SELECT * FROM {t}")));
    assert!(
        matches!(result, Event::Error(ref e) if e.contains("8 MiB")),
        "{result:?}"
    );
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

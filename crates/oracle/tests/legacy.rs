//! End-to-end tests for the optional OCI provider. scripts/test-oracle.ps1 -LegacyClient
//! supplies a fresh, isolated instance plus the path to a user-installed client.
use database::{
    Command, Engine, Event, GridBatch, GridChange, GridTarget, Profile, QueryResult, SessionAction,
    TlsMode,
};
use dbear_oracle::Session;
use std::{
    env,
    sync::mpsc,
    time::{Duration, Instant},
};

struct Db(Session, mpsc::Receiver<()>);

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn read_only_editor_keeps_paged_reads_and_releases_its_transaction() {
    let db = Db::login(profile(), false);
    let guarded = |sql: &str| {
        let (mut delivery, _) = database::PageDelivery::new(Box::new(|| {}), false);
        delivery.read_only = true;
        db.request(Command::Interactive {
            sql: sql.into(),
            script: false,
            delivery,
        })
    };
    db.sql("CREATE TABLE DBEAR_RO_EDITOR (ID NUMBER)");
    assert!(
        matches!(guarded("DELETE FROM DBEAR_RO_EDITOR"), Event::Error(e) if e.contains("somente leitura"))
    );
    let page = guarded("SELECT LEVEL FROM DUAL CONNECT BY LEVEL <= 250");
    let Event::Finished(mut page) = page else {
        panic!("{page:?}")
    };
    assert!(matches!(
        db.request(Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
    let handle = page.cursor.take().unwrap();
    assert!(
        matches!(db.request(Command::FetchRows(handle)), Event::Finished(next) if !next.sets[0].rows.is_empty())
    );
    db.sql("INSERT INTO DBEAR_RO_EDITOR VALUES (2)");
    assert!(matches!(guarded("SELECT 1 FROM dual"), Event::Error(e) if e.contains("ORA-01453")));
    db.sql("ROLLBACK");
    db.sql("DROP TABLE DBEAR_RO_EDITOR PURGE");
}

#[test]
#[ignore = "Requires disposable Oracle"]
fn export_cursor_larger_than_grid_budget() {
    let db = Db::login(profile(), false);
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
        let event = db.request(Command::FetchExportBatch(cursor));
        let Event::Finished(next) = event else {
            panic!("{event:?}")
        };
        page = next;
    }
    assert_eq!(count, 20000);
}
fn profile() -> Profile {
    assert_eq!(env::var("ORACLE_HOST").as_deref(), Ok("127.0.0.1"));
    Profile {
        engine: Engine::Oracle,
        oracle_legacy: true,
        oracle_client_dir: env::var("DBEAR_TEST_OCI").unwrap(),
        host: "127.0.0.1".into(),
        port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
        database: env::var("ORACLE_SERVICE").unwrap(),
        user: env::var("ORACLE_USER").unwrap(),
        tls: TlsMode::Disable,
        ..Profile::default()
    }
}
impl Db {
    fn start(p: Profile, monitor: bool, password: String) -> Self {
        let (tx, rx) = mpsc::channel();
        let wake = move || {
            let _ = tx.send(());
        };
        let s = if monitor {
            Session::connect_monitor(p, password, wake)
        } else {
            Session::connect(p, password, wake)
        };
        Self(s, rx)
    }
    fn login(p: Profile, monitor: bool) -> Self {
        let db = Self::start(p, monitor, env::var("ORACLE_PASSWORD").unwrap());
        let event = db.next();
        assert!(matches!(event, Event::Connected(_)), "{event:?}");
        db
    }
    fn next(&self) -> Event {
        self.1.recv_timeout(Duration::from_secs(90)).unwrap();
        self.0.try_recv().unwrap()
    }
    fn request(&self, cmd: Command) -> Event {
        self.0.send(cmd).unwrap();
        self.next()
    }
    fn sql(&self, sql: &str) -> QueryResult {
        match self.request(Command::GridQuery(sql.into())) {
            Event::Finished(q) => q,
            other => panic!("{sql}: {other:?}"),
        }
    }
    fn edit(&self, t: &GridTarget, changes: Vec<GridChange>) -> Event {
        self.request(Command::SaveGrid(GridBatch {
            target: t.clone(),
            changes,
        }))
    }
}

#[test]
fn missing_client_is_reported_before_opening_a_socket() {
    let empty = tempfile::tempdir().unwrap();
    let p = Profile {
        engine: Engine::Oracle,
        host: "127.0.0.1".into(),
        port: 1,
        user: "DBEAR".into(),
        database: "XE".into(),
        tls: TlsMode::Disable,
        oracle_legacy: true,
        oracle_client_dir: empty.path().display().to_string(),
        ..Profile::default()
    };
    let event = Db::start(p, false, "unused-password".into()).next();
    assert!(
        matches!(&event, Event::Disconnected(msg) if msg.contains("Instant Client") && !msg.contains("unused-password")),
        "{event:?}"
    );
}

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn service_sid_plsql_lobs_and_fetch() {
    for sid in [false, true] {
        let db = Db::login(
            Profile {
                oracle_sid: sid,
                ..profile()
            },
            false,
        );
        let q=db.sql("SELECT USER FROM dual; BEGIN DBMS_OUTPUT.PUT_LINE(q'[olá; DBear]'); END;\n/\nSELECT 12345678901234567890.25, TO_CLOB('ação'), TO_BLOB(HEXTORAW('00ABCD')), CAST(NULL AS NUMBER) FROM dual;");
        assert!(q.notices.contains("olá; DBear"), "{q:?}");
        assert_eq!(
            q.sets[1].rows[0],
            vec![
                Some("12345678901234567890.25".into()),
                Some("ação".into()),
                Some("00ABCD".into()),
                None
            ]
        );
        let q = db.sql("SELECT level n FROM dual CONNECT BY level <= 205");
        assert_eq!(q.sets[0].rows.len(), 100);
        let Event::Finished(next) = db.request(Command::FetchRows(q.cursor.unwrap())) else {
            panic!("fetch")
        };
        assert_eq!(next.sets[0].rows.len(), 100);
        assert_eq!(next.sets[0].rows[0][0].as_deref(), Some("101"));
        let Event::Finished(last) = db.request(Command::FetchRows(next.cursor.unwrap())) else {
            panic!("cursor")
        };
        assert_eq!(last.sets[0].rows.len(), 5);
        assert_eq!(last.sets[0].rows[4][0].as_deref(), Some("205"));
        assert!(last.cursor.is_none());
        let page = db.sql("SELECT level n FROM dual CONNECT BY level <= 1101");
        let Event::Finished(bulk) = db.request(Command::FetchBulkBatch(page.cursor.unwrap()))
        else {
            panic!("bulk fetch")
        };
        assert_eq!(bulk.sets[0].rows.len(), 1000);
        assert_eq!(bulk.sets[0].rows[0][0].as_deref(), Some("101"));
    }
}

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn read_only_account_needs_no_monitor_privileges() {
    let db = Db::login(
        Profile {
            user: "DBEAR_PUMP".into(),
            ..profile()
        },
        false,
    );
    let event = db.request(Command::LoadCatalog);
    let Event::Catalog(c) = event else {
        panic!("{event:?}")
    };
    assert_eq!(c.default_schema, "DBEAR_PUMP");
    assert_eq!(c.oracle_legacy, c.server_version_num < 120000);
    assert!(!c.sections.contains_key("Sessões"));
    assert!(db.sql("SELECT 1 FROM dual").sets[0].rows.len() == 1);
}

mod common;
#[path = "legacy/metrics.rs"]
mod metrics;

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn buffered_output_preserves_long_empty_and_unicode_lines() {
    let db = Db::login(profile(), false);
    let text = db.sql(
        "BEGIN DBMS_OUTPUT.PUT_LINE('olá'); DBMS_OUTPUT.NEW_LINE;
             DBMS_OUTPUT.PUT_LINE(RPAD('x', 32767, 'x')); END;
         /
         BEGIN DBMS_OUTPUT.PUT_LINE('fim 🐻'); END;",
    );
    assert_eq!(
        text.notices,
        format!("olá\n\n{}\nfim 🐻\n", "x".repeat(32767))
    );
    let large = db.sql("BEGIN FOR i IN 1..1010 LOOP DBMS_OUTPUT.PUT_LINE(i); END LOOP; END;");
    assert_eq!(large.notices.lines().nth(999), Some("1000"));
    assert_eq!(large.notices.lines().count(), 1001);
    assert!(large.notices.contains("limitada a 1.000 linhas"));
    let unlimited = db.sql(
        "BEGIN DBMS_OUTPUT.ENABLE(NULL);
         FOR i IN 1..300 LOOP DBMS_OUTPUT.PUT_LINE(RPAD('x', 30000, 'x')); END LOOP; END;",
    );
    assert!(unlimited.notices.contains("limitada a 1.000 linhas"));
    assert_eq!(unlimited.notices.lines().count(), 36);
    assert!(db.sql("BEGIN NULL; END;").notices.is_empty());
    assert_eq!(
        db.sql("BEGIN DBMS_OUTPUT.PUT_LINE('ok'); END;").notices,
        "ok\n"
    );
}

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn lob_prefetch_keeps_full_values_and_nulls() {
    let db = Db::login(profile(), false);
    let result = db.sql(
        "SELECT TO_CLOB(RPAD('x', 4000, 'x')) || RPAD('x', 4000, 'x') || RPAD('x', 4000, 'x') || 'ação 🐻',
                TO_NCLOB('ação 🐻'), TO_BLOB(HEXTORAW('00AAFF')), EMPTY_CLOB(), EMPTY_BLOB(),
                TO_CLOB(NULL) FROM dual",
    );
    let row = &result.sets[0].rows[0];
    assert_eq!(row[0], Some(format!("{}ação 🐻", "x".repeat(12000))));
    assert_eq!(row[1].as_deref(), Some("ação 🐻"));
    assert_eq!(row[2].as_deref(), Some("00AAFF"));
    assert_eq!(row[3].as_deref(), Some(""));
    assert_eq!(row[4].as_deref(), Some(""));
    assert_eq!(row[5], None);
}

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn grid_metadata_respects_projection_constraints_and_ddl() {
    let db = Db::login(profile(), false);
    let name = format!("DBEAR_KEYS_{}", std::process::id());
    db.sql(&format!(
        "CREATE TABLE {name} (a NUMBER, b NUMBER, c NUMBER UNIQUE NOT NULL, d NUMBER UNIQUE,
        x NUMBER, y NUMBER, PRIMARY KEY(a,b), FOREIGN KEY (x,y) REFERENCES {name}(a,b))"
    ));
    let query = format!("SELECT b, a AS a1, y, x FROM DBEAR.{name}");
    let result = db.sql(&query);
    let target = result.grid.unwrap().unwrap();
    let keys = &result.sets[0].column_keys;
    assert!(keys[0].primary && keys[1].primary);
    assert_eq!(keys[2].references[0].column, "B");
    assert_eq!(keys[3].references[0].column, "A");
    assert_eq!(keys[3].references[0].oid, target.oid);
    let partial = db.sql(&format!("SELECT b, d FROM {name}"));
    assert!(partial.grid.unwrap().is_err());
    let fallback = db.sql(&format!("SELECT b, c FROM {name}"));
    let columns = fallback.grid.unwrap().unwrap().columns;
    assert!(!columns[0].key && columns[1].key);
    assert!(fallback.sets[0].column_keys[0].primary);
    db.sql(&format!("ALTER TABLE {name} DROP PRIMARY KEY CASCADE"));
    assert!(db.sql(&query).grid.unwrap().is_err());
    db.sql(&format!("DROP TABLE {name} PURGE"));
}

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn editor_autocommit() {
    let db = Db::login(profile(), false);
    let other = Db::login(profile(), false);
    common::verify_autocommit(&db.0, || db.next(), |sql| other.sql(sql));
}

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI"]
fn catalog_grid_changes_conflicts_and_transactions() {
    let db = Db::login(profile(), false);
    let other = Db::login(profile(), false);
    let name = format!("DBEAR_OCI_{}", std::process::id());
    db.sql(&format!("CREATE TABLE {name} (id NUMBER PRIMARY KEY, label VARCHAR2(100 CHAR) NOT NULL, price NUMBER(24,2) DEFAULT 3.14, created_at DATE, parent_id NUMBER REFERENCES {name}(id))"));
    let event = db.request(Command::LoadCatalog);
    let Event::Catalog(cat) = event else {
        panic!("{event:?}")
    };
    assert_eq!(cat.oracle_legacy, cat.server_version_num < 120000);
    assert!(cat.server_version_num >= 100000);
    let obj = cat.schemas[0]
        .objects
        .iter()
        .find(|o| o.name == name)
        .unwrap();
    assert!(obj.columns[0].primary_key && obj.columns[0].details.identity.is_empty());
    common::verify_fragments(|command| db.request(command), &cat.schemas[0].name, obj);
    assert_eq!(obj.columns[2].details.default_sql.as_deref(), Some("3.14"));
    assert_eq!(obj.columns[1].data_type, "VARCHAR2(100 CHAR)");
    assert!(!obj.sections["Chaves estrangeiras"].is_empty());
    db.sql("ALTER SESSION SET NLS_NUMERIC_CHARACTERS=',.'");
    let sql = format!(
        "SELECT \"ID\", \"LABEL\", \"PRICE\", \"CREATED_AT\", \"PARENT_ID\"\nFROM \"{name}\"\nORDER BY \"ID\""
    );
    let base = db.sql(&sql);
    let target = base.grid.unwrap().unwrap();
    assert_eq!(target.oid, obj.oid);
    let insert = |n: i32| GridChange::Insert {
        values: vec![
            (0, Some(n.to_string())),
            (1, Some("Água d'ouro".into())),
            (2, Some("12345678901234567890.25".into())),
            (3, Some("2025-02-24T12:11:10".into())),
        ],
    };
    let event = db.edit(&target, vec![insert(1), insert(2), insert(3)]);
    let Event::GridSaved(saved) = event else {
        panic!("{event:?}")
    };
    assert!(!saved.in_transaction);
    let first = saved.rows[0].clone().unwrap();
    assert_eq!(first[2].as_deref(), Some("12345678901234567890.25"));
    assert_eq!(other.sql(&sql).sets[0].rows[0], first);
    for n in 0..3 {
        let page = Engine::Oracle.page_sql_for(&sql, 1, n, true);
        let event = db.request(Command::TableData(page));
        let Event::Finished(q) = event else {
            panic!("{event:?}")
        };
        assert_eq!(q.grid.unwrap().unwrap(), target);
        assert_eq!(q.sets[0].rows.len(), 1);
        assert_eq!(q.sets[0].rows[0].len(), 5);
        assert_eq!(q.sets[0].rows[0][0], Some((n + 1).to_string()));
    }
    let event = db.edit(
        &target,
        vec![GridChange::Update {
            original: first,
            values: vec![(1, Some("alterado".into())), (3, None)],
        }],
    );
    let Event::GridSaved(updated) = event else {
        panic!("{event:?}")
    };
    let original = updated.rows[0].clone().unwrap();
    assert_eq!(original[1].as_deref(), Some("alterado"));
    assert!(original[3].is_none());
    other.sql(&format!(
        "UPDATE {name} SET label='externo' WHERE id=1; COMMIT;"
    ));
    let conflict = db.edit(&target, vec![insert(4), GridChange::Delete { original }]);
    assert!(
        matches!(&conflict,Event::Error(msg) if msg.contains("Conflito")),
        "{conflict:?}"
    );
    assert_eq!(db.sql(&sql).sets[0].rows.len(), 3);
    db.sql(&format!("UPDATE {name} SET label='pendente' WHERE id=1"));
    let unsafe_ddl = db.request(Command::ApplyDdl(format!(
        "ALTER TABLE {name} ADD test NUMBER"
    )));
    assert!(
        matches!(&unsafe_ddl,Event::Error(msg) if msg.contains("ROLLBACK")),
        "{unsafe_ddl:?}"
    );
    let failed = db.edit(&target, vec![insert(4), insert(2)]);
    assert!(matches!(failed, Event::Error(_)));
    let changes = db.sql(&sql);
    assert_eq!(changes.sets[0].rows.len(), 3);
    assert_eq!(changes.sets[0].rows[0][1].as_deref(), Some("pendente"));
    let deleted = db.edit(
        &target,
        vec![GridChange::Delete {
            original: changes.sets[0].rows[0].clone(),
        }],
    );
    assert!(
        matches!(&deleted,Event::GridSaved(s) if s.in_transaction),
        "{deleted:?}"
    );
    db.sql("ROLLBACK");
    assert_eq!(db.sql(&sql).sets[0].rows.len(), 3);
    db.sql(&format!("DROP TABLE {name} PURGE"));
}

#[test]
#[ignore = "Disposable XE with DBEAR_TEST_OCI, V$SESSION/V$SQL, DBMS_LOCK and ALTER SYSTEM"]
fn legacy_monitor_and_interrupt_in_flight() {
    let db = Db::login(profile(), false);
    let monitor = Db::login(profile(), true);
    let sid: i32 = db
        .sql("SELECT sid FROM v$session WHERE audsid=USERENV('SESSIONID')")
        .sets[0]
        .rows[0][0]
        .as_ref()
        .unwrap()
        .parse()
        .unwrap();
    db.0.send(Command::Execute("BEGIN DBMS_LOCK.SLEEP(20); END;".into()))
        .unwrap();
    let start = Instant::now();
    let target = loop {
        let e = monitor.request(Command::ListSessions);
        let Event::Sessions(rows) = e else {
            panic!("{e:?}")
        };
        assert!(
            rows.iter()
                .find(|r| r.is_current)
                .unwrap()
                .target(SessionAction::Terminate)
                .is_none()
        );
        let row = rows.iter().find(|r| r.pid == sid).unwrap();
        if row
            .query
            .as_deref()
            .is_some_and(|q| q.contains("DBMS_LOCK.SLEEP"))
        {
            assert!(row.target(SessionAction::CancelQuery).is_none());
            break row.target(SessionAction::Terminate).unwrap();
        }
        assert!(start.elapsed() < Duration::from_secs(8), "{row:?}");
        std::thread::sleep(Duration::from_millis(100));
    };
    db.0.cancel();
    assert!(matches!(db.next(), Event::Error(_)));
    assert!(start.elapsed() < Duration::from_secs(15));
    db.sql("SELECT 1 FROM dual");
    let mut stale = target.clone();
    stale.oracle.as_mut().unwrap().instance += 1;
    assert!(matches!(
        monitor.request(Command::ControlSession(stale, SessionAction::Terminate)),
        Event::Error(_)
    ));
    db.sql("SELECT 2 FROM dual");
    let killed = monitor.request(Command::ControlSession(target, SessionAction::Terminate));
    assert!(matches!(killed, Event::SessionControlled), "{killed:?}");
    let event = db.request(Command::Execute("SELECT 1 FROM dual".into()));
    assert!(
        matches!(event, Event::Disconnected(_) | Event::Error(_)),
        "{event:?}"
    );
}

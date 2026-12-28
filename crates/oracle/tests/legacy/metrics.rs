//! Measure the editor request and response on a disposable XE instance.
//! Use a separate observer so counting round trips never closes the cursor.
use super::*;

#[test]
#[ignore = "Disposable XE with OCI and access to V$SESSTAT and V$STATNAME"]
fn editor_round_trips() {
    let db = Db::login(profile(), false);
    let observer = Db::login(profile(), false);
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
    let table = format!("DBEAR_PERF_{}", std::process::id());
    db.sql(&format!("CREATE TABLE {table} (id NUMBER PRIMARY KEY, label VARCHAR2(100), parent_id NUMBER REFERENCES {table}(id), note CLOB)"));
    db.sql(&format!("INSERT INTO {table} SELECT level, 'item '||level, null, TO_CLOB('ação '||level) FROM dual CONNECT BY level<=2105; COMMIT"));
    let select = format!("SELECT id, label, parent_id FROM {table} ORDER BY id");
    for (name, sql, bulk) in [
        ("select-1", "SELECT 1 FROM dual", false),
        (
            "select-100",
            "SELECT level FROM dual CONNECT BY level <= 2000",
            false,
        ),
        ("grid-100", &select, false),
        ("grid-2105", &select, true),
        (
            "lob-100",
            &format!("SELECT note || '!' FROM {table}"),
            false,
        ),
        (
            "script-3",
            "SELECT 1 FROM dual; SELECT 2 FROM dual; SELECT 3 FROM dual;",
            false,
        ),
        (
            "plsql-200",
            "BEGIN FOR i IN 1..200 LOOP DBMS_OUTPUT.PUT_LINE(i); END LOOP; END;",
            false,
        ),
    ] {
        let mut times = Vec::new();
        let mut trips = Vec::new();
        for i in 0..8 {
            let before = count();
            let start = Instant::now();
            db.0.send_with_autocommit(Command::GridQuery(sql.into()), true)
                .unwrap();
            let event = db.next();
            let Event::Finished(mut result) = event else {
                panic!("{name}: {event:?}")
            };
            let mut rows = result.sets.iter().map(|s| s.rows.len()).sum::<usize>();
            if name.starts_with("grid-") {
                assert!(matches!(result.grid, Some(Ok(_))), "{:?}", result.grid);
                assert_eq!(result.sets[0].column_keys[2].references.len(), 1);
            }
            if name == "plsql-200" {
                assert_eq!(result.notices.lines().count(), 200);
            }
            assert_eq!(
                rows,
                match name {
                    "select-1" => 1,
                    "script-3" => 3,
                    "plsql-200" => 0,
                    _ => database::QUERY_BATCH_SIZE,
                }
            );
            if bulk {
                while let Some(cursor) = result.cursor {
                    let Event::Finished(batch) = db.request(Command::FetchBulkBatch(cursor)) else {
                        panic!("bulk")
                    };
                    rows += batch.sets[0].rows.len();
                    result = batch;
                }
                assert_eq!(rows, 2105);
            }
            let elapsed = start.elapsed();
            let calls = count() - before;
            if i == 0 {
                println!("{name} first {elapsed:?}, trips {calls}");
            } else {
                times.push(elapsed);
                trips.push(calls);
            }
            assert!(matches!(
                db.request(Command::CheckTransaction),
                Event::TransactionOpen(false)
            ));
        }
        times.sort();
        trips.sort();
        println!("{name} median {:?}, trips {}", times[3], trips[3]);
        // Check network work, not machine-dependent elapsed time.
        match name {
            "grid-100" => assert!(trips[3] <= 3, "{name}: {trips:?}"),
            "plsql-200" => assert!(trips[3] < 20, "{name}: {trips:?}"),
            _ => {}
        }
    }
    db.sql(&format!("DROP TABLE {table} PURGE"));
}

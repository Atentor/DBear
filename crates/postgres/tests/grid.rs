//! Opt-in PostgreSQL grid tests. All objects belong to the test worker's temporary schema.
use database::{
    Command, Event, GridBatch, GridChange, GridSaved, GridTarget, Profile, QueryResult, TlsMode,
};
use restgo_postgres::Session;
use std::{env, sync::mpsc, time::Duration};

type Row = Vec<Option<String>>;

#[path = "../test-support/schema.rs"]
mod support;

struct Worker {
    session: Session,
    events: mpsc::Receiver<()>,
    _namespace: Option<support::TestSchema>,
}

impl Worker {
    fn connect() -> Self {
        Self::scoped(None)
    }
    fn scoped(schema: Option<&str>) -> Self {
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
            ..Default::default()
        };
        let namespace = schema
            .map(|s| support::TestSchema::create(&profile, env::var("PGPASSWORD").unwrap(), s));
        let profile = Profile {
            schema: schema.unwrap_or_default().into(),
            ..profile
        };
        let (wake, events) = mpsc::channel();
        let session = Session::connect(profile, env::var("PGPASSWORD").unwrap(), move || {
            let _ = wake.send(());
        });
        let worker = Self {
            session,
            events,
            _namespace: namespace,
        };
        match worker.next() {
            Event::Connected(_) => worker,
            event => panic!("expected a connection, got {event:?}"),
        }
    }

    fn next(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(15)).unwrap();
        self.session.try_recv().unwrap()
    }

    fn submit(&self, command: Command, autocommit: bool) -> Event {
        database::DatabaseSession::send_with_autocommit(&self.session, command, autocommit)
            .unwrap();
        self.next()
    }

    fn manual(&self, command: Command) -> QueryResult {
        match self.submit(command, false) {
            Event::Finished(result) => result,
            event => panic!("expected manual query results, got {event:?}"),
        }
    }

    fn query(&self, command: Command) -> QueryResult {
        self.session.send(command).unwrap();
        match self.next() {
            Event::Finished(result) => result,
            event => panic!("expected query results, got {event:?}"),
        }
    }

    fn execute(&self, sql: &str) -> QueryResult {
        self.query(Command::Execute(sql.into()))
    }

    fn editable(&self, sql: &str) -> (GridTarget, Vec<Row>) {
        let mut result = self.query(Command::GridQuery(sql.into()));
        let target = result
            .grid
            .expect("missing grid metadata")
            .expect("read-only grid");
        assert_eq!(result.sets.len(), 1);
        let set = result.sets.pop().unwrap();
        assert_eq!(target.columns.len(), set.columns.len());
        (target, set.rows)
    }

    fn save(&self, target: &GridTarget, changes: Vec<GridChange>) -> Result<GridSaved, String> {
        self.session
            .send(Command::SaveGrid(GridBatch {
                target: target.clone(),
                changes,
            }))
            .unwrap();
        match self.next() {
            Event::GridSaved(saved) => Ok(saved),
            Event::Error(message) => Err(message),
            event => panic!("expected save results, got {event:?}"),
        }
    }
}

fn cell(value: &str) -> Option<String> {
    Some(value.to_owned())
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with two connections"]
fn manual_sql_stays_private_until_commit_and_restarts_after_rollback() {
    assert_eq!(env::var("PGHOST").unwrap(), "127.0.0.1");
    let db = Worker::connect();
    let other = Worker::connect();
    let table = format!("public.dbear_manual_sql_{}", std::process::id());
    db.execute(&format!("CREATE TABLE {table} (id int PRIMARY KEY)"));
    let insert = |n| Command::GridQuery(format!("INSERT INTO {table} VALUES ({n})"));
    let count = |worker: &Worker| {
        worker
            .execute(&format!("SELECT count(*) FROM {table}"))
            .sets[0]
            .rows[0][0]
            .clone()
    };
    let state = || db.submit(Command::CheckTransaction, false);
    assert!(matches!(db.submit(insert(1), true), Event::Finished(_)));
    assert_eq!(count(&other), cell("1"));
    db.manual(Command::TableData(format!("SELECT * FROM {table}")));
    assert!(matches!(state(), Event::TransactionOpen(false)));

    db.manual(insert(2));
    assert!(matches!(state(), Event::TransactionOpen(true)));
    assert_eq!(count(&other), cell("1"));
    db.manual(Command::GridQuery("SAVEPOINT kept".into()));
    assert!(matches!(db.submit(insert(2), false), Event::Error(e) if e.contains("23505")));
    assert!(matches!(db.submit(Command::Ping, false), Event::Pong));
    assert!(matches!(state(), Event::TransactionAborted));
    db.manual(Command::GridQuery("-- repair\nROLLBACK TO kept".into()));
    assert_eq!(count(&db), cell("2"));
    db.manual(Command::GridQuery("COMMIT".into()));
    assert!(matches!(state(), Event::TransactionOpen(false)));
    assert_eq!(count(&other), cell("2"));

    db.manual(Command::GridScript(format!(
        "INSERT INTO {table} VALUES (3); DELETE FROM {table} WHERE id=1"
    )));
    assert!(matches!(state(), Event::TransactionOpen(true)));
    db.execute("ROLLBACK");
    assert_eq!(
        db.execute(&format!("SELECT * FROM {table} ORDER BY id"))
            .sets[0]
            .rows,
        [vec![cell("1")], vec![cell("2")]]
    );

    // Explicit options must survive and ROLLBACK must reach an aborted session.
    db.manual(Command::GridQuery("/* user */ BEGIN READ ONLY".into()));
    assert!(matches!(db.submit(insert(4), false), Event::Error(e) if e.contains("25006")));
    db.manual(Command::GridScript("ROLLBACK".into()));
    assert!(matches!(state(), Event::TransactionOpen(false)));
    let result = db.manual(Command::GridQuery("SELECT generate_series(1, 200)".into()));
    assert!(result.cursor.is_some());
    assert!(matches!(state(), Event::TransactionOpen(true)));
    assert!(matches!(db.submit(Command::Ping, false), Event::Pong));
    let next = db.manual(Command::FetchRows(result.cursor.unwrap()));
    assert_eq!(next.sets[0].rows[0][0], cell("101"));
    drop(next);
    db.manual(insert(5));
    assert_eq!(count(&other), cell("2"));
    db.execute("ROLLBACK");
    db.execute(&format!("DROP TABLE {table}"));
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn first_manual_grid_save_and_designer_changes_are_reversible() {
    let db = Worker::scoped(Some("dbear_grid_0"));
    db.execute("CREATE TABLE manual_edits(id int PRIMARY KEY)");
    let (target, _) = db.editable("SELECT id FROM manual_edits");
    let save = || {
        Command::SaveGrid(GridBatch {
            target: target.clone(),
            changes: vec![GridChange::Insert {
                values: vec![(0, cell("1"))],
            }],
        })
    };
    let rows = || db.execute("SELECT * FROM manual_edits").sets[0].rows.len();
    assert!(matches!(db.submit(save(), false), Event::GridSaved(saved) if saved.in_transaction));
    assert!(matches!(db.submit(save(), false), Event::Error(_)));
    assert_eq!(rows(), 1);
    db.execute("ROLLBACK");
    assert_eq!(rows(), 0);
    for command in [
        Command::ApplyDdl("ALTER TABLE manual_edits ADD COLUMN extra int".into()),
        Command::ApplyTableDdl {
            sql: "ALTER TABLE manual_edits ADD COLUMN extra int".into(),
            schema: target.schema.clone(),
            table: target.table.clone(),
            oid: target.oid,
            column: None,
        },
    ] {
        db.manual(command);
        assert_eq!(
            db.execute("SELECT * FROM manual_edits").sets[0]
                .columns
                .len(),
            2
        );
        db.execute("ROLLBACK");
        assert_eq!(
            db.execute("SELECT * FROM manual_edits").sets[0]
                .columns
                .len(),
            1
        );
    }
    assert!(matches!(db.submit(save(), true), Event::GridSaved(saved) if !saved.in_transaction));
    assert!(matches!(
        db.submit(Command::CheckTransaction, true),
        Event::TransactionOpen(false)
    ));
    assert_eq!(rows(), 1);
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with two connections"]
fn blocked_save_cancels_the_whole_batch_and_keeps_prior_work() {
    assert_eq!(env::var("PGHOST").unwrap(), "127.0.0.1");
    let db = Worker::connect();
    let other = Worker::connect();
    let table = format!("public.dbear_locked_save_{}", std::process::id());
    db.execute(&format!(
        "CREATE TABLE {table} (id int PRIMARY KEY, n int);
         INSERT INTO {table} VALUES (1,1), (2,2), (3,3)"
    ));
    let sql = format!("SELECT * FROM {table} ORDER BY id");
    let (target, original) = db.editable(&sql);
    let changes = || {
        original[..2]
            .iter()
            .map(|row| GridChange::Update {
                original: row.clone(),
                values: vec![(1, cell("42"))],
            })
            .collect::<Vec<_>>()
    };
    let pid = db.execute("SELECT pg_backend_pid()").sets[0].rows[0][0]
        .clone()
        .unwrap();
    db.execute(&format!(
        "BEGIN; SET LOCAL lock_timeout = 0; UPDATE {table} SET n=33 WHERE id=3"
    ));
    other.execute(&format!(
        "BEGIN; SELECT * FROM {table} WHERE id=2 FOR UPDATE"
    ));
    db.session
        .send(Command::SaveGrid(GridBatch {
            target: target.clone(),
            changes: changes(),
        }))
        .unwrap();
    let started = std::time::Instant::now();
    while other
        .execute(&format!(
            "SELECT pg_backend_pid() = ANY(pg_blocking_pids({pid}))"
        ))
        .sets[0]
        .rows[0][0]
        != cell("t")
    {
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        database::DatabaseSession::operation_status(&db.session)
            .unwrap()
            .can_cancel
    );
    db.session.cancel();
    db.session.cancel();
    let event = db.next();
    assert!(
        matches!(event, Event::Error(ref e) if e.contains("Cancelamento") && e.contains("revertido")),
        "{event:?}"
    );
    assert_eq!(
        db.execute("SHOW lock_timeout").sets[0].rows[0][0],
        cell("0")
    );

    // A tighter server limit must still apply. This time let it expire.
    db.execute("SET LOCAL lock_timeout = '180ms'");
    let err = db.save(&target, changes()).unwrap_err();
    assert!(err.contains("55P03") && err.contains("revertido"), "{err}");
    assert_eq!(
        db.execute("SHOW lock_timeout").sets[0].rows[0][0],
        cell("180ms")
    );
    other.execute("ROLLBACK");
    db.execute("COMMIT");
    let mut expected = original;
    expected[2][1] = cell("33");
    assert_eq!(other.execute(&sql).sets[0].rows, expected);
    db.execute("BEGIN; SET LOCAL lock_timeout = 0");
    assert!(
        db.save(
            &target,
            vec![GridChange::Delete {
                original: expected[0].clone()
            }]
        )
        .unwrap()
        .in_transaction
    );
    assert_eq!(
        db.execute("SHOW lock_timeout").sets[0].rows[0][0],
        cell("0")
    );
    db.execute("ROLLBACK");
    other.execute(&format!("DROP TABLE {table}"));
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_fetches_only_when_requested_on_the_original_session() {
    let db = Worker::scoped(Some("dbear_grid_read_0"));
    db.execute("CREATE TABLE stream(id int PRIMARY KEY); INSERT INTO stream SELECT generate_series(1,7231)");
    let mut result = db.query(Command::GridQuery(
        "select * from stream order by id limit 7012;".into(),
    ));
    assert!(result.read_query);
    assert!(matches!(result.grid, Some(Ok(_))));
    let mut rows = result.sets.remove(0).rows;
    assert_eq!(rows.len(), 100);
    while let Some(cursor) = result.cursor.take() {
        result = db.query(Command::FetchRows(cursor));
        assert!(result.read_query);
        assert!(result.sets[0].rows.len() <= 100);
        rows.extend(result.sets.remove(0).rows);
    }
    assert_eq!(rows.len(), 7012);
    assert!(
        rows.iter()
            .enumerate()
            .all(|(i, row)| row[0] == Some((i + 1).to_string()))
    );

    // Bulk reads keep the same cursor and can be followed by normal scrolling.
    let mut page = db.query(Command::GridQuery("SELECT generate_series(1,1205)".into()));
    let mut bulk = db.query(Command::FetchBulkBatch(page.cursor.take().unwrap()));
    assert!(bulk.read_query);
    assert_eq!(bulk.sets[0].rows.len(), 1000);
    assert_eq!(bulk.sets[0].rows[0][0], cell("101"));
    let next = db.query(Command::FetchRows(bulk.cursor.take().unwrap()));
    assert_eq!(next.sets[0].rows.len(), 100);
    assert_eq!(next.sets[0].rows[0][0], cell("1101"));
    drop(next);

    // Row 101 must not even be evaluated before the first scroll.
    let mut first = db.query(Command::GridQuery(
        "SELECT 1 / (i - 101) FROM generate_series(1, 2000) i".into(),
    ));
    assert_eq!(first.sets[0].rows.len(), 100);
    db.session
        .send(Command::FetchRows(first.cursor.take().unwrap()))
        .unwrap();
    assert!(matches!(db.next(), Event::Error(e) if e.contains("22012")));
    assert_eq!(db.execute("select 42").sets[0].rows[0][0], cell("42"));
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn only_a_single_read_select_marks_the_grid_as_a_query() {
    let db = Worker::scoped(Some("dbear_grid_read_1"));
    db.execute("CREATE TABLE query_kind(id int PRIMARY KEY)");
    let sql = "/* editor */ SELECT id AS code FROM query_kind;";
    for command in [
        Command::GridQuery(sql.into()),
        Command::GridScript(sql.into()),
    ] {
        let result = db.query(command);
        assert!(result.read_query && result.cursor.is_none());
        assert!(matches!(result.grid, Some(Ok(_))));
        assert_eq!(result.sets[0].columns, ["code"]);
    }
    for sql in [
        "SELECT 1; CREATE TEMP TABLE second_command(n int)",
        "WITH added AS (INSERT INTO query_kind VALUES (1) RETURNING id) SELECT * FROM added",
        "SELECT * FROM query_kind FOR UPDATE",
        "SELECT * INTO TEMP copied_query_kind FROM query_kind",
    ] {
        let result = db.query(Command::GridScript(sql.into()));
        assert!(!result.read_query, "{sql}");
    }
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn pipelined_declare_reports_the_original_error_and_preserves_the_outer_transaction() {
    let db = Worker::connect();
    let invalid = || Command::GridQuery("SELECT dbear_missing_column".into());
    // A failed DECLARE is followed by a FETCH rejected with 25P02.
    // The editor must report the undefined column from the first command.
    for autocommit in [true, false] {
        if !autocommit {
            db.execute("BEGIN; SAVEPOINT before_error");
        }
        let event = db.submit(invalid(), autocommit);
        assert!(
            matches!(&event, Event::Error(e) if e.starts_with("[42703]")),
            "{event:?}"
        );
        if !autocommit {
            assert!(matches!(
                db.submit(Command::CheckTransaction, true),
                Event::TransactionAborted
            ));
            db.execute("ROLLBACK TO before_error");
            assert!(matches!(
                db.submit(Command::CheckTransaction, true),
                Event::TransactionOpen(true)
            ));
            db.execute("ROLLBACK");
        }
        assert!(matches!(
            db.submit(Command::CheckTransaction, true),
            Event::TransactionOpen(false)
        ));
        assert_eq!(
            db.execute("SELECT count(*) FROM pg_cursors").sets[0].rows[0][0],
            cell("0")
        );
    }
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database with two connections"]
fn cancelling_the_pipelined_first_fetch_keeps_the_session_usable() {
    let db = Worker::connect();
    let observer = Worker::connect();
    let pid = db.execute("SELECT pg_backend_pid()").sets[0].rows[0][0]
        .as_deref()
        .unwrap()
        .parse::<i32>()
        .unwrap();
    db.session
        .send(Command::GridQuery("SELECT pg_catalog.pg_sleep(10)".into()))
        .unwrap();
    // Cancel the initial FETCH itself, not a transaction probe or DECLARE.
    let waiting = format!(
        "SELECT count(*) FROM pg_catalog.pg_stat_activity
         WHERE pid = {pid} AND query LIKE 'FETCH FORWARD %' AND wait_event = 'PgSleep'"
    );
    let start = std::time::Instant::now();
    while observer.execute(&waiting).sets[0].rows[0][0] != cell("1") {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "initial FETCH did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    db.session.cancel();
    assert!(matches!(db.next(), Event::Error(e) if e.contains("57014")));
    assert!(matches!(
        db.submit(Command::CheckTransaction, true),
        Event::TransactionOpen(false)
    ));
    let result = db.query(Command::GridQuery("SELECT 42".into()));
    assert_eq!(result.sets[0].rows[0][0], cell("42"));
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn automatic_cursor_never_commits_a_partial_function_call_batch() {
    let db = Worker::connect();
    // PostgreSQL permits changes to temporary tables in read-only transactions.
    // The key also detects any replay of the function by the script runner.
    db.execute(
        "CREATE TEMP TABLE fetch_log (id integer PRIMARY KEY);
         CREATE FUNCTION pg_temp.log_fetch(n integer) RETURNS integer LANGUAGE plpgsql AS $$
         BEGIN
           INSERT INTO pg_temp.fetch_log VALUES (n);
           RETURN n;
         END; $$",
    );
    let sql = "SELECT pg_temp.log_fetch(n), current_setting('transaction_read_only')
               FROM generate_series(1, 2000) AS s(n)";
    let count = || db.execute("SELECT count(*) FROM pg_temp.fetch_log").sets[0].rows[0][0].clone();
    let first = db.query(Command::GridQuery(sql.into()));
    assert_eq!(first.sets[0].rows.len(), 100);
    assert_eq!(first.sets[0].rows[0][1], cell("on"));
    assert!(first.cursor.is_some());
    drop(first);
    assert_eq!(count(), cell("0"));

    let single = "SELECT pg_temp.log_fetch(1)";
    assert!(matches!(
        db.submit(Command::CheckTransaction, true),
        Event::TransactionOpen(false)
    ));
    db.query(Command::GridQuery(single.into()));
    assert_eq!(count(), cell("0"));

    // A BEGIN issued after an idle check invalidates that observation.
    assert!(matches!(
        db.submit(Command::CheckTransaction, true),
        Event::TransactionOpen(false)
    ));
    db.execute("BEGIN");
    db.query(Command::GridQuery(single.into()));
    assert_eq!(count(), cell("1"));
    assert!(matches!(
        db.submit(Command::CheckTransaction, true),
        Event::TransactionOpen(true)
    ));
    db.query(Command::GridQuery("SELECT pg_temp.log_fetch(2)".into()));
    assert_eq!(count(), cell("2"));
    db.execute("ROLLBACK");
    assert_eq!(count(), cell("0"));

    let script = db.query(Command::GridScript(sql.into()));
    assert!(script.cursor.is_none());
    assert_eq!(script.sets[0].rows.len(), 2000);
    assert_eq!(count(), cell("2000"));

    let table = format!("dbear_fetch_{}", std::process::id());
    db.execute(&format!(
        "CREATE TABLE public.{table} (id integer PRIMARY KEY);
         CREATE FUNCTION pg_temp.write_row(n integer) RETURNS integer LANGUAGE plpgsql AS $$
         BEGIN
           INSERT INTO public.{table} VALUES (n);
           RETURN n;
         END; $$"
    ));
    let sql = "SELECT pg_temp.write_row(n) FROM generate_series(1,2000) AS s(n)";
    db.session.send(Command::GridQuery(sql.into())).unwrap();
    assert!(
        matches!(db.next(), Event::Error(e) if e.contains("25006") && e.contains("Executar script"))
    );
    let read = || {
        db.execute(&format!("SELECT count(*) FROM public.{table}"))
            .sets[0]
            .rows[0][0]
            .clone()
    };
    assert_eq!(read(), cell("0"));
    db.query(Command::GridScript(sql.into()));
    assert_eq!(read(), cell("2000"));
    db.execute(&format!("DROP TABLE public.{table}"));
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn guarded_editor_uses_its_own_read_only_transaction() {
    assert_eq!(env::var("PGHOST").unwrap(), "127.0.0.1");
    let db = Worker::scoped(Some("dbear_guarded_editor"));
    db.execute(
        "CREATE TABLE entries (id integer PRIMARY KEY);
         CREATE FUNCTION write_entry() RETURNS integer LANGUAGE plpgsql AS $$
         BEGIN
           INSERT INTO dbear_guarded_editor.entries VALUES (1);
           RETURN 1;
         END; $$",
    );
    let guarded = |sql: &str, script, autocommit| {
        let (mut delivery, _) = database::PageDelivery::new(Box::new(|| {}), false);
        delivery.read_only = true;
        db.submit(
            Command::Interactive {
                sql: sql.into(),
                script,
                delivery,
            },
            autocommit,
        )
    };

    let Event::Finished(result) = guarded(
        "SELECT current_setting('transaction_read_only')",
        true,
        false,
    ) else {
        panic!("expected a guarded query with manual autocommit disabled");
    };
    assert_eq!(result.sets[0].rows[0][0], cell("on"));
    assert!(matches!(result.grid, Some(Err(_))));
    assert!(matches!(
        db.submit(Command::CheckTransaction, true),
        Event::TransactionOpen(false)
    ));
    for sql in [
        "INSERT INTO entries VALUES (2)",
        "SELECT 1; INSERT INTO entries VALUES (2)",
        "WITH written AS (DELETE FROM entries RETURNING id) SELECT * FROM written",
    ] {
        assert!(matches!(guarded(sql, true, true), Event::Error(e) if e.contains("SELECT")));
    }
    assert!(
        matches!(guarded("SELECT write_entry()", true, true), Event::Error(e)
        if e.contains("25006") && !e.contains("Executar script"))
    );
    assert_eq!(
        db.execute("SELECT count(*) FROM entries").sets[0].rows[0][0],
        cell("0")
    );

    db.execute("BEGIN");
    db.execute("INSERT INTO entries VALUES (3)");
    assert!(matches!(guarded("SELECT 1", false, true), Event::Error(e)
        if e.contains("transação em andamento")));
    assert_eq!(
        db.execute("SELECT * FROM entries").sets[0].rows[0][0],
        cell("3")
    );
    db.execute("ROLLBACK");
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_closes_only_its_cursor_and_preserves_user_transactions() {
    let db = Worker::connect();
    db.execute("CREATE TEMP TABLE txcheck(id int)");
    db.execute("BEGIN; INSERT INTO txcheck VALUES (5); DECLARE own CURSOR FOR SELECT 33");
    let first = db.query(Command::GridQuery("SELECT generate_series(1,2000)".into()));
    let stale = first.cursor.unwrap();
    assert_eq!(
        db.execute("FETCH NEXT FROM own").sets[0].rows[0][0],
        cell("33")
    );
    assert!(stale.lease.is_closed());
    db.execute("ROLLBACK");
    assert_eq!(
        db.execute("select count(*) from txcheck").sets[0].rows[0][0],
        cell("0")
    );
    let mut current = db.query(Command::GridQuery("SELECT generate_series(1,101)".into()));
    assert!(matches!(db.submit(Command::Ping, true), Event::Pong));
    db.session.send(Command::FetchRows(stale)).unwrap();
    assert!(matches!(db.next(), Event::Error(_)));
    let last = db.query(Command::FetchRows(current.cursor.take().unwrap()));
    assert_eq!(last.sets[0].rows[0][0], cell("101"));
    assert!(last.cursor.is_none());
    drop(db.query(Command::GridQuery("SELECT generate_series(1,5000)".into())));
    assert_eq!(
        db.execute("select count(*) from pg_cursors").sets[0].rows[0][0],
        cell("0")
    );
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn cancelling_a_slow_fetch_releases_the_automatic_transaction() {
    let db = Worker::connect();
    let mut result = db.query(Command::GridQuery(
        "SELECT i, CASE WHEN i = 101 THEN pg_sleep(8) END FROM generate_series(1,2000) i".into(),
    ));
    assert_eq!(result.sets[0].rows.len(), 100);
    db.session
        .send(Command::FetchRows(result.cursor.take().unwrap()))
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    db.session.cancel();
    assert!(matches!(db.next(),Event::Error(e) if e.contains("57014")));
    assert_eq!(
        db.execute("SELECT count(*) FROM pg_cursors").sets[0].rows[0][0],
        cell("0")
    );
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_scripts_run_once_and_preserve_later_errors() {
    let db = Worker::connect();
    db.execute("CREATE TEMP TABLE once_only(id int)");
    let result = db.query(Command::GridQuery(
        "INSERT INTO once_only SELECT generate_series(1, 7231) RETURNING id;
         SELECT i, NULL, '', E'ação\\n\\t' FROM generate_series(1, 1030) i LIMIT 1010;"
            .into(),
    ));
    assert!(!result.read_query && !result.truncated && result.cursor.is_none());
    assert_eq!(result.sets.len(), 2);
    assert_eq!(result.sets[0].rows.len(), 7231);
    assert_eq!(
        result.sets[1].rows[1009],
        [cell("1010"), None, cell(""), cell("ação\n\t")]
    );
    assert_eq!(
        db.execute("SELECT count(*) FROM once_only").sets[0].rows[0][0],
        cell("7231")
    );
    db.session
        .send(Command::GridQuery(
            "SELECT generate_series(1, 1200); SELECT 1/0".into(),
        ))
        .unwrap();
    assert!(matches!(db.next(), Event::Error(e) if e.contains("22012")));
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_keys_follow_projected_origins_and_composite_references() {
    let db = Worker::scoped(Some("dbear_grid_1"));
    db.execute(
        "CREATE TABLE parents (a int, b int, PRIMARY KEY(a,b));
        CREATE TABLE regions (id int PRIMARY KEY);
        CREATE TABLE children (x int, y int, code text UNIQUE NOT NULL,
            PRIMARY KEY(x,y), FOREIGN KEY(y,x) REFERENCES parents(a,b),
            FOREIGN KEY(y) REFERENCES regions(id))",
    );
    let r = db.query(Command::GridQuery(
        "SELECT c.y AS alias, c.x, c.code, p.a, 1 AS extra
         FROM children c JOIN parents p ON p.a = c.y"
            .into(),
    ));
    let keys = &r.sets[0].column_keys;
    assert!(keys[0].primary && keys[1].primary && keys[3].primary);
    assert!(!keys[2].primary && !keys[4].primary);
    assert_eq!(keys[0].references.len(), 2);
    assert_eq!(keys[0].references[0].column, "a");
    assert_eq!(keys[1].references[0].column, "b");
    assert_eq!(keys[0].references[1].table, "regions");
    assert_ne!(keys[0].references[0].oid, keys[0].references[1].oid);
    let r = db.query(Command::GridQuery("SELECT code FROM children".into()));
    assert!(r.grid.unwrap().unwrap().columns[0].key);
    assert!(!r.sets[0].column_keys[0].primary);
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_preserves_native_types_and_refuses_a_replaced_table() {
    let db = Worker::scoped(Some("dbear_grid_2"));
    db.execute(r#"CREATE TABLE videos (
        id uuid PRIMARY KEY, titulo text, publico boolean,
        duracao numeric(12,6), detalhes jsonb, tags text[], dados bytea, criado timestamptz DEFAULT now());
        INSERT INTO videos (id,titulo,publico,duracao,detalhes,tags,dados)
        VALUES ('22222222-2222-4444-8888-222222222222','A',true,1.25,'{}','{a,b}','\x00ff');"#);
    let sql = "SELECT v.id, titulo AS nome, publico, duracao, detalhes, tags, dados, criado FROM dbear_grid_2.videos v";
    let (target, rows) = db.editable(sql);
    assert_eq!(target.columns[1].name, "titulo");
    let changed = db
        .save(
            &target,
            vec![GridChange::Update {
                original: rows[0].clone(),
                values: vec![
                    (1, cell("vídeo")),
                    (2, cell("f")),
                    (3, cell("918.616667")),
                    (4, cell(r#"{"ativo":true}"#)),
                    (5, cell("{azul,verde}")),
                    (6, cell(r"\x00eeff")),
                ],
            }],
        )
        .unwrap();
    let current = db.execute(sql).sets.remove(0).rows.remove(0);
    assert_eq!(current[3], cell("918.616667"));
    assert_eq!(changed.rows, [Some(current.clone())]);
    db.execute("ALTER TABLE videos RENAME TO antiga; CREATE TABLE videos (LIKE antiga INCLUDING ALL); INSERT INTO videos SELECT * FROM antiga");
    assert!(
        db.save(
            &target,
            vec![GridChange::Delete {
                original: current.clone()
            }]
        )
        .is_err()
    );
    assert_eq!(db.execute(sql).sets[0].rows, [current]);
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_crud_returns_database_values_and_distinguishes_null_from_empty() {
    let db = Worker::scoped(Some("dbear_grid_3"));
    db.execute(
        r#"CREATE TABLE grid_items (
            id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            nome text NOT NULL,
            ativo boolean NOT NULL DEFAULT true,
            descricao text DEFAULT 'padrão',
            "Nome final" text GENERATED ALWAYS AS (nome || '!') STORED
        )"#,
    );
    let sql = "SELECT * FROM grid_items ORDER BY id";
    let (target, empty) = db.editable(sql);
    assert!(empty.is_empty());
    assert_eq!(target.table, "grid_items");
    assert!(target.columns[0].key);
    assert!(!target.columns[1].nullable);
    assert!(target.columns[2].defaulted);
    assert!(target.columns[3].nullable);
    assert!(target.columns[4].generated);

    let name = "D'Ávila; $1";
    let saved = db
        .save(
            &target,
            vec![
                GridChange::Insert {
                    values: vec![(1, cell(name)), (3, None)],
                },
                GridChange::Insert {
                    values: vec![(1, cell("Lápis"))],
                },
            ],
        )
        .unwrap();
    assert!(!saved.in_transaction);
    let first = vec![cell("1"), cell(name), cell("t"), None, cell("D'Ávila; $1!")];
    let second = vec![
        cell("2"),
        cell("Lápis"),
        cell("t"),
        cell("padrão"),
        cell("Lápis!"),
    ];
    assert_eq!(saved.rows, [Some(first.clone()), Some(second.clone())]);
    assert_eq!(
        db.execute(sql).sets[0].rows,
        [first.clone(), second.clone()]
    );

    let saved = db
        .save(
            &target,
            vec![
                GridChange::Update {
                    original: first,
                    values: vec![
                        (1, cell("Outra 'linha'")),
                        (2, cell("false")),
                        (3, cell("")),
                    ],
                },
                GridChange::Delete { original: second },
            ],
        )
        .unwrap();
    let updated = vec![
        cell("1"),
        cell("Outra 'linha'"),
        cell("f"),
        cell(""),
        cell("Outra 'linha'!"),
    ];
    assert_eq!(saved.rows, [Some(updated.clone()), None]);
    assert_eq!(db.execute(sql).sets[0].rows, [updated]);
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_requires_an_unambiguous_table_and_complete_primary_key() {
    let db = Worker::scoped(Some("dbear_grid_4"));
    let empty = db.query(Command::GridQuery(
        "SELECT NULL::uuid AS id, NULL::boolean AS ativo, NULL::integer[] AS ids WHERE false"
            .into(),
    ));
    assert!(empty.sets[0].rows.is_empty());
    assert_eq!(empty.sets[0].column_types, ["uuid", "bool", "int4[]"]);
    db.execute(
        "CREATE TABLE grid_lines (loja int, id int, nota text, PRIMARY KEY (loja,id));
         INSERT INTO grid_lines VALUES (1,1,'A'), (1,2,'B'), (2,1,'C');
         CREATE TABLE grid_labels (id int, label text);
         INSERT INTO grid_labels VALUES (1,'teste');",
    );
    for sql in [
        "SELECT * FROM grid_labels",
        "SELECT id, nota FROM grid_lines",
        "SELECT a.loja, a.id, b.label FROM grid_lines a JOIN grid_labels b ON a.id = b.id",
        "SELECT count(*) FROM grid_lines",
    ] {
        let result = db.query(Command::GridQuery(sql.into()));
        assert!(!result.sets[0].rows.is_empty(), "{sql}");
        assert_eq!(
            result.sets[0].column_types.len(),
            result.sets[0].columns.len(),
            "{sql}"
        );
        assert!(
            matches!(result.grid, Some(Err(ref reason)) if !reason.is_empty()),
            "expected a read-only result for {sql}, got {:?}",
            result.grid
        );
    }

    let sql = "SELECT * FROM grid_lines ORDER BY loja, id";
    let (target, rows) = db.editable(sql);
    assert!(target.columns[0].key && target.columns[1].key);
    assert!(!target.columns[2].key);
    let saved = db
        .save(
            &target,
            vec![
                GridChange::Update {
                    original: rows[0].clone(),
                    values: vec![(2, None)],
                },
                GridChange::Delete {
                    original: rows[1].clone(),
                },
                GridChange::Insert {
                    values: vec![(0, cell("3")), (1, cell("1")), (2, cell("D"))],
                },
            ],
        )
        .unwrap();
    let updated = vec![cell("1"), cell("1"), None];
    let inserted = vec![cell("3"), cell("1"), cell("D")];
    assert_eq!(
        saved.rows,
        [Some(updated.clone()), None, Some(inserted.clone())]
    );
    assert_eq!(
        db.execute(sql).sets[0].rows,
        [updated, rows[2].clone(), inserted]
    );
}

#[test]
#[ignore = "Requires a disposable PostgreSQL database and PG connection variables"]
fn grid_rolls_back_a_conflicting_batch_and_preserves_the_outer_transaction() {
    let db = Worker::scoped(Some("dbear_grid_5"));
    db.execute(
        "CREATE TABLE grid_stock (id int PRIMARY KEY, nota text);
         INSERT INTO grid_stock VALUES (1,'A'),(2,NULL);",
    );
    let sql = "SELECT * FROM grid_stock ORDER BY id";
    let (target, original) = db.editable(sql);
    // Change the row after the
    // snapshot in this same session to reproduce the stale original values.
    db.execute("UPDATE grid_stock SET nota = 'outra versão' WHERE id = 2");
    let update = || GridChange::Update {
        original: original[0].clone(),
        values: vec![(1, cell("alterado"))],
    };
    let conflict = db
        .save(
            &target,
            vec![
                update(),
                GridChange::Delete {
                    original: original[1].clone(),
                },
            ],
        )
        .unwrap_err();
    assert!(!conflict.is_empty());
    let baseline = vec![original[0].clone(), vec![cell("2"), cell("outra versão")]];
    assert_eq!(db.execute(sql).sets[0].rows, baseline);

    db.execute("BEGIN; INSERT INTO grid_stock VALUES (3,'fora do lote')");
    let saved = db.save(&target, vec![update()]).unwrap();
    assert!(saved.in_transaction);
    let inside = vec![
        vec![cell("1"), cell("alterado")],
        baseline[1].clone(),
        vec![cell("3"), cell("fora do lote")],
    ];
    assert_eq!(db.execute(sql).sets[0].rows, inside);
    // Force an actual constraint error after a successful operation in this batch.
    let failed = db.save(
        &target,
        vec![
            GridChange::Delete {
                original: baseline[1].clone(),
            },
            GridChange::Insert {
                values: vec![(0, cell("1"))],
            },
        ],
    );
    assert!(failed.is_err());
    assert_eq!(db.execute(sql).sets[0].rows, inside);
    db.execute("ROLLBACK");
    assert_eq!(db.execute(sql).sets[0].rows, baseline);
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with two connections"]
fn definition_replacement_keeps_concurrent_ddl_and_prior_transaction_work() {
    assert_eq!(env::var("PGHOST").unwrap(), "127.0.0.1");
    let schema = format!("dbear_definition_{}", std::process::id());
    let writer = Worker::scoped(Some(&schema));
    let external = Worker::connect();
    let low_privilege_role =
        writer.execute("SHOW is_superuser").sets[0].rows[0][0].as_deref() == Some("on");
    if low_privilege_role {
        writer.execute(&format!(
            "CREATE ROLE {schema} NOLOGIN;
             GRANT USAGE, CREATE ON SCHEMA {schema} TO {schema};
             SET ROLE {schema}"
        ));
        external.execute(&format!("SET ROLE {schema}"));
    }
    writer.execute(&format!(
        "CREATE TABLE {schema}.pending (id integer);
         CREATE VIEW {schema}.sales AS SELECT 1 AS amount;
         CREATE FUNCTION {schema}.calc(value integer DEFAULT 1)
         RETURNS integer LANGUAGE sql AS 'SELECT value + 1';
         CREATE FUNCTION {schema}.calc(value text)
         RETURNS integer LANGUAGE sql AS 'SELECT length(value)'"
    ));
    let pid = writer.execute("SELECT pg_catalog.pg_backend_pid()").sets[0].rows[0][0]
        .as_ref()
        .unwrap()
        .parse::<u32>()
        .unwrap();
    for (regclass, object, replace_from, external_sql, check, expected, isolation) in [
        (
            "regclass",
            "sales",
            "1 AS",
            format!("CREATE OR REPLACE VIEW {schema}.sales AS SELECT 2 AS amount"),
            format!("SELECT amount FROM {schema}.sales"),
            "2",
            "REPEATABLE READ",
        ),
        (
            "regprocedure",
            "calc(integer)",
            "value + 1",
            format!(
                "CREATE OR REPLACE FUNCTION {schema}.calc(value integer DEFAULT 1)
                 RETURNS integer LANGUAGE sql AS 'SELECT value + 2'"
            ),
            format!("SELECT {schema}.calc(1)"),
            "3",
            "READ COMMITTED",
        ),
    ] {
        let oid = writer
            .execute(&format!("SELECT '{schema}.{object}'::{regclass}::oid"))
            .sets[0]
            .rows[0][0]
            .as_ref()
            .unwrap()
            .parse::<u32>()
            .unwrap();
        let definition = if regclass == "regclass" {
            format!(
                "SELECT 'CREATE OR REPLACE VIEW {schema}.{object} AS ' ||
                  pg_catalog.pg_get_viewdef({oid}::pg_catalog.oid)"
            )
        } else {
            format!("SELECT pg_catalog.pg_get_functiondef({oid}::pg_catalog.oid)")
        };
        writer.execute(&format!(
            "BEGIN ISOLATION LEVEL {isolation}; INSERT INTO {schema}.pending VALUES (42)"
        ));
        let original = writer.execute(&definition).sets[0].rows[0][0]
            .clone()
            .unwrap();
        let replacement = if regclass == "regclass" {
            "3 AS"
        } else {
            "value + 3"
        };
        let edited = original.replace(replace_from, replacement);
        assert_ne!(original, edited);
        external.execute("BEGIN");
        external.execute(&external_sql);
        writer
            .session
            .send_with_autocommit(
                Command::ReplaceDefinition {
                    sql: edited,
                    original: original.into(),
                    query: definition,
                    schema: schema.clone(),
                    oid,
                },
                false,
            )
            .unwrap();
        let blocking =
            format!("SELECT pg_catalog.pg_backend_pid() = ANY(pg_catalog.pg_blocking_pids({pid}))");
        let started = std::time::Instant::now();
        while external.execute(&blocking).sets[0].rows[0][0].as_deref() != Some("t") {
            assert!(started.elapsed() < Duration::from_secs(8));
            std::thread::sleep(Duration::from_millis(10));
        }
        external.execute("COMMIT");
        let event = writer.next();
        assert!(
            matches!(&event, Event::Error(message)
                if message.contains("A definição mudou") || message.contains("tuple concurrently updated")),
            "{event:?}"
        );
        assert_eq!(
            writer
                .execute(&format!("SELECT id FROM {schema}.pending"))
                .sets[0]
                .rows,
            [vec![cell("42")]]
        );
        writer.execute("ROLLBACK");
        assert_eq!(
            external.execute(&check).sets[0].rows,
            [vec![cell(expected)]]
        );
    }
    assert_eq!(
        external
            .execute(&format!("SELECT {schema}.calc('abc'::text)"))
            .sets[0]
            .rows,
        [vec![cell("3")]]
    );
    if low_privilege_role {
        external.execute("RESET ROLE");
        writer.execute(&format!(
            "RESET ROLE; DROP OWNED BY {schema}; DROP ROLE {schema}"
        ));
    }
}

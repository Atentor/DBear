//! Opt-in only, for the dedicated DBEAR user of a disposable loopback database
//! with CREATE PROCEDURE, TABLE, TRIGGER and DEBUG CONNECT SESSION.
use database::{Engine, ObjectKind, Profile, TlsMode, debug::*};
use dbear_oracle::{Session, debug};
use std::{
    env,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

fn profile() -> Profile {
    assert_eq!(env::var("ORACLE_HOST").unwrap(), "127.0.0.1");
    assert_eq!(env::var("ORACLE_USER").as_deref(), Ok("DBEAR"));
    let directory = env::var("DBEAR_TEST_OCI").ok();
    Profile {
        engine: Engine::Oracle,
        host: "127.0.0.1".into(),
        port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
        database: env::var("ORACLE_SERVICE").unwrap(),
        user: env::var("ORACLE_USER").unwrap(),
        oracle_legacy: directory.is_some(),
        oracle_client_dir: directory.unwrap_or_default(),
        tls: TlsMode::Disable,
        ..Default::default()
    }
}

struct Fixture(Session, mpsc::Receiver<()>);
impl Fixture {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let db = Session::connect(profile(), env::var("ORACLE_PASSWORD").unwrap(), move || {
            let _ = tx.send(());
        });
        let fixture = Self(db, rx);
        assert!(matches!(fixture.get(), database::Event::Connected(_)));
        fixture
    }
    fn get(&self) -> database::Event {
        self.1.recv_timeout(Duration::from_secs(30)).unwrap();
        self.0.try_recv().unwrap()
    }
    fn sql(&self, sql: &str) -> database::QueryResult {
        self.0
            .send(database::Command::GridQuery(sql.into()))
            .unwrap();
        match self.get() {
            database::Event::Finished(result) => result,
            event => panic!("{event:?}\n{sql}"),
        }
    }
    fn debug(&self, name: &str, kind: ObjectKind) -> DebugRun {
        let oid=self.sql(&format!("select object_id from user_objects where object_name='{name}' and object_type<>'PACKAGE'")).sets[0].rows[0][0].as_ref().unwrap().parse().unwrap();
        let target = Target {
            oid,
            name: name.into(),
            schema: profile().user,
            kind,
        };
        let (tx, rx) = channel();
        let (send, events) = mpsc::channel();
        thread::spawn(move || {
            let error = send.clone();
            if let Err(e) = debug::run(
                profile(),
                env::var("ORACLE_PASSWORD").unwrap().into(),
                target,
                rx,
                move |event| {
                    let _ = send.send(Ok(event));
                },
            ) {
                let _ = error.send(Err(e));
            }
        });
        DebugRun {
            tx: Some(tx),
            events,
            oid,
        }
    }
}

struct DebugRun {
    tx: Option<Commands>,
    events: mpsc::Receiver<Result<Event, String>>,
    oid: u32,
}
impl DebugRun {
    fn next(&self) -> Event {
        loop {
            match self
                .events
                .recv_timeout(Duration::from_secs(15))
                .unwrap()
                .unwrap()
            {
                Event::Message(m) => eprintln!("{m}"),
                other => return other,
            }
        }
    }
    #[track_caller]
    fn pause(&self) -> Pause {
        match self.next() {
            Event::Paused(p) => p,
            other => panic!("expected pause: {other:?}"),
        }
    }
    fn send(&self, c: Command) {
        self.tx.as_ref().unwrap().send(c).unwrap();
    }
}

impl Drop for DebugRun {
    fn drop(&mut self) {
        self.tx.take();
        if thread::panicking() {
            // Give the worker the same opportunity to release the suspended
            // Oracle session that it gets when the application closes a tab.
            let deadline = Instant::now() + Duration::from_secs(15);
            while let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                if self.events.recv_timeout(wait).is_err() {
                    break;
                }
            }
        }
    }
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn optional_arguments_run_once_and_report_output() {
    use ArgumentValue::{Default as Omit, Expression, Literal, Null};

    let db = Fixture::new();
    db.sql("CREATE SEQUENCE DBEAR_DEBUG_CALLS START WITH 1 NOCACHE");
    db.sql(
        "CREATE PROCEDURE DBEAR_DEBUG_DEFAULTS (
 PCOD_EMPRESA IN NUMBER DEFAULT 1, PCOD_FILIAL IN NUMBER DEFAULT 1,
 PCOD_OPER IN VARCHAR2 DEFAULT 'VE', PCOD_CLIENTE IN NUMBER DEFAULT 0,
 PUF_DESTINO IN VARCHAR2 DEFAULT 'PR', PMUNICIPIO IN VARCHAR2 DEFAULT 'COLOMBO',
 PDATA_REF IN DATE DEFAULT SYSDATE
) IS
 calls NUMBER;
BEGIN
 SELECT DBEAR_DEBUG_CALLS.NEXTVAL INTO calls FROM dual;
 SYS.DBMS_OUTPUT.PUT_LINE(calls || '|' || PCOD_EMPRESA || '|' || PCOD_FILIAL
   || '|' || NVL(PCOD_OPER,'NULL') || '|' || PCOD_CLIENTE || '|' || PUF_DESTINO
   || '|' || PMUNICIPIO || '|' || CASE WHEN ABS(SYSDATE-PDATA_REF) < 1/24 THEN 'NOW'
      ELSE TO_CHAR(PDATA_REF,'YYYY-MM-DD') END);
END;",
    );
    db.sql("ALTER PROCEDURE DBEAR_DEBUG_DEFAULTS COMPILE DEBUG");
    for (arguments, expected) in [
        (vec![Omit; 7], "1|1|1|VE|0|PR|COLOMBO|NOW"),
        (
            vec![
                Omit,
                Literal("9".into()),
                Null,
                Omit,
                Omit,
                Literal("SYSDATE".into()),
                Expression("DATE '2001-02-03'".into()),
            ],
            "2|1|9|NULL|0|PR|SYSDATE|2001-02-03",
        ),
    ] {
        let run = db.debug("DBEAR_DEBUG_DEFAULTS", ObjectKind::Procedure);
        let Event::Ready(routine) = run.next() else {
            panic!()
        };
        assert_eq!(routine.parameters.len(), 7);
        assert!(routine.parameters.iter().all(|p| p.input && p.defaulted));
        run.send(Command::Start(Launch {
            arguments,
            ..Default::default()
        }));
        let pause = run.pause();
        assert_eq!(pause.source.oid, run.oid);
        assert!(
            pause
                .variables
                .iter()
                .any(|v| v.name == "PCOD_EMPRESA" && v.value.as_deref() == Some("1")),
            "{pause:?}"
        );
        run.send(Command::Continue);
        let mut printed = Vec::new();
        loop {
            match run
                .events
                .recv_timeout(Duration::from_secs(15))
                .unwrap()
                .unwrap()
            {
                Event::Finished(_) => break,
                Event::Message(text) => printed.push(text),
                event => panic!("unexpected {event:?}"),
            }
        }
        assert!(
            printed.iter().any(|line| line.trim() == expected),
            "{printed:?}"
        );
    }
    // NEXTVAL survives rollback and exposes duplicate invocations.
    assert_eq!(
        db.sql("SELECT DBEAR_DEBUG_CALLS.NEXTVAL FROM dual").sets[0].rows[0][0].as_deref(),
        Some("3")
    );
    db.sql("DROP PROCEDURE DBEAR_DEBUG_DEFAULTS");
    db.sql("DROP SEQUENCE DBEAR_DEBUG_CALLS");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn typed_in_out_and_function_return_under_different_nls() {
    use ArgumentValue::{Expression, Literal};

    let db = Fixture::new();
    // The controller and target open their own connections after the fixture.
    db.sql(
        "CREATE TRIGGER DBEAR_DEBUG_NLS AFTER LOGON ON SCHEMA BEGIN
        EXECUTE IMMEDIATE 'ALTER SESSION SET NLS_NUMERIC_CHARACTERS='',.''';
        EXECUTE IMMEDIATE 'ALTER SESSION SET NLS_DATE_FORMAT=''DD/MM/RR''';
        EXECUTE IMMEDIATE 'ALTER SESSION SET NLS_DATE_LANGUAGE=FRENCH'; END;",
    );
    db.sql(
        "CREATE FUNCTION DBEAR_DEBUG_TYPES(n IN OUT NUMBER, t IN OUT TIMESTAMP,
        f OUT BOOLEAN, c IN CHAR, d IN DATE) RETURN VARCHAR2 IS
BEGIN
 n := n*2;
 t := t + INTERVAL '1' SECOND;
 f := d = DATE '2026-03-12';
 RETURN c || '|ok';
END;",
    );
    db.sql("ALTER FUNCTION DBEAR_DEBUG_TYPES COMPILE DEBUG");
    let run = db.debug("DBEAR_DEBUG_TYPES", ObjectKind::Function);
    assert!(matches!(run.next(), Event::Ready(_)));
    run.send(Command::Start(Launch {
        arguments: vec![
            Literal("123.125".into()),
            Literal("2026-03-12 13:14:15.123456789".into()),
            Literal("X".into()),
            Expression("DATE '2026-03-12'".into()),
        ],
        ..Default::default()
    }));
    run.pause();
    run.send(Command::Continue);
    let Event::Finished(out) = run.next() else {
        panic!()
    };
    let fields: Vec<_> = out.rows[0].iter().map(Option::as_deref).collect();
    // Oracle rounds the unconstrained TIMESTAMP formal to six fractional digits.
    assert_eq!(
        fields,
        [
            Some("X|ok"),
            Some("246.25"),
            Some("2026-03-12 13:14:16.123457000"),
            Some("TRUE")
        ]
    );
    db.sql("DROP FUNCTION DBEAR_DEBUG_TYPES");
    db.sql("DROP TRIGGER DBEAR_DEBUG_NLS");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn scalar_sql_and_plsql_expressions_preserve_exact_decimal_and_date() {
    use ArgumentValue::{Expression, Literal};
    let db = Fixture::new();
    db.sql("CREATE PROCEDURE DBEAR_DEBUG_SCALAR(n IN OUT NUMBER, d IN OUT DATE, factor IN NUMBER, enabled IN BOOLEAN) IS
BEGIN
 IF enabled THEN n := n*factor; END IF;
END;");
    db.sql("ALTER PROCEDURE DBEAR_DEBUG_SCALAR COMPILE DEBUG");
    let run = db.debug("DBEAR_DEBUG_SCALAR", ObjectKind::Procedure);
    assert!(matches!(run.next(), Event::Ready(_)));
    run.send(Command::Start(Launch {
        arguments: vec![
            Literal("1.2345678901234567890123456789012345678e-3".into()),
            Literal("-0044-03-15 00:00:01".into()),
            Expression("(SELECT DECODE(1,1,-2,0) FROM sys.dual)".into()),
            Expression("'SELECT' = 'SELECT'".into()),
        ],
        ..Default::default()
    }));
    run.pause();
    run.send(Command::Continue);
    let Event::Finished(out) = run.next() else {
        panic!()
    };
    assert_eq!(
        out.rows[0],
        [
            Some("-.0024691357802469135780246913578024691356".into()),
            Some("-0044-03-15 00:00:01".into()),
        ]
    );
    db.sql("DROP PROCEDURE DBEAR_DEBUG_SCALAR");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn direct_function() {
    let db = Fixture::new();
    db.sql(
        "CREATE OR REPLACE FUNCTION DBEAR_DEBUG_CALC(x NUMBER) RETURN NUMBER IS
 v NUMBER;
BEGIN
 v := x*2;
 RETURN v;
 -- Non-executable source line.
END;",
    );
    db.sql(
        "ALTER FUNCTION DBEAR_DEBUG_CALC COMPILE DEBUG PLSQL_CODE_TYPE=INTERPRETED PLSQL_OPTIMIZE_LEVEL=1 REUSE SETTINGS",
    );
    let run = db.debug("DBEAR_DEBUG_CALC", ObjectKind::Function);
    let Event::Ready(routine) = run.next() else {
        panic!()
    };
    assert_eq!(routine.parameters.len(), 2);
    let bp = Breakpoint {
        oid: run.oid,
        line: 5,
    };
    run.send(Command::Start(Launch {
        arguments: vec![ArgumentValue::Literal("5".into())],
        rollback: true,
        ..Default::default()
    }));
    let pause = run.pause();
    assert_eq!(pause.source.oid, run.oid);
    let comment = Breakpoint {
        oid: run.oid,
        line: 6,
    };
    assert_eq!(
        pause.source.text.lines().nth(5).unwrap().trim(),
        "-- Non-executable source line."
    );
    run.send(Command::Breakpoint(comment, true));
    assert!(matches!(run.next(), Event::Breakpoint(b,false) if b == comment));
    run.send(Command::Breakpoint(bp, true));
    assert!(matches!(run.next(),Event::Breakpoint(b,true) if b==bp));
    run.send(Command::StepOver);
    let pause = run.pause();
    assert!(pause.line < 5);
    run.send(Command::Continue);
    let pause = run.pause();
    assert_eq!(pause.line, 5);
    assert!(
        pause
            .variables
            .iter()
            .any(|v| v.name == "V" && v.value.as_deref() == Some("10")),
        "{pause:?}"
    );
    run.send(Command::Breakpoint(bp, false));
    assert!(matches!(run.next(),Event::Breakpoint(b,false) if b==bp));
    run.send(Command::Continue);
    let Event::Finished(output) = run.next() else {
        panic!()
    };
    assert_eq!(output.rows[0][0].as_deref(), Some("10"));
    db.sql("DROP FUNCTION DBEAR_DEBUG_CALC");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn only_the_routines_own_commit_persists() {
    let db = Fixture::new();
    db.sql("CREATE TABLE DBEAR_DEBUG_TX_ROWS(n NUMBER)");
    db.sql(
        "CREATE PROCEDURE DBEAR_DEBUG_TX IS
BEGIN
 INSERT INTO DBEAR_DEBUG_TX_ROWS VALUES (1);
 COMMIT;
 INSERT INTO DBEAR_DEBUG_TX_ROWS VALUES (2);
 SYS.DBMS_OUTPUT.PUT_LINE('before ORA-20002');
 RAISE_APPLICATION_ERROR(-20002, 'test after commit');
END;",
    );
    db.sql("ALTER PROCEDURE DBEAR_DEBUG_TX COMPILE DEBUG");
    let run = db.debug("DBEAR_DEBUG_TX", ObjectKind::Procedure);
    assert!(matches!(run.next(), Event::Ready(_)));
    run.send(Command::Start(Launch::default()));
    run.pause();
    run.send(Command::Continue);
    let message = run
        .events
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap();
    assert!(matches!(message, Event::Message(text) if text.trim() == "before ORA-20002"));
    let error = run
        .events
        .recv_timeout(Duration::from_secs(15))
        .unwrap()
        .unwrap_err();
    assert!(error.contains("ORA-20002"), "{error}");
    let rows = &db.sql("SELECT n FROM DBEAR_DEBUG_TX_ROWS ORDER BY n").sets[0].rows;
    assert_eq!(rows, &[vec![Some("1".to_owned())]]);
    db.sql("DROP PROCEDURE DBEAR_DEBUG_TX");
    db.sql("DROP TABLE DBEAR_DEBUG_TX_ROWS PURGE");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn step_over_waits_for_slow_nested_call() {
    let db = Fixture::new();
    db.sql(
        "CREATE OR REPLACE FUNCTION DBEAR_DEBUG_DELAY RETURN NUMBER IS
 started BINARY_INTEGER := SYS.DBMS_UTILITY.GET_TIME;
BEGIN
 WHILE SYS.DBMS_UTILITY.GET_TIME - started < 220 LOOP NULL; END LOOP;
 RETURN 4;
END;",
    );
    db.sql(
        "CREATE OR REPLACE FUNCTION DBEAR_DEBUG_STEP RETURN NUMBER IS
 v NUMBER;
BEGIN
 v := DBEAR_DEBUG_DELAY();
 SYS.DBMS_OUTPUT.PUT_LINE('resumed at line 5');
 RETURN v + 1;
END;",
    );
    db.sql("ALTER FUNCTION DBEAR_DEBUG_STEP COMPILE DEBUG PLSQL_CODE_TYPE=INTERPRETED PLSQL_OPTIMIZE_LEVEL=1 REUSE SETTINGS");
    let run = db.debug("DBEAR_DEBUG_STEP", ObjectKind::Function);
    assert!(matches!(run.next(), Event::Ready(_)));
    let bp = Breakpoint {
        oid: run.oid,
        line: 4,
    };
    let after_call = Breakpoint {
        oid: run.oid,
        line: 5,
    };
    run.send(Command::Start(Launch {
        breakpoints: [bp, after_call].into(),
        ..Default::default()
    }));
    assert!(matches!(run.next(), Event::Breakpoint(b,true) if b == bp));
    assert!(matches!(run.next(), Event::Breakpoint(b,true) if b == after_call));
    if run.pause().line != bp.line {
        run.send(Command::Continue);
        assert_eq!(run.pause().line, bp.line);
    }
    run.send(Command::StepOver);
    let pause = run.pause();
    assert_eq!((pause.source.oid, pause.line), (run.oid, 5));
    assert!(
        pause
            .variables
            .iter()
            .any(|v| v.name == "V" && v.value.as_deref() == Some("4"))
    );
    run.send(Command::Continue);
    let Event::Finished(out) = run.next() else {
        panic!()
    };
    assert_eq!(out.rows[0][0].as_deref(), Some("5"));
    db.sql("DROP FUNCTION DBEAR_DEBUG_STEP");
    db.sql("DROP FUNCTION DBEAR_DEBUG_DELAY");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn procedure_nested_frames_outputs_and_abort() {
    let db = Fixture::new();
    db.sql(
        "CREATE OR REPLACE FUNCTION DBEAR_DEBUG_NESTED(n NUMBER) RETURN NUMBER IS
BEGIN
 RETURN n+5;
END;",
    );
    db.sql("ALTER FUNCTION DBEAR_DEBUG_NESTED COMPILE DEBUG");
    db.sql("CREATE OR REPLACE PROCEDURE DBEAR_DEBUG_PROC(x IN OUT NUMBER, s OUT VARCHAR2, a IN VARCHAR2) IS
 exact_n NUMBER := 12345678901234567890123456789.125; empty_n NUMBER;
BEGIN
 EXECUTE IMMEDIATE q'[ALTER SESSION SET NLS_NUMERIC_CHARACTERS=',.']';
 x := DBEAR_DEBUG_NESTED(x);
 s := a;
 SYS.DBMS_OUTPUT.PUT_LINE('hello');
END;");
    let invalid = db.debug("DBEAR_DEBUG_PROC", ObjectKind::Procedure);
    assert!(
        invalid
            .events
            .recv_timeout(Duration::from_secs(15))
            .unwrap()
            .unwrap_err()
            .contains("DEBUG")
    );
    db.sql("ALTER PROCEDURE DBEAR_DEBUG_PROC COMPILE DEBUG");
    let run = db.debug("DBEAR_DEBUG_PROC", ObjectKind::Procedure);
    let Event::Ready(routine) = run.next() else {
        panic!()
    };
    assert_eq!(routine.parameters.len(), 3);
    let bp = Breakpoint {
        oid: run.oid,
        line: 5,
    };
    let input = "a' $1 -- test".to_owned();
    let args = vec![
        ArgumentValue::Literal("7".into()),
        ArgumentValue::Literal(input.clone()),
    ];
    run.send(Command::Start(Launch {
        arguments: args.clone(),
        rollback: true,
        breakpoints: [bp].into(),
        ..Default::default()
    }));
    assert!(matches!(run.next(),Event::Breakpoint(b,true) if b==bp));
    let pause = run.pause();
    if pause.line != bp.line {
        run.send(Command::Continue);
        assert_eq!(run.pause().line, bp.line);
    }
    run.send(Command::StepInto);
    let nested = run.pause();
    assert_ne!(nested.source.oid, run.oid, "{nested:?}");
    assert_eq!(nested.stack[1].oid, run.oid);
    run.send(Command::SelectFrame(nested.stack[1].level));
    assert_eq!(run.pause().source.oid, run.oid);
    run.send(Command::Watches(
        [
            "X",
            "X * 2",
            "(EXACT_N - 0.125) * 2",
            "EMPTY_N + 1",
            "ABS(X)",
            "A * 2",
            "X / 0",
        ]
        .map(str::to_string)
        .into(),
    ));
    let inspection = run.pause();
    let value = |name| {
        inspection
            .variables
            .iter()
            .find(|v| v.name == name)
            .unwrap()
    };
    assert_eq!(value("X").value.as_deref(), Some("7"));
    assert_eq!(value("X * 2").value.as_deref(), Some("14"));
    assert_eq!(
        value("(EXACT_N - 0.125) * 2").value.as_deref(),
        Some("24691357802469135780246913578")
    );
    assert_eq!(value("EMPTY_N + 1").value, None);
    for unsupported in ["ABS(X)", "A * 2", "X / 0"] {
        assert_eq!(value(unsupported).data_type, "Indisponível");
        assert!(
            value(unsupported)
                .value
                .as_ref()
                .is_some_and(|s| !s.is_empty())
        );
    }
    run.send(Command::Continue);
    let Event::Finished(output) = run.next() else {
        panic!()
    };
    assert_eq!(output.rows[0], vec![Some("12".into()), Some(input)]);
    let run = db.debug("DBEAR_DEBUG_PROC", ObjectKind::Procedure);
    assert!(matches!(run.next(), Event::Ready(_)));
    run.send(Command::Start(Launch {
        arguments: args,
        rollback: true,
        ..Default::default()
    }));
    run.pause();
    run.send(Command::Stop);
    assert!(matches!(
        run.events.recv_timeout(Duration::from_secs(10)).unwrap().unwrap(),
        Event::Message(message) if message.contains("interrompida")
    ));
    db.sql("DROP PROCEDURE DBEAR_DEBUG_PROC");
    db.sql("DROP FUNCTION DBEAR_DEBUG_NESTED");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn package_overload_returns_cursor_preview() {
    let db = Fixture::new();
    db.sql(
        "CREATE OR REPLACE PACKAGE DBEAR_DEBUG_RESULTS IS
    PROCEDURE list_rows(p OUT SYS_REFCURSOR);
    PROCEDURE list_rows(n IN NUMBER,p OUT SYS_REFCURSOR);
    END;",
    );
    db.sql(
        "CREATE OR REPLACE PACKAGE BODY DBEAR_DEBUG_RESULTS IS
    PROCEDURE list_rows(p OUT SYS_REFCURSOR) IS
    BEGIN
        OPEN p FOR SELECT 42 n FROM dual;
    END;
    PROCEDURE list_rows(n IN NUMBER,p OUT SYS_REFCURSOR) IS
    BEGIN
        OPEN p FOR SELECT n FROM dual;
    END;
    END;",
    );
    db.sql("ALTER PACKAGE DBEAR_DEBUG_RESULTS COMPILE DEBUG BODY");
    let run = db.debug("DBEAR_DEBUG_RESULTS", ObjectKind::PackageBody);
    let Event::Ready(routine) = run.next() else {
        panic!()
    };
    assert!(
        routine
            .specification
            .unwrap()
            .to_uppercase()
            .contains("LIST_ROWS")
    );
    assert_eq!(routine.templates.len(), 2);
    let invocation = routine
        .templates
        .into_iter()
        .find(|(title, _)| !title.contains("NUMBER"))
        .unwrap()
        .1;
    run.send(Command::Start(Launch {
        invocation,
        ..Default::default()
    }));
    run.pause();
    run.send(Command::Continue);
    let Event::Finished(output) = run.next() else {
        panic!()
    };
    assert_eq!(output.columns, ["N"]);
    assert_eq!(output.rows[0][0].as_deref(), Some("42"));
    db.sql("DROP PACKAGE DBEAR_DEBUG_RESULTS");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn trigger_package_and_transaction_isolation() {
    let db = Fixture::new();
    db.sql("CREATE OR REPLACE PACKAGE DBEAR_DEBUG_PACK IS PROCEDURE go; END;");
    db.sql(
        "CREATE OR REPLACE PACKAGE BODY DBEAR_DEBUG_PACK IS
 PROCEDURE go IS
 BEGIN
  NULL;
 END;
END;",
    );
    db.sql("ALTER PACKAGE DBEAR_DEBUG_PACK COMPILE DEBUG BODY");
    let run = db.debug("DBEAR_DEBUG_PACK", ObjectKind::PackageBody);
    let Event::Ready(routine) = run.next() else {
        panic!()
    };
    assert!(!routine.invocation.unwrap().is_empty());
    run.send(Command::Start(Launch {
        invocation: "BEGIN DBEAR_DEBUG_PACK.go; END;".into(),
        rollback: true,
        ..Default::default()
    }));
    assert_eq!(run.pause().source.oid, run.oid);
    run.send(Command::Continue);
    assert!(matches!(run.next(), Event::Finished(_)));
    db.sql("DROP PACKAGE DBEAR_DEBUG_PACK");
    db.sql("CREATE TABLE DBEAR_DEBUG_TIMES (n NUMBER)");
    db.sql(
        "CREATE OR REPLACE TRIGGER DBEAR_DEBUG_TRIG BEFORE INSERT ON DBEAR_DEBUG_TIMES FOR EACH ROW
BEGIN
 :NEW.n := :NEW.n+1;
END;",
    );
    db.sql("ALTER TRIGGER DBEAR_DEBUG_TRIG COMPILE DEBUG");
    for rollback in [true, false] {
        let run = db.debug("DBEAR_DEBUG_TRIG", ObjectKind::Trigger);
        assert!(matches!(run.next(), Event::Ready(_)));
        run.send(Command::Start(Launch {
            invocation: "BEGIN INSERT INTO DBEAR_DEBUG_TIMES VALUES(3); END;".into(),
            rollback,
            ..Default::default()
        }));
        assert_eq!(run.pause().source.oid, run.oid);
        assert_eq!(
            db.sql("SELECT COUNT(*) FROM DBEAR_DEBUG_TIMES").sets[0].rows[0][0].as_deref(),
            Some("0")
        );
        run.send(Command::Continue);
        assert!(matches!(run.next(), Event::Finished(_)));
        assert_eq!(
            db.sql("SELECT NVL(SUM(n),0) FROM DBEAR_DEBUG_TIMES").sets[0].rows[0][0].as_deref(),
            Some("0")
        );
    }
    db.sql("DROP TABLE DBEAR_DEBUG_TIMES PURGE");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn source_change_exception_and_typed_null() {
    let db = Fixture::new();
    let function="CREATE OR REPLACE FUNCTION DBEAR_DEBUG_TEST(d DATE, enabled BOOLEAN, name VARCHAR2) RETURN VARCHAR2 IS
BEGIN
 IF enabled THEN RAISE_APPLICATION_ERROR(-20001, 'intentional test'); END IF;
 RETURN TO_CHAR(d,'YYYY-MM-DD')||NVL(name,'x');
END;";
    db.sql(function);
    db.sql("ALTER FUNCTION DBEAR_DEBUG_TEST COMPILE DEBUG");
    for (i, arg) in ["false", "true", "false"].iter().enumerate() {
        let run = db.debug("DBEAR_DEBUG_TEST", ObjectKind::Function);
        assert!(matches!(run.next(), Event::Ready(_)));
        if i == 0 {
            db.sql(&function.replace("x'", "y'"));
            db.sql("ALTER FUNCTION DBEAR_DEBUG_TEST COMPILE DEBUG");
        }
        run.send(Command::Start(Launch {
            arguments: vec![
                ArgumentValue::Literal("2026-03-12 13:14:15".into()),
                ArgumentValue::Literal(arg.to_string()),
                ArgumentValue::Null,
            ],
            rollback: true,
            ..Default::default()
        }));
        if i == 0 {
            assert!(
                run.events
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap_err()
                    .contains("mudou")
            );
            continue;
        }
        run.pause();
        run.send(Command::Continue);
        if i == 1 {
            assert!(
                run.events
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap()
                    .unwrap_err()
                    .contains("ORA-20001")
            );
        } else {
            let Event::Finished(output) = run.next() else {
                panic!()
            };
            assert_eq!(output.rows[0][0].as_deref(), Some("2026-03-12y"));
        }
    }
    db.sql("DROP FUNCTION DBEAR_DEBUG_TEST");
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn interrupt_during_call_and_long_value() {
    let db = Fixture::new();
    db.sql(
        "CREATE OR REPLACE FUNCTION DBEAR_DEBUG_SLOW RETURN VARCHAR2 IS
 started BINARY_INTEGER;
BEGIN
 started := SYS.DBMS_UTILITY.GET_TIME;
 WHILE SYS.DBMS_UTILITY.GET_TIME - started < 220 LOOP NULL; END LOOP;
 RETURN RPAD('x', 24000, 'x');
END;",
    );
    db.sql("ALTER FUNCTION DBEAR_DEBUG_SLOW COMPILE DEBUG");
    enum End {
        Finish,
        Stop,
        CloseTab,
    }
    for end in [End::Finish, End::Stop, End::CloseTab] {
        let mut run = db.debug("DBEAR_DEBUG_SLOW", ObjectKind::Function);
        assert!(matches!(run.next(), Event::Ready(_)));
        run.send(Command::Start(Launch {
            rollback: true,
            ..Default::default()
        }));
        run.pause();
        run.send(Command::Continue);
        if !matches!(end, End::Finish) {
            thread::sleep(Duration::from_millis(250));
            if matches!(end, End::CloseTab) {
                run.tx.take();
            } else {
                run.send(Command::Stop);
            }
            loop {
                let event = run
                    .events
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap()
                    .unwrap();
                let Event::Message(text) = event else {
                    panic!("{event:?}")
                };
                if text.contains("interrompida") {
                    break;
                }
            }
            assert!(matches!(
                run.events.recv_timeout(Duration::from_secs(10)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ));
        } else {
            let Event::Finished(output) = run.next() else {
                panic!()
            };
            assert_eq!(output.rows[0][0].as_ref().unwrap().len(), 24000);
        }
    }
    db.sql("DROP FUNCTION DBEAR_DEBUG_SLOW");
}

// Independent cooperating client on the same driver, including pre-12c servers.
enum ExternalClient {
    Oci(oracle::Connection),
    Native(oracledb::Connection),
}

impl ExternalClient {
    fn connect() -> Self {
        let p = profile();
        let address = format!("{}:{}/{}", p.host, p.port, p.database);
        let password = env::var("ORACLE_PASSWORD").unwrap();
        let timeout = Some(Duration::from_secs(18));
        if p.oracle_legacy {
            let conn = oracle::Connection::connect(&p.user, password, address).unwrap();
            if oracle::Version::client().unwrap().major() >= 18 {
                conn.set_call_timeout(timeout).unwrap();
            }
            Self::Oci(conn)
        } else {
            let config = oracledb::Config::default()
                .set_credentials(&p.user, &password)
                .set_connect_string(&address)
                .unwrap();
            let conn = oracledb::connect(config).unwrap();
            conn.set_call_timeout(timeout).unwrap();
            Self::Native(conn)
        }
    }

    fn initialize(&self) -> String {
        let sql = "DECLARE n BINARY_INTEGER; BEGIN
            :debug_id:=SYS.DBMS_DEBUG.INITIALIZE;
            n:=SYS.DBMS_DEBUG.SET_TIMEOUT(12);
            SYS.DBMS_DEBUG.SET_TIMEOUT_BEHAVIOUR(SYS.DBMS_DEBUG.NODEBUG_ON_TIMEOUT);
        END;";
        match self {
            Self::Oci(c) => c
                .execute(sql, &[&oracle::sql_type::OracleType::Varchar2(128)])
                .unwrap()
                .bind_value(1)
                .unwrap(),
            Self::Native(c) => c
                .execute(sql, &[&oracledb::DB_TYPE_VARCHAR])
                .unwrap()
                .out_bind_data()
                .get(0)
                .unwrap(),
        }
    }

    fn exec(&self, sql: &str) {
        match self {
            Self::Oci(c) => {
                c.execute(sql, &[]).unwrap();
            }
            Self::Native(c) => {
                c.execute(sql, &[]).unwrap();
            }
        }
    }

    fn count(&self, sql: &str) -> i32 {
        match self {
            Self::Oci(c) => c.query_row_as(sql, &[]).unwrap(),
            Self::Native(c) => c.query_row(sql, &[]).unwrap().get(0).unwrap(),
        }
    }
}

#[test]
#[ignore = "disposable Oracle database with DEBUG CONNECT SESSION"]
fn external_session_release_leaves_client_in_control() {
    let db = Fixture::new();
    db.sql("CREATE TABLE DBEAR_DEBUG_EXT_ROWS(n NUMBER)");
    db.sql(
        "CREATE PROCEDURE DBEAR_DEBUG_EXT_INSERT(a NUMBER) IS
BEGIN
 INSERT INTO DBEAR_DEBUG_EXT_ROWS VALUES (a);
 INSERT INTO DBEAR_DEBUG_EXT_ROWS VALUES (a+1);
END;",
    );
    db.sql("ALTER PROCEDURE DBEAR_DEBUG_EXT_INSERT COMPILE DEBUG");
    let missing = db.debug("DBEAR_DEBUG_EXT_INSERT", ObjectKind::Procedure);
    assert!(matches!(missing.next(),Event::Ready(r) if r.can_attach));
    missing.send(Command::Start(Launch {
        attach: true,
        ..Default::default()
    }));
    assert!(
        missing
            .events
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap_err()
            .contains("identificador")
    );
    for stop in [false, true] {
        // The caller is an independent client that voluntarily enables Probe,
        // supplies its Oracle-generated id and executes exactly one test block.
        let external = ExternalClient::connect();
        let id = external.initialize();
        let run = db.debug("DBEAR_DEBUG_EXT_INSERT", ObjectKind::Procedure);
        assert!(matches!(run.next(), Event::Ready(_)));
        run.send(Command::Start(Launch {
            attach: true,
            session_id: Some(id),
            rollback: !stop,
            ..Default::default()
        }));
        assert!(
            matches!(run.events.recv_timeout(Duration::from_secs(8)).unwrap().unwrap(),Event::Message(message) if message.contains("Aguardando"))
        );
        let caller = thread::spawn(move || {
            external.exec("BEGIN SYS.DBMS_DEBUG.DEBUG_ON; END;");
            external.exec(
                "BEGIN DBEAR_DEBUG_EXT_INSERT(9);
                SYS.DBMS_DEBUG.DEBUG_OFF;
            EXCEPTION WHEN OTHERS THEN SYS.DBMS_DEBUG.DEBUG_OFF; RAISE;
            END;",
            );
            external
        });
        assert_eq!(run.pause().source.oid, run.oid);
        let bp = Breakpoint {
            oid: run.oid,
            line: 4,
        };
        run.send(Command::Breakpoint(bp, true));
        assert!(matches!(run.next(), Event::Breakpoint(_, true)));
        if stop {
            run.send(Command::Stop);
        } else {
            run.send(Command::Continue);
            assert_eq!(run.pause().line, 4);
            run.send(Command::Continue);
        }
        assert!(matches!(run.next(), Event::Finished(_)));
        let external = caller.join().unwrap();
        let count = "SELECT COUNT(*) FROM DBEAR_DEBUG_EXT_ROWS";
        assert_eq!(external.count(count), 2);
        assert_eq!(db.sql(count).sets[0].rows[0][0].as_deref(), Some("0"));
        external.exec("ROLLBACK");
        external.exec("BEGIN NULL; END;");
    }
    db.sql("DROP PROCEDURE DBEAR_DEBUG_EXT_INSERT");
    db.sql("DROP TABLE DBEAR_DEBUG_EXT_ROWS PURGE");
}

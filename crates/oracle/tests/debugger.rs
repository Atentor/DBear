//! Opt-in only, for the dedicated DBEAR user of a disposable loopback PDB
//! with CREATE PROCEDURE, TABLE, TRIGGER and DEBUG CONNECT SESSION.
use database::{Engine, ObjectKind, Profile, TlsMode, debug::*};
use dbear_oracle::{Session, debug};
use std::{env, sync::mpsc, thread, time::Duration};

fn profile() -> Profile {
    assert_eq!(env::var("ORACLE_HOST").unwrap(), "127.0.0.1");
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
        DebugRun { tx, events, oid }
    }
}

struct DebugRun {
    tx: Commands,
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
    fn pause(&self) -> Pause {
        match self.next() {
            Event::Paused(p) => p,
            other => panic!("expected pause: {other:?}"),
        }
    }
    fn send(&self, c: Command) {
        self.tx.send(c).unwrap();
    }
}

#[test]
#[ignore = "disposable Oracle PDB with DEBUG CONNECT SESSION"]
fn direct_function() {
    let db = Fixture::new();
    db.sql(
        "CREATE OR REPLACE FUNCTION DBEAR_DEBUG_CALC(x NUMBER) RETURN NUMBER IS
 v NUMBER;
BEGIN
 v := x*2;
 RETURN v;
END;",
    );
    db.sql(
        "ALTER FUNCTION DBEAR_DEBUG_CALC COMPILE DEBUG PLSQL_CODE_TYPE=INTERPRETED REUSE SETTINGS",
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
        arguments: vec![Some("5".into())],
        rollback: true,
        ..Default::default()
    }));
    let pause = run.pause();
    assert_eq!(pause.source.oid, run.oid);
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
#[ignore = "disposable Oracle PDB with DEBUG CONNECT SESSION"]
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
BEGIN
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
        line: 3,
    };
    let input = Some("a' $1 -- test".into());
    let args = vec![Some("7".into()), input.clone()];
    run.send(Command::Start(Launch {
        arguments: args.clone(),
        rollback: true,
        breakpoints: [bp].into(),
        ..Default::default()
    }));
    assert!(matches!(run.next(),Event::Breakpoint(b,true) if b==bp));
    let pause = run.pause();
    if pause.line != 3 {
        run.send(Command::Continue);
        assert_eq!(run.pause().line, 3);
    }
    run.send(Command::StepInto);
    let nested = run.pause();
    assert_ne!(nested.source.oid, run.oid, "{nested:?}");
    assert_eq!(nested.stack[1].oid, run.oid);
    run.send(Command::SelectFrame(nested.stack[1].level));
    assert_eq!(run.pause().source.oid, run.oid);
    run.send(Command::Watches(vec!["X".into(), "NO_SUCH_VAR".into()]));
    assert!(
        run.pause()
            .variables
            .iter()
            .any(|v| v.name == "X" && v.value.as_deref() == Some("7"))
    );
    run.send(Command::Continue);
    let Event::Finished(output) = run.next() else {
        panic!()
    };
    assert_eq!(output.rows[0], vec![Some("12".into()), input]);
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
#[ignore = "disposable Oracle PDB with DEBUG CONNECT SESSION"]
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
            Some(if rollback { "0" } else { "4" })
        );
    }
    db.sql("DROP TABLE DBEAR_DEBUG_TIMES PURGE");
}

#[test]
#[ignore = "disposable Oracle PDB with DEBUG CONNECT SESSION"]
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
                Some("2026-03-12 13:14:15".into()),
                Some(arg.to_string()),
                None,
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
#[ignore = "disposable Oracle 18+ PDB with DEBUG CONNECT SESSION"]
fn interrupt_during_call_and_long_value() {
    let db = Fixture::new();
    db.sql(
        "CREATE OR REPLACE FUNCTION DBEAR_DEBUG_SLOW RETURN VARCHAR2 IS
BEGIN
 SYS.DBMS_SESSION.SLEEP(2);
 RETURN RPAD('x', 24000, 'x');
END;",
    );
    db.sql("ALTER FUNCTION DBEAR_DEBUG_SLOW COMPILE DEBUG");
    for stop in [false, true] {
        let run = db.debug("DBEAR_DEBUG_SLOW", ObjectKind::Function);
        assert!(matches!(run.next(), Event::Ready(_)));
        run.send(Command::Start(Launch {
            rollback: true,
            ..Default::default()
        }));
        run.pause();
        run.send(Command::Continue);
        if stop {
            thread::sleep(Duration::from_millis(250));
            run.send(Command::Stop);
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
        } else {
            let Event::Finished(output) = run.next() else {
                panic!()
            };
            assert_eq!(output.rows[0][0].as_ref().unwrap().len(), 24000);
        }
    }
    db.sql("DROP FUNCTION DBEAR_DEBUG_SLOW");
}

#[test]
#[ignore = "disposable Oracle PDB with DEBUG CONNECT SESSION"]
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
        let p = profile();
        let config = oracledb::Config::default()
            .set_credentials(&p.user, &env::var("ORACLE_PASSWORD").unwrap())
            .set_connect_string(&format!("{}:{}/{}", p.host, p.port, p.database))
            .unwrap();
        let external = oracledb::connect(config).unwrap();
        external
            .set_call_timeout(Some(Duration::from_secs(18)))
            .unwrap();
        let id: String = external
            .execute(
                "DECLARE n BINARY_INTEGER; BEGIN
            :debug_id:=SYS.DBMS_DEBUG.INITIALIZE;
            n:=SYS.DBMS_DEBUG.SET_TIMEOUT(12);
            SYS.DBMS_DEBUG.SET_TIMEOUT_BEHAVIOUR(SYS.DBMS_DEBUG.NODEBUG_ON_TIMEOUT);
        END;",
                &[&oracledb::DB_TYPE_VARCHAR],
            )
            .unwrap()
            .out_bind_data()
            .get(0)
            .unwrap();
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
            external
                .execute("BEGIN SYS.DBMS_DEBUG.DEBUG_ON; END;", &[])
                .unwrap();
            external
                .execute(
                    "BEGIN DBEAR_DEBUG_EXT_INSERT(9);
                SYS.DBMS_DEBUG.DEBUG_OFF;
            EXCEPTION WHEN OTHERS THEN SYS.DBMS_DEBUG.DEBUG_OFF; RAISE;
            END;",
                    &[],
                )
                .unwrap();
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
        assert_eq!(
            external
                .query_row(count, &[])
                .unwrap()
                .get::<i32>(0)
                .unwrap(),
            2
        );
        assert_eq!(db.sql(count).sets[0].rows[0][0].as_deref(), Some("0"));
        external.rollback().unwrap();
        external.execute("BEGIN NULL; END;", &[]).unwrap();
    }
    db.sql("DROP PROCEDURE DBEAR_DEBUG_EXT_INSERT");
    db.sql("DROP TABLE DBEAR_DEBUG_EXT_ROWS PURGE");
}

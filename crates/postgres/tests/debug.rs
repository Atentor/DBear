//! Opt in on a disposable PostgreSQL server with pldebugger 1.11+ preloaded
//! and CREATE EXTENSION pldbgapi (1.2+) already applied. Uses a private schema.
use database::{Command as Sql, Event as Response, ObjectKind, Profile, TlsMode, debug::*};
use restgo_postgres::{Session, debug::run};
use std::{env, sync::mpsc, thread, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(20);

fn profile() -> Profile {
    Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        user: env::var("PGUSER").unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        tls: match env::var("PGSSLMODE").as_deref() {
            Ok("disable") => TlsMode::Disable,
            Ok("require") => TlsMode::Require,
            _ => TlsMode::VerifyFull,
        },
        ca_file: env::var("PGSSLROOTCERT").unwrap_or_default(),
        ..Profile::default()
    }
}

struct Fixture {
    schema: String,
    sql: Session,
    ready: mpsc::Receiver<()>,
}
impl Fixture {
    fn create(name: &str, ddl: &str) -> Self {
        let (tx, ready) = mpsc::channel();
        let sql = Session::connect(profile(), env::var("PGPASSWORD").unwrap(), move || {
            let _ = tx.send(());
        });
        ready.recv_timeout(TIMEOUT).unwrap();
        assert!(matches!(sql.try_recv(), Some(Response::Connected(_))));
        let schema = format!("dbear_debug_{}_{name}", std::process::id());
        let fixture = Self { schema, sql, ready };
        fixture.execute("CREATE SCHEMA @");
        fixture.execute(ddl);
        fixture
    }
    fn send(&self, sql: &str) {
        self.sql
            .send(Sql::Execute(sql.replace('@', &self.schema)))
            .unwrap();
    }
    fn receive(&self) -> String {
        self.ready.recv_timeout(TIMEOUT).unwrap();
        match self.sql.try_recv().unwrap() {
            Response::Finished(r) => r
                .sets
                .first()
                .and_then(|s| s.rows.first())
                .and_then(|row| row.first())
                .cloned()
                .flatten()
                .unwrap_or_default(),
            event => panic!("SQL: {event:?}"),
        }
    }
    fn execute(&self, sql: &str) -> String {
        self.send(sql);
        self.receive()
    }
    fn debug(&self, signature: &str, name: &str, kind: ObjectKind) -> Driver {
        self.debug_as(
            signature,
            name,
            kind,
            profile(),
            env::var("PGPASSWORD").unwrap(),
        )
    }
    fn debug_as(
        &self,
        signature: &str,
        name: &str,
        kind: ObjectKind,
        profile: Profile,
        password: String,
    ) -> Driver {
        let oid = self
            .execute(&format!("SELECT '@.{signature}'::regprocedure::oid"))
            .parse()
            .unwrap();
        let target = Target {
            oid,
            schema: self.schema.clone(),
            name: name.to_owned(),
            kind,
        };
        let profile = Profile {
            schema: self.schema.clone(),
            ..profile
        };
        let (commands, inbox) = channel();
        let (sink, events) = mpsc::channel();
        let handle = thread::spawn(move || {
            let result = run(profile, password.into(), target, inbox, move |ev| {
                let _ = sink.send(ev);
            });
            if let Err(e) = &result {
                eprintln!("debugger: {e}");
            }
            result
        });
        Driver {
            commands,
            events,
            handle,
        }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        if !thread::panicking() {
            self.execute("DROP SCHEMA @ CASCADE");
        }
    }
}
struct Driver {
    commands: Commands,
    events: mpsc::Receiver<Event>,
    handle: thread::JoinHandle<Result<(), String>>,
}
impl Driver {
    fn next(&self) -> Event {
        loop {
            let ev = self.events.recv_timeout(TIMEOUT).unwrap();
            match ev {
                Event::Message(s) => eprintln!("{s}"),
                other => return other,
            }
        }
    }
    fn ready(&self) -> Routine {
        match self.next() {
            Event::Ready(r) => r,
            e => panic!("{e:?}"),
        }
    }
    fn paused(&self) -> Pause {
        match self.next() {
            Event::Paused(p) => p,
            e => panic!("{e:?}"),
        }
    }
    fn send(&self, c: Command) {
        self.commands.send(c).unwrap();
    }
    fn finish(self) -> Output {
        let ev = self.next();
        self.handle.join().unwrap().unwrap();
        match ev {
            Event::Finished(result) => result,
            e => panic!("{e:?}"),
        }
    }
    fn wait_external(&self) {
        assert!(self.ready().can_attach);
        self.send(Command::Start(Launch {
            attach: true,
            ..Default::default()
        }));
        let event = self.events.recv_timeout(TIMEOUT).unwrap();
        assert!(
            matches!(&event, Event::Message(s) if s.contains("Aguardando")),
            "{event:?}"
        );
    }
}

#[test]
#[ignore = "Needs a disposable PostgreSQL with pldbgapi 1.2"]
fn step_stack_variables_overload_and_breakpoints() {
    let db = Fixture::create(
        "steps",
        r#"
        CREATE FUNCTION @.double_me(a integer) RETURNS integer LANGUAGE plpgsql AS $$
BEGIN
    RETURN a*2;
END;
$$;
        CREATE FUNCTION @.calc(a text) RETURNS text LANGUAGE plpgsql AS $$BEGIN RETURN a; END;$$;
        CREATE FUNCTION @.calc(a integer) RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
    b integer;
BEGIN
    b:=a+2;
    b:=@.double_me(b);
    b:=b+1;
    RETURN b;
END;
$$;"#,
    );
    let d = db.debug("calc(integer)", "calc", ObjectKind::Function);
    let routine = d.ready();
    assert_eq!(routine.parameters[0].data_type, "integer");
    let bp = Breakpoint {
        oid: routine.source.oid,
        line: 8,
    };
    d.send(Command::Start(Launch {
        arguments: vec![ArgumentValue::Literal("10".into())],
        rollback: true,
        breakpoints: [bp].into_iter().collect(),
        ..Default::default()
    }));
    assert!(matches!(d.next(),Event::Breakpoint(p,true) if p==bp));
    let first = d.paused();
    assert_eq!(first.line, 5);
    assert!(
        first
            .variables
            .iter()
            .any(|v| v.name == "a" && v.value.as_deref() == Some("10"))
    );
    d.send(Command::StepOver);
    let second = d.paused();
    assert_eq!(second.line, 6);
    assert!(
        second
            .variables
            .iter()
            .any(|v| v.name == "b" && v.value.as_deref() == Some("12"))
    );
    d.send(Command::StepInto);
    let inner = d.paused();
    assert_eq!((inner.line, inner.stack.len()), (3, 2));
    assert!(inner.source.text.contains("RETURN a*2"));
    d.send(Command::SelectFrame(1));
    let caller = d.paused();
    assert_eq!((caller.line, caller.source.oid), (6, routine.source.oid));
    d.send(Command::SelectFrame(0));
    assert_eq!(d.paused().line, 3);
    d.send(Command::Continue);
    assert_eq!(d.paused().line, 8);
    d.send(Command::Breakpoint(bp, false));
    assert!(matches!(d.next(),Event::Breakpoint(p,false) if p==bp));
    d.send(Command::Continue);
    let result = d.finish();
    assert!(result.summary.contains("ROLLBACK"));
    assert_eq!(result.rows[0][0].as_deref(), Some("25"));
}

#[test]
#[ignore = "Needs a disposable PostgreSQL with pldbgapi 1.2"]
fn procedure_binds_out_and_transactions() {
    let db = Fixture::create(
        "call",
        r#"
        CREATE TABLE @.written(v text);
        CREATE PROCEDURE @."Add Value"(IN label text, INOUT amount integer, OUT result text)
        LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO @.written VALUES (label);
    amount := coalesce(amount,0) + 3;
    result := label;
END;
$$;"#,
    );
    let input = "first ' ; SELECT 4; --";
    for rollback in [true, false] {
        let d = db.debug(
            r#""Add Value"(text,integer)"#,
            "Add Value",
            ObjectKind::Procedure,
        );
        let routine = d.ready();
        assert_eq!(routine.parameters.len(), 3);
        assert_eq!(routine.parameters[1].mode, "INOUT");
        assert!(!routine.parameters[2].input);
        d.send(Command::Start(Launch {
            rollback,
            arguments: vec![ArgumentValue::Literal(input.into()), ArgumentValue::Null],
            ..Default::default()
        }));
        assert_eq!(d.paused().line, 3);
        d.send(Command::Continue);
        let result = d.finish();
        assert_eq!(result.columns, ["amount", "result"]);
        assert_eq!(result.rows[0], [Some("3".into()), Some(input.into())]);
        assert_eq!(
            db.execute("SELECT count(*) FROM @.written"),
            if rollback { "0" } else { "1" }
        );
    }
    assert_eq!(db.execute("SELECT v FROM @.written"), input);
}

#[test]
#[ignore = "Needs a disposable PostgreSQL with pldbgapi 1.2"]
fn cancellation_while_paused_running_and_on_close() {
    let db = Fixture::create(
        "cancel",
        r#"
        CREATE TABLE @.written(v int);
        CREATE FUNCTION @.wait_test() RETURNS integer LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO @.written VALUES (1);
    PERFORM pg_catalog.pg_sleep(30);
    RETURN 1;
END;
$$;"#,
    );
    for mode in 0..3 {
        let d = db.debug("wait_test()", "wait_test", ObjectKind::Function);
        d.ready();
        d.send(Command::Start(Launch {
            rollback: true,
            ..Default::default()
        }));
        d.paused();
        d.send(Command::StepOver);
        assert_eq!(d.paused().line, 4);
        if mode == 1 {
            d.send(Command::Continue);
            thread::sleep(Duration::from_millis(300));
        }
        if mode == 2 {
            drop(d.commands);
            d.handle.join().unwrap().unwrap();
        } else {
            d.send(Command::Stop);
            assert!(d.finish().summary.contains("ROLLBACK"));
        }
        assert_eq!(db.execute("SELECT count(*) FROM @.written"), "0");
    }
}

#[test]
#[ignore = "Needs a disposable PostgreSQL with pldbgapi 1.2 and superuser"]
fn external_trigger_release_on_stop_and_continue() {
    let db = Fixture::create(
        "listen",
        r#"
        CREATE TABLE @.written(v integer);
        CREATE FUNCTION @.update_value() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.v:=NEW.v+1;
    NEW.v:=NEW.v+2;
    RETURN NEW;
END;
$$;
        CREATE TRIGGER inc BEFORE INSERT ON @.written FOR EACH ROW EXECUTE FUNCTION @.update_value();"#,
    );
    for mode in 0..3 {
        let d = db.debug("update_value()", "update_value", ObjectKind::Function);
        d.wait_external();
        if mode != 0 {
            db.send("INSERT INTO @.written VALUES(10) RETURNING v");
            let pause = d.paused();
            assert_eq!(pause.line, 3);
            let bp = Breakpoint {
                oid: pause.source.oid,
                line: 5,
            };
            d.send(Command::Breakpoint(bp, true));
            assert!(matches!(d.next(),Event::Breakpoint(p,true) if p==bp));
            if mode == 2 {
                d.send(Command::Continue);
                assert_eq!(d.paused().line, 5);
                d.send(Command::Breakpoint(bp, false));
                assert!(matches!(d.next(),Event::Breakpoint(p,false) if p==bp));
            }
        }
        d.send(if mode == 2 {
            Command::Continue
        } else {
            Command::Stop
        });
        d.finish();
        if mode != 0 {
            assert_eq!(db.receive(), "13");
        }
        // The same external connection must be usable again, even after
        // interrupting a paused trigger with a breakpoint still enabled.
        assert_eq!(
            db.execute("INSERT INTO @.written VALUES(20) RETURNING v"),
            "23"
        );
    }
}

#[test]
#[ignore = "Needs a disposable PostgreSQL with pldbgapi 1.2 and CREATEROLE"]
fn direct_owner_with_explicit_grants() {
    let db = Fixture::create(
        "owner",
        "CREATE FUNCTION @.foo() RETURNS integer LANGUAGE plpgsql AS $$BEGIN RETURN 1; END;$$;",
    );
    let api=db.execute("SELECT quote_ident(nspname) FROM pg_extension e JOIN pg_namespace n ON n.oid=e.extnamespace WHERE e.extname='pldbgapi'");
    let pw = db.execute("SELECT gen_random_uuid()");
    let mut owner = profile();
    owner.user = format!("{}_role", db.schema);
    db.execute(&format!(
        "CREATE ROLE @_role LOGIN PASSWORD '{pw}';
        GRANT USAGE ON SCHEMA @, {api} TO @_role;
        ALTER FUNCTION @.foo() OWNER TO @_role;"
    ));
    let denied = db.debug_as(
        "foo()",
        "foo",
        ObjectKind::Function,
        owner.clone(),
        pw.clone(),
    );
    let reason = denied.handle.join().unwrap().unwrap_err();
    assert!(
        reason.contains("EXECUTE") && reason.contains("pldbg_attach_to_port"),
        "{reason}"
    );
    db.execute(&format!("GRANT EXECUTE ON FUNCTION
        {api}.pldbg_oid_debug(oid), {api}.pldbg_attach_to_port(integer),
        {api}.pldbg_wait_for_breakpoint(integer), {api}.pldbg_step_into(integer),
        {api}.pldbg_step_over(integer), {api}.pldbg_continue(integer),
        {api}.pldbg_get_source(integer,oid), {api}.pldbg_get_variables(integer),
        {api}.pldbg_get_stack(integer), {api}.pldbg_select_frame(integer,integer),
        {api}.pldbg_set_breakpoint(integer,oid,integer), {api}.pldbg_drop_breakpoint(integer,oid,integer),
        {api}.pldbg_abort_target(integer) TO @_role"));
    let d = db.debug_as("foo()", "foo", ObjectKind::Function, owner, pw);
    assert!(!d.ready().can_attach);
    d.send(Command::Start(Launch {
        rollback: true,
        ..Default::default()
    }));
    d.paused();
    d.send(Command::Continue);
    assert_eq!(d.finish().rows[0][0].as_deref(), Some("1"));
    db.execute("DROP OWNED BY @_role; DROP ROLE @_role;");
}

#[test]
#[ignore = "Needs a disposable PostgreSQL with pldbgapi 1.2"]
fn refuses_replaced_routine_and_propagates_sqlstate() {
    let db = Fixture::create(
        "errors",
        r#"
        CREATE TABLE @.written(v integer);
        CREATE FUNCTION @.business() RETURNS integer LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO @.written VALUES (9);
    RAISE EXCEPTION 'Rotina inválida';
END;
$$;
        CREATE FUNCTION @.other() RETURNS integer LANGUAGE sql AS $$SELECT 1$$;"#,
    );
    let d = db.debug("other()", "other", ObjectKind::Function);
    assert!(
        d.handle
            .join()
            .unwrap()
            .unwrap_err()
            .contains("LANGUAGE plpgsql")
    );
    let d = db.debug("business()", "business", ObjectKind::Function);
    d.ready();
    d.send(Command::Start(Launch {
        rollback: true,
        ..Default::default()
    }));
    d.paused();
    d.send(Command::Continue);
    let e = d.handle.join().unwrap().unwrap_err();
    assert!(
        e.contains("P0001") && e.contains("Rotina inválida") && e.contains("ROLLBACK"),
        "{e}"
    );
    let d = db.debug("business()", "business", ObjectKind::Function);
    d.ready();
    db.execute("CREATE OR REPLACE FUNCTION @.business() RETURNS integer LANGUAGE plpgsql AS $$BEGIN INSERT INTO @.written VALUES(1);RETURN 2;END;$$");
    d.send(Command::Start(Launch::default()));
    assert!(d.handle.join().unwrap().unwrap_err().contains("mudou"));
    assert_eq!(db.execute("SELECT COUNT(*) FROM @.written"), "0");
}

#[test]
#[ignore = "Needs a disposable PostgreSQL with pldbgapi 1.2"]
fn stop_during_initializer_and_before_launch() {
    let db = Fixture::create(
        "initialize",
        r#"
        CREATE FUNCTION @.slow_init() RETURNS integer LANGUAGE plpgsql AS $$
DECLARE
    x integer := (SELECT 1 FROM pg_sleep(30));
BEGIN
    RETURN x;
END;
$$;"#,
    );
    let d = db.debug("slow_init()", "slow_init", ObjectKind::Function);
    d.ready();
    d.send(Command::Stop);
    d.handle.join().unwrap().unwrap();

    let d = db.debug("slow_init()", "slow_init", ObjectKind::Function);
    d.ready();
    d.send(Command::Start(Launch {
        rollback: true,
        ..Default::default()
    }));
    let active = "SELECT count(*) FROM pg_stat_activity WHERE application_name='DBear - Alvo'
                  AND query LIKE '%@%slow_init%' AND wait_event='PgSleep'";
    for _ in 0..40 {
        if db.execute(active) == "1" {
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(db.execute(active), "1");
    let start = std::time::Instant::now();
    d.send(Command::Stop);
    assert!(d.finish().summary.contains("ROLLBACK"));
    assert!(start.elapsed() < Duration::from_secs(8));
    assert_eq!(db.execute(active), "0");
}

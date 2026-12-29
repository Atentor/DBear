use super::*;
use crate::{
    model::{Dialog, recovery::Workspace},
    provider::Session,
};
use database::{ObjectKind, TlsMode};
use settings::{Settings, WorkspaceFile};
use std::env;

fn target() -> Target {
    Target {
        name: "desconto".into(),
        schema: "loja".into(),
        oid: 43,
        kind: ObjectKind::Function,
    }
}

fn routine() -> Routine {
    Routine {
        source: Source {
            oid: 43,
            title: "loja.desconto(numeric)".into(),
            text: "BEGIN\n  RETURN valor * 0.10;\nEND;".into(),
        },
        parameters: vec![Parameter {
            input: true,
            name: "valor".into(),
            ..Default::default()
        }],
        invocation: Some(String::new()),
        can_attach: true,
        ..Default::default()
    }
}

fn launch(profile: Profile) -> App {
    App::new(
        &Context::default(),
        Ok(Settings {
            profiles: vec![profile],
            ..Default::default()
        }),
    )
}

fn debug(app: &mut App) -> &mut Debugger {
    app.tab_mut().unwrap().debugger.as_deref_mut().unwrap()
}

#[test]
fn debug_test_uses_typed_arguments_and_checks_the_result_without_reexecuting() {
    let mut app = launch(Profile::default());
    app.open_debug_test(0, target());
    app.open_debug_test(0, target());
    assert_eq!(app.tabs.len(), 1);
    let test_tab = app.active;
    app.open_debugger(0, target());
    assert_eq!(app.tabs.len(), 2);
    assert!(debug(&mut app).test.is_none());
    app.activate(test_tab);

    let (worker, mut commands) = worker::Worker::fixture();
    let d = debug(&mut app);
    d.worker = Some(worker);
    d.prepare(routine());
    let test = d.test.as_mut().unwrap();
    test.check_result = true;
    test.expected.push_str("2.00");
    d.arguments[0].value = "20".into();
    d.toggle_breakpoint(2);
    assert!(commands.try_recv().is_err());
    d.primary();
    let Command::Start(launch) = commands.try_recv().unwrap() else {
        panic!("O caso de teste precisa usar a chamada normal do depurador");
    };
    assert_eq!(launch.arguments, [ArgumentValue::Literal("20".into())]);
    assert_eq!(
        launch.breakpoints,
        BTreeSet::from([Breakpoint { oid: 43, line: 2 }])
    );
    assert!(launch.rollback);
    d.receive(Event::Finished(Output {
        columns: vec!["resultado".into()],
        rows: vec![vec![Some("2.00".into())]],
        ..Default::default()
    }));
    assert!(matches!(d.test_result, Some(TestResult::Match)));

    d.worker = None;
    assert!(matches!(commands.try_recv(), Ok(Command::Stop)));
    d.primary();
    assert_eq!(d.state, State::Loading);
    assert!(d.test_result.is_none());
    let (worker, mut commands) = worker::Worker::fixture();
    d.worker = Some(worker);
    d.prepare(routine());
    assert_eq!(d.arguments[0].value, "20");
    assert_eq!(d.test.as_ref().unwrap().expected.as_str(), "2.00");
    assert_eq!(d.state, State::Ready);
    assert!(commands.try_recv().is_err());
}

#[test]
fn debug_test_distinguishes_null_empty_text_and_missing_rows() {
    let mut test = TestCase {
        check_result: true,
        expected_null: true,
        ..Default::default()
    };
    assert!(matches!(
        test.result(&Output::default()),
        Some(TestResult::Missing)
    ));
    let mut output = Output {
        rows: vec![vec![None]],
        ..Default::default()
    };
    assert!(matches!(test.result(&output), Some(TestResult::Match)));
    output.rows[0][0] = Some(String::new());
    assert!(matches!(test.result(&output), Some(TestResult::Mismatch)));
    test.expected_null = false;
    assert!(matches!(test.result(&output), Some(TestResult::Match)));
}

#[test]
fn test_and_debug_tabs_keep_independent_inputs_and_preserve_saved_points() {
    let mut app = launch(Profile::default());
    let points = app.connections[0].points.clone();
    app.open_debug_test(0, target());
    let test_tab = app.active;
    let d = debug(&mut app);
    d.points = points.clone();
    d.prepare(routine());
    d.arguments[0].value = "20".into();

    app.open_debugger(0, target());
    let d = debug(&mut app);
    d.points = points.clone();
    d.prepare(routine());
    assert!(d.arguments[0].value.is_empty());
    d.toggle_breakpoint(2);
    app.activate(test_tab);
    debug(&mut app).toggle_breakpoint(3);
    assert_eq!(points.borrow()[0].lines, BTreeSet::from([2, 3]));
    debug(&mut app).toggle_breakpoint(3);
    assert_eq!(points.borrow()[0].lines, BTreeSet::from([2]));
}

#[test]
fn external_oracle_needs_a_private_id_and_never_sends_the_direct_block() {
    let mut d = Debugger::new(
        target(),
        &Profile {
            engine: Engine::Oracle,
            ..Default::default()
        },
    );
    let (worker, mut commands) = worker::Worker::fixture();
    d.worker = Some(worker);
    let mut metadata = routine();
    metadata.invocation = Some("BEGIN chamar; END;".into());
    d.prepare(metadata);
    d.attach = true;
    d.primary();
    assert!(!d.confirm && commands.try_recv().is_err());
    d.session_id.push_str("private-id");
    d.primary();
    assert!(d.confirm && commands.try_recv().is_err());
    d.start();
    let Command::Start(launch) = commands.try_recv().unwrap() else {
        panic!()
    };
    assert!(launch.attach && !launch.rollback);
    assert!(launch.arguments.is_empty() && launch.invocation.is_empty());
    assert_eq!(launch.session_id.as_deref(), Some("private-id"));
    assert!(!format!("{launch:?}").contains("private-id"));
    assert!(d.session_id.is_empty());
}

#[test]
fn oracle_sends_each_input_mode_and_leaves_output_parameters_to_the_adapter() {
    let mut d = Debugger::new(
        target(),
        &Profile {
            engine: Engine::Oracle,
            ..Default::default()
        },
    );
    let (worker, mut commands) = worker::Worker::fixture();
    d.worker = Some(worker);
    let mut metadata = routine();
    metadata.parameters = [
        ("EMPRESA", true, true),
        ("TOTAL", false, false),
        ("FILIAL", true, true),
        ("DATA_REF", true, true),
        ("UF", true, false),
    ]
    .map(|(name, input, defaulted)| Parameter {
        name: name.into(),
        input,
        defaulted,
        ..Default::default()
    })
    .into();
    d.prepare(metadata);
    assert_eq!(d.arguments.len(), 4);
    assert_eq!(d.arguments[0].mode, ArgumentMode::Default);
    assert_eq!(d.arguments[3].mode, ArgumentMode::Literal);
    d.arguments[1].mode = ArgumentMode::Null;
    d.arguments[2].mode = ArgumentMode::Expression;
    d.arguments[2].value = "SYSDATE".into();
    d.arguments[3].value = "PR".into();
    d.primary();
    assert!(d.confirm);
    d.start();
    let Command::Start(launch) = commands.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        launch.arguments,
        [
            ArgumentValue::Default,
            ArgumentValue::Null,
            ArgumentValue::Expression("SYSDATE".into()),
            ArgumentValue::Literal("PR".into()),
        ]
    );
    assert!(launch.rollback);
    d.primary();
    d.start();
    assert!(commands.try_recv().is_err());
}

#[test]
fn production_external_and_committing_calls_require_confirmation_and_never_repeat() {
    for (production, attach, rollback) in [
        (true, false, true),
        (false, true, true),
        (false, false, false),
    ] {
        let mut d = Debugger::new(
            target(),
            &Profile {
                production,
                ..Default::default()
            },
        );
        let (worker, mut commands) = worker::Worker::fixture();
        d.worker = Some(worker);
        d.receive(Event::Ready(routine()));
        d.arguments[0].value = "10".into();
        d.arguments[0].mode = ArgumentMode::Null;
        d.attach = attach;
        d.rollback = rollback;
        d.toggle_breakpoint(2);
        d.primary();
        assert!(d.confirm);
        d.primary();
        assert!(commands.try_recv().is_err());
        d.start();
        let Command::Start(launch) = commands.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            launch.arguments,
            if attach {
                vec![]
            } else {
                vec![ArgumentValue::Null]
            }
        );
        assert_eq!(launch.rollback, !attach && rollback);
        assert_eq!(launch.attach, attach);
        assert_eq!(launch.breakpoints.len(), 1);
        d.primary();
        assert!(commands.try_recv().is_err());
        d.stop();
        d.stop();
        assert!(matches!(commands.try_recv(), Ok(Command::Stop)));
        d.receive(Event::Paused(Pause::default()));
        assert_eq!(d.state, State::Stopping);
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn workspace_restores_only_validated_breakpoint_lines_and_never_the_debugger() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("debug.dat"));
    let profile = Profile {
        name: "Teste".into(),
        database: "loja".into(),
        ..Default::default()
    };
    let mut app = launch(profile.clone());
    app.resume_workspace(Workspace::open(file.clone()));
    app.open_debugger(0, target());
    assert!(!app.tab().unwrap().sql_tab());
    app.open_debugger(0, target());
    assert_eq!(app.tabs.len(), 1);
    let points = app.connections[0].points.clone();
    let d = debug(&mut app);
    d.points = points;
    d.prepare(routine());
    d.arguments[0].value = "segredo-entrada".into();
    d.message("segredo-mensagem".into());
    d.watch("segredo-variavel".into(), true);
    d.toggle_breakpoint(0);
    d.toggle_breakpoint(2);
    d.toggle_breakpoint(100);
    app.flush_workspace().unwrap();
    let raw = String::from_utf8(file.read().unwrap().unwrap()).unwrap();
    assert!(!raw.contains("segredo") && !raw.contains("RETURN"));
    drop(app);
    let mut app = launch(profile.clone());
    app.resume_workspace(Workspace::open(file.clone()));
    assert!(app.tabs.is_empty() && app.connections[0].connecting.is_none());
    let mut d = Debugger::new(target(), &profile);
    d.points = app.connections[0].points.clone();
    d.prepare(routine());
    assert_eq!(
        d.breakpoints,
        BTreeSet::from([Breakpoint { oid: 43, line: 2 }])
    );
    let mut changed = routine();
    changed.source.text.insert(0, '\n');
    d.prepare(changed);
    assert!(d.breakpoints.is_empty() && d.points.borrow().is_empty());
    assert!(d.messages.last().unwrap().contains("mudou"));
    drop(app);
    let mut app = launch(Profile {
        database: "outra".into(),
        ..profile
    });
    app.resume_workspace(Workspace::open(file));
    assert!(app.connections[0].points.borrow().is_empty());
}

#[test]
fn disconnect_ignores_queued_events_and_exit_reports_a_lost_worker() {
    let mut app = launch(Profile::default());
    app.open_debugger(0, target());
    let (worker, mut commands) = worker::Worker::fixture();
    let d = debug(&mut app);
    d.worker = Some(worker);
    d.prepare(routine());
    d.primary();
    assert!(matches!(commands.try_recv(), Ok(Command::Start(_))));
    d.disconnect();
    assert!(matches!(commands.try_recv(), Ok(Command::Stop)));
    d.receive(Event::Message("segredo".into()));
    d.receive(Event::Finished(Output {
        summary: "segredo".into(),
        ..Default::default()
    }));
    assert!(d.output.is_none() && d.messages.is_empty());
    assert!(d.arguments.is_empty() && d.source.text.is_empty());
    assert!(app.stop_debuggers_for_exit().is_err());
    assert!(matches!(app.stop_debuggers_for_exit(), Ok(true)));
}

#[test]
fn a_paused_tab_owns_its_controls_and_closes_only_after_stop() {
    let mut app = launch(Profile::default());
    app.open_debugger(0, target());
    let tab = app.active.unwrap();
    let (worker, mut commands) = worker::Worker::fixture();
    let d = debug(&mut app);
    d.worker = Some(worker);
    d.prepare(routine());
    let pause = Pause {
        source: d.source.clone(),
        line: 2,
        ..Default::default()
    };
    d.receive(Event::Paused(pause.clone()));
    d.toggle_breakpoint(2);
    assert_eq!(d.state, State::Busy);
    assert!(d.breakpoints.is_empty());
    let Command::Breakpoint(point, true) = commands.try_recv().unwrap() else {
        panic!()
    };
    d.receive(Event::Breakpoint(point, true));
    d.command(Command::StepInto);
    d.command(Command::StepOver);
    assert!(matches!(commands.try_recv(), Ok(Command::StepInto)));
    assert!(commands.try_recv().is_err());
    d.receive(Event::Paused(pause));
    assert!(!app.tab().unwrap().running());
    app.execute(false);
    assert!(app.history.is_empty() && app.dialog.is_none());
    app.close_tab(tab, false);
    assert!(matches!(app.dialog.take(), Some(Dialog::StopDebug(id)) if id==tab));
    app.close_tab(tab, true);
    assert!(matches!(commands.try_recv(), Ok(Command::Stop)));
    assert!(app.tab().unwrap().debug_active());
    app.poll_debuggers();
    assert!(app.tabs.is_empty());
    assert!(app.notice.is_some());
}

fn wait(app: &mut App, ready: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        assert!(app.notice.is_none(), "{:?}", app.notice);
        if let Some(debug) = app.tab().and_then(|t| t.debugger.as_ref()) {
            assert_ne!(debug.state, State::Failed, "{:?}", debug.error);
        }
        if ready(app) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "O servidor não respondeu."
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn sql(app: &mut App, sql: String) -> Option<String> {
    app.new_tab(None, sql, Some(0));
    app.execute(false);
    if let Some(Dialog::ConfirmWrite {
        tab,
        connection,
        sql,
        script,
        ..
    }) = app.dialog.take()
    {
        assert!(
            sql.starts_with("DROP FUNCTION public.dbear_test_debugger_")
                || sql.starts_with("CREATE PROCEDURE DBEAR_DESKTOP_")
                || sql.starts_with("ALTER PROCEDURE DBEAR_DESKTOP_")
                || sql.starts_with("DROP PROCEDURE DBEAR_DESKTOP_")
        );
        app.execute_checked(script, Some((tab, connection, &sql)));
    }
    wait(app, |a| !a.tab().unwrap().running());
    match &app.tab().unwrap().output {
        crate::model::Output::Finished(result) => result
            .sets
            .first()
            .and_then(|s| s.rows.first())
            .and_then(|r| r.first())
            .cloned()
            .flatten(),
        crate::model::Output::Error(e) => panic!("{e}"),
        _ => panic!("Consulta não concluída"),
    }
}

#[test]
#[ignore = "PostgreSQL de teste em loopback com pldbgapi 1.2 e PG*"]
fn postgres_debugger_desktop_roundtrip() {
    let var = |name| env::var(name).unwrap();
    assert_eq!(var("PGHOST"), "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    let profile = Profile {
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        name: "Homologação".into(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let mut app = launch(profile.clone());
    app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));
    wait(&mut app, |a| a.connections[0].live.is_some());
    let name = format!("dbear_test_debugger_{}", std::process::id());
    sql(
        &mut app,
        format!(
            "CREATE FUNCTION public.{name}(valor integer) RETURNS integer LANGUAGE plpgsql AS $$
DECLARE total integer;
BEGIN
  total := valor * 2;
  total := total + 1;
  RETURN total;
END;
$$"
        ),
    );
    let oid = sql(
        &mut app,
        format!("SELECT 'public.{name}(integer)'::regprocedure::oid"),
    )
    .unwrap()
    .parse()
    .unwrap();
    let ctx = app.ctx.clone();
    app.open_debug_test(
        0,
        Target {
            name: name.clone(),
            oid,
            schema: "public".into(),
            kind: ObjectKind::Function,
        },
    );
    let tab = app.active;
    let at = |state| {
        move |app: &App| {
            app.tab()
                .unwrap()
                .debugger
                .as_ref()
                .is_some_and(|d| d.state == state)
        }
    };
    wait(&mut app, at(State::Ready));
    let d = debug(&mut app);
    d.arguments[0].value = "12".into();
    let test = d.test.as_mut().unwrap();
    test.check_result = true;
    test.expected.push_str("25");
    d.toggle_breakpoint(6);
    d.primary();
    wait(&mut app, at(State::Paused));
    assert_eq!(debug(&mut app).paused.as_ref().unwrap().line, 4);
    for size in [egui::vec2(1280., 820.), egui::vec2(800., 550.)] {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Default::default(), size)),
                ..Default::default()
            },
            |ui| app.shell(ui),
        )
        .drop_without_applying_deltas();
    }
    assert_eq!(sql(&mut app, "SELECT 42".into()).as_deref(), Some("42"));
    app.activate(tab);
    debug(&mut app).command(Command::StepOver);
    wait(&mut app, at(State::Paused));
    assert_eq!(debug(&mut app).paused.as_ref().unwrap().line, 5);
    debug(&mut app).primary();
    wait(&mut app, at(State::Paused));
    let pause = debug(&mut app).paused.as_ref().unwrap();
    assert_eq!(pause.line, 6);
    assert!(
        pause
            .variables
            .iter()
            .any(|v| v.name == "total" && v.value.as_deref() == Some("25"))
    );
    debug(&mut app).primary();
    wait(&mut app, at(State::Finished));
    assert!(matches!(
        debug(&mut app).test_result,
        Some(TestResult::Match)
    ));
    assert_eq!(
        debug(&mut app).output.as_ref().unwrap().rows[0][0].as_deref(),
        Some("25")
    );
    sql(&mut app, format!("DROP FUNCTION public.{name}(integer)"));
}

#[test]
#[ignore = "Oracle local de teste com DEBUG CONNECT SESSION e ORACLE_*"]
fn oracle_debugger_desktop_roundtrip() {
    let var = |name| env::var(name).unwrap();
    assert_eq!(var("ORACLE_HOST"), "127.0.0.1");
    assert_eq!(var("ORACLE_USER"), "DBEAR");
    let client = env::var("DBEAR_TEST_OCI").ok();
    let profile = Profile {
        engine: Engine::Oracle,
        host: var("ORACLE_HOST"),
        port: var("ORACLE_PORT").parse().unwrap(),
        name: "Homologação".into(),
        database: var("ORACLE_SERVICE"),
        user: var("ORACLE_USER"),
        oracle_legacy: client.is_some(),
        oracle_client_dir: client.unwrap_or_default(),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let mut app = launch(profile.clone());
    app.connections[0].connecting = Some(Session::connect(profile, var("ORACLE_PASSWORD"), || {}));
    wait(&mut app, |a| a.connections[0].live.is_some());
    let name = format!("DBEAR_DESKTOP_{}", std::process::id());
    sql(
        &mut app,
        format!(
            "CREATE PROCEDURE {name}(n IN NUMBER, total OUT NUMBER) IS
BEGIN
  total := n * 3;
  total := total + 2;
END;"
        ),
    );
    sql(
        &mut app,
        format!(
            "ALTER PROCEDURE {name} COMPILE DEBUG PLSQL_CODE_TYPE=INTERPRETED PLSQL_OPTIMIZE_LEVEL=1 REUSE SETTINGS"
        ),
    );
    let oid = sql(
        &mut app,
        format!("SELECT object_id FROM user_objects WHERE object_name='{name}'"),
    )
    .unwrap()
    .parse()
    .unwrap();
    app.open_debug_test(
        0,
        Target {
            name: name.clone(),
            oid,
            schema: "DBEAR".into(),
            kind: ObjectKind::Procedure,
        },
    );
    let at = |state| {
        move |app: &App| {
            app.tab()
                .unwrap()
                .debugger
                .as_ref()
                .is_some_and(|d| d.state == state)
        }
    };
    wait(&mut app, at(State::Ready));
    let d = debug(&mut app);
    assert_eq!(d.arguments.len(), 1);
    d.arguments[0].value = "12".into();
    let test = d.test.as_mut().unwrap();
    test.check_result = true;
    test.expected.push_str("38");
    d.toggle_breakpoint(4);
    d.primary();
    assert!(d.confirm);
    d.start();
    wait(&mut app, at(State::Paused));
    let d = debug(&mut app);
    d.watch("TOTAL".into(), true);
    wait(&mut app, at(State::Paused));
    if debug(&mut app).paused.as_ref().unwrap().line != 4 {
        debug(&mut app).primary();
        wait(&mut app, at(State::Paused));
    }
    let pause = debug(&mut app).paused.as_ref().unwrap();
    assert_eq!(pause.line, 4);
    assert!(
        pause
            .variables
            .iter()
            .any(|v| v.name == "TOTAL" && v.value.as_deref() == Some("36"))
    );
    debug(&mut app).primary();
    wait(&mut app, at(State::Finished));
    assert!(matches!(
        debug(&mut app).test_result,
        Some(TestResult::Match)
    ));
    assert_eq!(
        debug(&mut app).output.as_ref().unwrap().rows[0][0].as_deref(),
        Some("38")
    );
    sql(&mut app, format!("DROP PROCEDURE {name}"));
}

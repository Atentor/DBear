use super::*;
use database::{Engine, TlsMode};
use std::env;

fn frame(app: &mut App, ctx: &egui::Context) {
    for (width, height) in [(1280., 820.), (800., 550.)] {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Default::default(),
                    egui::vec2(width, height),
                )),
                ..Default::default()
            },
            |ui| app.shell(ui),
        )
        .drop_without_applying_deltas();
    }
}

fn wait(app: &mut App) {
    let start = Instant::now();
    loop {
        app.poll();
        assert!(app.notice.is_none(), "{:?}", app.notice);
        assert!(
            app.connections
                .iter()
                .all(|c| c.live.is_some() || c.connecting.is_some())
        );
        if app
            .connections
            .iter()
            .all(|c| c.live.as_ref().is_some_and(|l| !l.busy() && !l.loading))
            && app.tabs.iter().all(|t| !t.running())
        {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(75));
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn result(tab: &Tab) -> &QueryResult {
    match &tab.output {
        Output::Finished(result) => result,
        Output::Error(err) => panic!("{err}"),
        _ => panic!("Missing SQL result"),
    }
}

#[test]
fn editor_preview_is_read_only_until_completion_and_does_not_survive_cancellation() {
    use std::{cell::RefCell, collections::VecDeque, rc::Rc};

    #[derive(Clone, Default)]
    struct Worker {
        commands: Rc<RefCell<VecDeque<Command>>>,
        replies: Rc<RefCell<VecDeque<Event>>>,
    }
    impl database::DatabaseSession for Worker {
        fn send(&self, command: Command) -> Result<(), String> {
            self.commands.borrow_mut().push_back(command);
            Ok(())
        }
        fn send_with_autocommit(&self, command: Command, _: bool) -> Result<(), String> {
            self.send(command)
        }
        fn try_recv(&self) -> Option<Event> {
            self.replies.borrow_mut().pop_front()
        }
        fn cancel(&self) {}
    }
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![Profile::default()],
            ..Default::default()
        }),
    );
    app.sidebar = false;
    app.connections[0].connecting = Some(Session::with_catalog(Catalog::default()));
    app.poll();
    let worker = Worker::default();
    app.connections[0].live.as_mut().unwrap().session =
        Session::fixture(Engine::PostgreSql, worker.clone());
    let next = || worker.commands.borrow_mut().pop_front().unwrap();
    let reply = |event| worker.replies.borrow_mut().push_back(event);
    let preview_cleared = |app: &App| {
        let progress = app.tab().unwrap().query_progress.as_ref().unwrap();
        progress.preview().is_none()
    };
    let page = || database::ResultSet {
        columns: vec!["id".into()],
        rows: vec![vec![Some("42".into())]],
        ..Default::default()
    };
    app.new_tab(None, "SELECT 42".into(), Some(0));
    app.tab_mut().unwrap().refresh_after_success = true;
    app.execute(false);
    let Command::Interactive {
        delivery,
        script: false,
        ..
    } = next()
    else {
        panic!("expected a single editor query")
    };
    delivery.preview(&page());
    app.poll();
    frame(&mut app, &ctx);
    let tab = app.tab().unwrap();
    assert!(matches!(tab.output, Output::Running(_)));
    assert!(!tab.grid.dirty());
    let progress = tab.query_progress.as_ref().unwrap();
    assert_eq!(progress.preview().unwrap().rows, page().rows);
    let details = progress.details(Duration::ZERO);
    assert!(details.contains("Primeiro desenho") && !details.contains("SELECT 42"));
    reply(Event::Finished(QueryResult {
        sets: vec![page()],
        read_query: true,
        grid: Some(Err("Somente leitura".into())),
        ..Default::default()
    }));
    app.poll();
    assert!(matches!(next(), Command::CheckTransaction));
    let tab = app.tab().unwrap();
    assert!(result(tab).grid.is_some());
    let progress = tab.query_progress.as_ref().unwrap();
    assert!(progress.preview().is_none());
    assert!(!progress.details(Duration::ZERO).contains("Sessão livre"));
    reply(Event::TransactionOpen(false));
    app.poll();
    let progress = app.tab().unwrap().query_progress.as_ref().unwrap();
    assert!(progress.details(Duration::ZERO).contains("Sessão livre"));

    app.execute(true);
    let Command::Interactive {
        delivery,
        script: true,
        ..
    } = next()
    else {
        panic!("expected an editor script")
    };
    delivery.preview(&page());
    app.poll();
    app.cancel();
    assert!(preview_cleared(&app));
    reply(Event::Error("Cancelado".into()));
    app.poll();
    assert!(app.tab().unwrap().query_progress.is_none());
    assert!(matches!(next(), Command::CheckTransaction));
    app.execute(false);
    assert!(matches!(app.tab().unwrap().output, Output::Waiting { .. }));
    reply(Event::TransactionOpen(false));
    app.poll();
    let Command::Interactive { delivery, .. } = next() else {
        panic!("expected the queued editor query")
    };
    app.cancel();
    delivery.preview(&page());
    app.poll();
    assert!(preview_cleared(&app));
    reply(Event::Disconnected("Conexão encerrada".into()));
    app.poll();
    assert!(app.tab().unwrap().query_progress.is_none());
    assert!(matches!(app.tab().unwrap().output, Output::Error(_)));
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_restored_definition_tab_keeps_select_cursor_without_reloading_catalog() {
    let var = |k| env::var(k).unwrap();
    assert_eq!(var("PGHOST"), "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    let profile = Profile {
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let file = settings::WorkspaceFile::at(dir.path().join("workspace.dat"));
    let launch = || {
        let mut app = App::new(
            &egui::Context::default(),
            Ok(Settings {
                profiles: vec![profile.clone()],
                ..Default::default()
            }),
        );
        app.resume_workspace(recovery::Workspace::open(file.clone()));
        app
    };
    let count = database::QUERY_BATCH_SIZE + 50;
    let mut app = launch();
    app.sidebar = false;
    app.new_tab(None, format!("SELECT generate_series(1, {count})"), Some(0));
    app.tab_mut().unwrap().refresh_after_success = true;
    app.flush_workspace().unwrap();
    drop(app);

    let mut app = launch();
    assert!(app.tab().unwrap().refresh_after_success);
    assert!(app.tab().unwrap().query_progress.is_none());
    app.connections[0].connecting =
        Some(Session::connect(profile.clone(), var("PGPASSWORD"), || {}));
    app.execute(false);
    assert!(matches!(app.tab().unwrap().output, Output::Waiting { .. }));
    wait(&mut app);
    let first = result(app.tab().unwrap());
    assert!(first.read_query && first.cursor.is_some());
    assert_eq!(first.sets[0].rows.len(), database::QUERY_BATCH_SIZE);
    app.tab_mut().unwrap().fetch = Some(Fetch::Next);
    wait(&mut app);
    let full = result(app.tab().unwrap());
    assert_eq!(full.sets[0].rows.len(), count);
    assert!(full.cursor.is_none() && !full.truncated);

    app.tab_mut().unwrap().editor = SqlEditor::new("SELECT 42");
    for script in [false, true] {
        app.execute(script);
        wait(&mut app);
        let tab = app.tab().unwrap();
        assert!(tab.refresh_after_success && result(tab).read_query);
        assert_eq!(result(tab).sets[0].rows[0][0].as_deref(), Some("42"));
        let live = app.connections[0].live.as_ref().unwrap();
        assert!(!live.catalog.loaded(&CatalogScope::Full));
    }
    // The same restored editor must still refresh after an actual DDL.
    app.tab_mut().unwrap().editor = SqlEditor::new("CREATE TEMP TABLE dbear_refresh_test(id int)");
    app.execute(false);
    wait(&mut app);
    assert!(!result(app.tab().unwrap()).read_query);
    assert!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .catalog
            .loaded(&CatalogScope::Full)
    );
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_object_scripts_apply_inside_the_inspector() {
    use database::ObjectKind;
    use explorer::{Action, Target};

    let var = |key| env::var(key).unwrap();
    let profile = Profile {
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    use super::pg_test_schema as support;
    let schema = format!("dbear_script_{}", std::process::id());
    let _namespace = support::TestSchema::create(&profile, var("PGPASSWORD"), &schema);
    let profile = Profile {
        schema: schema.clone(),
        ..profile
    };
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));

    // The definitions are visible only in this editor session and roll back on disconnect.
    app.new_tab(None, format!(
        "BEGIN;
         CREATE FUNCTION {schema}.calcular(valor text) RETURNS integer LANGUAGE sql AS 'SELECT length(valor)';
         CREATE FUNCTION {schema}.calcular(valor integer) RETURNS integer LANGUAGE sql AS 'SELECT valor + 42';
         CREATE PROCEDURE {schema}.incrementar(INOUT valor integer) LANGUAGE sql BEGIN ATOMIC SELECT valor + 1; END;
         CREATE VIEW {schema}.v_resultado WITH (security_barrier = true) AS SELECT 10 AS valor;"
    ), Some(0));
    app.execute(true);
    wait(&mut app);
    result(app.tab().unwrap());
    let history = app.history.len();
    app.refresh(0);
    wait(&mut app);
    let catalog = &app.connections[0].live.as_ref().unwrap().catalog;
    let metadata = catalog.schemas.iter().find(|s| s.name == schema).unwrap();
    let [text_function, integer_function, procedure, view] = [
        ("calcular(valor text)", ObjectKind::Function),
        ("calcular(valor integer)", ObjectKind::Function),
        ("incrementar(INOUT valor integer)", ObjectKind::Procedure),
        ("v_resultado", ObjectKind::View),
    ]
    .map(|(signature, kind)| {
        let object = metadata
            .objects
            .iter()
            .find(|obj| obj.name == signature && obj.kind == kind)
            .unwrap();
        let Some(Action::Inspect { spec, .. }) =
            Target::Object(&metadata.name, object).open(catalog)
        else {
            panic!("Função sem propriedades")
        };
        spec
    });
    app.object_action(
        &ctx,
        0,
        Action::Inspect {
            spec: text_function.clone(),
            page: Some("Geral"),
        },
    );
    wait(&mut app);
    assert_eq!(
        app.tab().unwrap().object.as_ref().unwrap().page_label(),
        "Geral"
    );
    app.sidebar = false;
    let first = app.active.unwrap();
    let tabs = app.tabs.len();
    click_label(&mut app, "Script");
    wait(&mut app);
    let tab = app.tab().unwrap();
    assert_eq!(tab.id, first);
    assert_eq!(app.tabs.len(), tabs);
    assert!(tab.object_script_page() && matches!(tab.output, Output::Idle));
    assert_eq!(tab.connection, Some(0));
    assert!(
        tab.editor.text.contains("CREATE OR REPLACE FUNCTION")
            && tab.editor.text.contains("SELECT length(valor)")
    );
    app.tab_mut().unwrap().editor.text.push_str("\n-- rascunho");
    click_label(&mut app, "DDL");
    wait(&mut app);
    assert!(
        app.tab()
            .unwrap()
            .displayed_ddl()
            .unwrap()
            .contains("OWNER TO")
    );
    click_label(&mut app, "Script");
    assert!(app.tab().unwrap().editor.text.ends_with("-- rascunho"));

    app.object_action(&ctx, 0, Action::OpenScript(integer_function));
    wait(&mut app);
    let tab = app.tab().unwrap();
    assert_ne!(tab.id, first);
    assert!(tab.object_script_page() && tab.editor.text.contains("SELECT valor + 42"));
    let changed = tab.editor.text.replace("valor + 42", "valor + 100");
    app.tab_mut().unwrap().editor.text = format!("{changed}\nSELECT 1;").into();
    app.execute(false);
    wait(&mut app);
    assert!(matches!(app.tab().unwrap().output, Output::Error(_)));
    assert!(app.tab().unwrap().dirty());
    app.tab_mut().unwrap().editor.text = changed.into();
    click_label(&mut app, "Aplicar");
    wait(&mut app);
    assert!(matches!(app.tab().unwrap().output, Output::Idle));
    assert!(!app.tab().unwrap().dirty());

    for (object, original, replacement) in [
        (procedure, "valor + 1", "valor + 2"),
        (view, "10 AS", "20 AS"),
    ] {
        app.object_action(&ctx, 0, Action::OpenScript(object));
        wait(&mut app);
        let tab = app.tab_mut().unwrap();
        assert!(tab.editor.text.contains(original), "{}", tab.editor.text);
        tab.editor.text = tab.editor.text.replace(original, replacement).into();
        app.save_active();
        wait(&mut app);
        if let Output::Error(message) = &app.tab().unwrap().output {
            panic!("{message}");
        }
        assert!(matches!(app.tab().unwrap().output, Output::Idle));
        assert!(!app.tab().unwrap().dirty());
    }
    app.object_action(&ctx, 0, Action::OpenScript(text_function));
    wait(&mut app);
    assert_eq!(app.active, Some(first));
    assert!(app.tab().unwrap().editor.text.ends_with("-- rascunho"));
    assert_eq!(app.history.len(), history);
    assert_eq!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .activity
            .transaction,
        Transaction::Open
    );
    app.new_tab(None, format!(
        "CREATE OR REPLACE FUNCTION {schema}.calcular(valor text) RETURNS integer LANGUAGE sql AS 'SELECT length(valor) + 1';"
    ), Some(0));
    app.execute(true);
    wait(&mut app);
    result(app.tab().unwrap());
    app.activate(Some(first));
    app.execute(false);
    wait(&mut app);
    let tab = app.tab().unwrap();
    assert!(matches!(&tab.output, Output::Error(message) if message.contains("A definição mudou")));
    assert!(tab.editor.text.ends_with("-- rascunho"));

    app.new_tab(None, "SELECT calcular(1), calcular('abc'::text), (SELECT valor FROM v_resultado); CALL incrementar(40);".into(), Some(0));
    app.execute(true);
    wait(&mut app);
    let rows = &result(app.tab().unwrap()).sets;
    assert_eq!(
        rows[0].rows[0],
        ["101", "4", "20"].map(|value| Some(value.into()))
    );
    assert_eq!(rows[1].rows[0][0].as_deref(), Some("42"));
}

fn click_label(app: &mut App, label: &str) {
    use egui::{Event, PointerButton, RawInput, Rect, Shape, vec2};
    let ctx = app.ctx.clone();
    let screen = Rect::from_min_size(Default::default(), vec2(800., 550.));
    let render = |app: &mut App, events| {
        ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| app.shell(ui),
        )
    };
    render(app, vec![]).drop_without_applying_deltas();
    let output = render(app, vec![]);
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| {
            let Shape::Text(text) = &shape.shape else {
                return None;
            };
            let rect = Rect::from_min_size(text.pos, text.galley.size());
            (text.galley.text() == label && shape.clip_rect.intersect(screen).contains_rect(rect))
                .then(|| rect.center())
        })
        .unwrap_or_else(|| panic!("Control outside the small window: {label}"));
    output.drop_without_applying_deltas();
    let mut events = vec![Event::PointerMoved(pos)];
    for pressed in [true, false] {
        events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
    }
    render(app, events).drop_without_applying_deltas();
}

#[test]
fn autocommit_switch_follows_the_active_tab_and_locks_while_busy_or_in_transaction() {
    static SAVED: std::sync::Mutex<Vec<Profile>> = std::sync::Mutex::new(Vec::new());
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![
                Profile::default(),
                Profile {
                    production: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
    );
    app.settings_writer = Some(|settings| {
        SAVED.lock().unwrap().clone_from(&settings.profiles);
        Ok(())
    });
    app.connections[1].connecting = Some(Session::with_catalog(Default::default()));
    app.poll();
    app.new_tab(None, String::new(), Some(1));
    app.selected = Some(0);
    click_label(&mut app, "Autocommit");
    assert!(app.connections[0].profile.autocommit);
    assert!(!app.connections[1].profile.autocommit);
    let start = Instant::now();
    while app.writing_preferences() {
        app.poll();
        assert!(start.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(1));
    }
    let profiles = std::mem::take(&mut *SAVED.lock().unwrap());
    assert_eq!(profiles.len(), 2);
    assert!(profiles[0].autocommit && !profiles[1].autocommit);
    app.new_tab(None, String::new(), Some(1));
    app.tab_mut().unwrap().saving = Some(Saving::Waiting);
    click_label(&mut app, "Autocommit");
    assert!(!app.connections[1].profile.autocommit);
    app.tab_mut().unwrap().saving = None;
    for state in [
        Transaction::Open,
        Transaction::Aborted,
        Transaction::Unknown,
    ] {
        app.connections[1]
            .live
            .as_mut()
            .unwrap()
            .activity
            .transaction = state;
        click_label(&mut app, "Autocommit");
        assert!(!app.connections[1].profile.autocommit);
        if state == Transaction::Aborted {
            click_label(&mut app, &char::from(theme::Icon::Check).to_string());
            assert!(app.dialog.is_none());
        }
    }
    app.connections[1]
        .live
        .as_mut()
        .unwrap()
        .activity
        .transaction = Transaction::Idle;
    app.connections[1].saved = false;
    click_label(&mut app, "Autocommit");
    assert!(app.connections[1].profile.autocommit);
    assert!(!app.writing_preferences());
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_status_controls_resolve_manual_work_across_tabs_without_exiting() {
    let var = |k| env::var(k).unwrap();
    assert_eq!(var("PGHOST"), "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    let profile = Profile {
        name: "Transações".into(),
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].saved = false;
    app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));
    let run = |app: &mut App, sql: &str, script| {
        app.new_tab(None, sql.into(), Some(0));
        app.execute(script);
        wait(app);
        result(app.tab().unwrap());
    };
    let state = |app: &App| {
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .activity
            .transaction
    };
    run(
        &mut app,
        "CREATE TEMP TABLE tx_test(id int PRIMARY KEY)",
        true,
    );
    assert_eq!(state(&app), Transaction::Idle);
    click_label(&mut app, "Autocommit");
    run(&mut app, "INSERT INTO tx_test VALUES(1)", false);
    let insert_tab = app.active.unwrap();
    run(&mut app, "SELECT * FROM tx_test", false);
    assert_eq!(state(&app), Transaction::Open);
    assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 1);
    let query_tab = app.active.unwrap();
    app.close_tab(query_tab, false);
    assert!(app.dialog.is_none());
    assert!(app.tabs.iter().all(|tab| tab.id != query_tab));
    assert_eq!(state(&app), Transaction::Open);
    click_label(&mut app, &char::from(theme::Icon::Check).to_string());
    click_label(&mut app, "Confirmar (COMMIT)");
    wait(&mut app);
    assert!(app.dialog.is_none() && !app.exit);
    assert_eq!(state(&app), Transaction::Idle);
    assert!(!app.connections[0].profile.autocommit);
    app.activate(Some(insert_tab));
    app.tab_mut()
        .unwrap()
        .editor
        .text
        .push_str("\n-- Conferido");
    app.close_tab(insert_tab, false);
    assert!(app.dialog.is_none());
    assert!(app.tabs.iter().all(|tab| tab.id != insert_tab));
    run(&mut app, "INSERT INTO tx_test VALUES(2)", true);
    assert_eq!(state(&app), Transaction::Open);
    app.new_tab(None, "SELECT 1/0".into(), Some(0));
    app.execute(false);
    wait(&mut app);
    assert_eq!(state(&app), Transaction::Aborted);
    click_label(&mut app, &char::from(theme::Icon::Undo2).to_string());
    click_label(&mut app, "Reverter");
    wait(&mut app);
    assert!(app.dialog.is_none() && !app.exit);
    assert_eq!(state(&app), Transaction::Idle);
    click_label(&mut app, "Autocommit");
    run(&mut app, "SELECT * FROM tx_test", false);
    assert_eq!(
        result(app.tab().unwrap()).sets[0].rows,
        [vec![Some("1".into())]]
    );
    assert_eq!(state(&app), Transaction::Idle);
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_editor_guards_writes_and_exit() {
    let var = |k| env::var(k).unwrap();
    let profile = Profile {
        name: "Homologação".into(),
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    let dir = tempfile::tempdir().unwrap();
    app.resume_workspace(recovery::Workspace::open(settings::WorkspaceFile::at(
        dir.path().join("workspace.dat"),
    )));
    app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));
    let execute = |app: &mut App, sql: &str, script: bool| {
        app.new_tab(None, sql.into(), Some(0));
        app.execute(script);
        wait(app);
        assert!(app.dialog.is_none());
        result(app.tab().unwrap());
    };
    // A script enqueued while the profile connects must not switch to paging.
    execute(&mut app, "SELECT generate_series(1,2000)", true);
    assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 2000);
    execute(
        &mut app,
        "CREATE TEMP TABLE guard AS SELECT id, true AS enabled FROM generate_series(1,3) id",
        true,
    );
    execute(
        &mut app,
        "UPDATE guard SET enabled=false\r\n\r\nWHERE id=2;",
        false,
    );
    execute(&mut app, "SELECT id FROM guard WHERE NOT enabled", false);
    assert_eq!(
        result(app.tab().unwrap()).sets[0].rows,
        [vec![Some("2".into())]]
    );

    let before = app.history.len();
    app.new_tab(None, "DELETE FROM guard".into(), Some(0));
    app.execute(false);
    frame(&mut app, &ctx);
    assert_eq!(app.history.len(), before);
    let Some(Dialog::ConfirmWrite {
        tab,
        connection,
        sql,
        script,
        ..
    }) = app.dialog.take()
    else {
        panic!("unfiltered DELETE must require confirmation");
    };
    app.execute_checked(script, Some((tab, connection, &sql)));
    wait(&mut app);
    assert_eq!(result(app.tab().unwrap()).affected, 3);

    execute(&mut app, "BEGIN; INSERT INTO guard VALUES (4,true);", true);
    assert_eq!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .activity
            .transaction,
        Transaction::Open
    );
    assert!(app.history[0].caption().contains("afetadas"));
    assert!(!app.request_exit());
    wait(&mut app);
    assert!(!app.finish_exit_check());
    frame(&mut app, &ctx);
    assert!(matches!(
        app.dialog.take(),
        Some(Dialog::ResolveTransaction(0))
    ));
    assert!(!app.exit);
    execute(&mut app, "SELECT id FROM guard", false);
    assert_eq!(
        result(app.tab().unwrap()).sets[0].rows[0][0].as_deref(),
        Some("4")
    );
    assert!(!app.request_exit());
    wait(&mut app);
    assert!(!app.finish_exit_check());
    app.resolve_transaction(0, TxRequest::Commit);
    wait(&mut app);
    assert!(matches!(app.dialog.take(), Some(Dialog::CheckingExit(_))));
    assert_eq!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .activity
            .transaction,
        Transaction::Idle
    );
    execute(&mut app, "BEGIN; DELETE FROM guard WHERE id=4", true);
    app.new_tab(None, "SELECT 1/0".into(), Some(0));
    app.execute(true);
    wait(&mut app);
    assert!(app.history[0].caption().contains("Erro"));
    assert_eq!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .activity
            .transaction,
        Transaction::Aborted
    );
    assert!(!app.request_exit());
    wait(&mut app);
    assert!(!app.finish_exit_check());
    frame(&mut app, &ctx);
    app.resolve_transaction(0, TxRequest::Rollback);
    wait(&mut app);
    assert!(matches!(app.dialog.take(), Some(Dialog::CheckingExit(_))));
    execute(&mut app, "SELECT id FROM guard", false);
    assert_eq!(
        result(app.tab().unwrap()).sets[0].rows[0][0].as_deref(),
        Some("4")
    );
    app.object_action(
        &ctx,
        0,
        explorer::Action::Query {
            title: "Visualizar".into(),
            sql: "SELECT generate_series(1,2000)".into(),
        },
    );
    wait(&mut app);
    assert!(result(app.tab().unwrap()).cursor.is_some());
    assert!(!app.request_exit());
    wait(&mut app);
    app.finish_exit_check();
    app.wait_for_exit_save();
    assert!(app.exit);
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_workspace_reopens_data_after_reconnection_without_replaying_sql() {
    let var = |k| env::var(k).unwrap();
    assert_eq!(var("PGHOST"), "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    let profile = Profile {
        name: "Recuperação".into(),
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let file = settings::WorkspaceFile::at(dir.path().join("workspace.dat"));
    let launch = || {
        let mut app = App::new(
            &egui::Context::default(),
            Ok(Settings {
                profiles: vec![profile.clone()],
                ..Default::default()
            }),
        );
        app.resume_workspace(recovery::Workspace::open(file.clone()));
        app
    };
    let connect = |app: &mut App| {
        app.connections[0].connecting =
            Some(Session::connect(profile.clone(), var("PGPASSWORD"), || {}));
        wait(app);
    };
    let name = format!("dbear_workspace_{}", std::process::id());
    let mut app = launch();
    connect(&mut app);
    app.new_tab(
        None,
        format!("CREATE TABLE public.{name} AS SELECT 42 AS id"),
        Some(0),
    );
    app.tab_mut().unwrap().refresh_after_success = true;
    app.execute(true);
    wait(&mut app);
    result(app.tab().unwrap());
    let catalog = &app.connections[0].live.as_ref().unwrap().catalog;
    let table = catalog
        .schemas
        .iter()
        .find(|s| s.name == "public")
        .unwrap()
        .objects
        .iter()
        .find(|o| o.name == name)
        .unwrap();
    let spec = explorer::ObjectSpec::relation(catalog, table.oid).unwrap();
    app.open_object(0, spec, Some("Dados"));
    wait(&mut app);
    assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 1);
    let draft = format!("INSERT INTO public.{name} VALUES (99)");
    app.tabs[0].editor.text = draft.clone().into();
    app.tabs[0].output = Output::Waiting {
        sql: draft,
        script: true,
    };
    app.flush_workspace().unwrap();
    drop(app);

    let mut app = launch();
    let ctx = app.ctx.clone();
    frame(&mut app, &ctx);
    assert!(app.connections[0].connecting.is_none() && app.connections[0].live.is_none());
    assert!(
        app.tabs
            .iter()
            .all(|tab| matches!(tab.output, Output::Idle))
    );
    connect(&mut app);
    frame(&mut app, &ctx);
    wait(&mut app);
    assert!(app.history.is_empty() && app.tabs[0].dirty());
    let active = app.tab().unwrap();
    assert_eq!(active.object.as_ref().unwrap().page_label(), "Dados");
    let set = &result(active).sets[0];
    assert_eq!(set.rows.len(), 1);
    assert_eq!(set.rows[0][0].as_deref(), Some("42"));
    app.new_tab(None, format!("DROP TABLE public.{name}"), Some(0));
    app.execute(true);
    let Some(Dialog::ConfirmWrite {
        tab,
        connection,
        sql,
        script,
        ..
    }) = app.dialog.take()
    else {
        panic!("DROP must require approval");
    };
    app.execute_checked(script, Some((tab, connection, &sql)));
    wait(&mut app);
    result(app.tab().unwrap());
}

#[test]
fn equal_addresses_on_different_engines_are_distinct() {
    let a = Profile::default();
    let b = Profile {
        engine: Engine::Oracle,
        ..a.clone()
    };
    assert!(!same_target(&a, &b));
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![
                a,
                Profile {
                    database: "B".into(),
                    ..b
                },
            ],
            ..Default::default()
        }),
    );
    assert_eq!(app.database_profile(&app.connections[0], "B"), None);
    app.use_profile(1, ChooseAction::Quick(crate::provider::QuickQuery::Tables));
    assert!(app.tab().unwrap().editor.text.contains("sys.all_tables"));
    app.use_profile(0, ChooseAction::Quick(crate::provider::QuickQuery::Tables));
    assert!(
        app.tab()
            .unwrap()
            .editor
            .text
            .contains("information_schema.tables")
    );
    app.login(Some(1));
    frame(&mut app, &ctx);
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_editor_cancel_reaches_a_grid_save_already_waiting_for_a_row() {
    use database::{GridBatch, GridChange};
    let var = |k| env::var(k).unwrap();
    let profile = Profile {
        name: "Grade".into(),
        host: var("PGHOST"),
        port: var("PGPORT").parse().unwrap(),
        database: var("PGDATABASE"),
        user: var("PGUSER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    assert_eq!(var("PGSSLMODE"), "disable");
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting =
        Some(Session::connect(profile.clone(), var("PGPASSWORD"), || {}));
    wait(&mut app);
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = Session::connect(profile, var("PGPASSWORD"), move || {
        let _ = tx.send(());
    });
    let next = || {
        rx.recv_timeout(Duration::from_secs(12)).unwrap();
        holder.try_recv().unwrap()
    };
    assert!(matches!(next(), Event::Connected(_)));
    let execute = |sql: &str| {
        holder.send(Command::Execute(sql.into())).unwrap();
        match next() {
            Event::Finished(result) => result,
            event => panic!("{event:?}"),
        }
    };
    let table = format!("public.dbear_cancel_ui_{}", std::process::id());
    execute(&format!(
        "CREATE TABLE {table}(id int PRIMARY KEY, v text); INSERT INTO {table} VALUES(1, 'antes')"
    ));
    execute(&format!("BEGIN; SELECT * FROM {table} FOR UPDATE"));
    app.new_tab(None, format!("SELECT * FROM {table}"), Some(0));
    app.execute(false);
    wait(&mut app);
    let tab = app.tab_mut().unwrap();
    let id = tab.id;
    let r = result(tab);
    let batch = GridBatch {
        target: r.grid.as_ref().unwrap().as_ref().unwrap().clone(),
        changes: vec![GridChange::Update {
            original: r.sets[0].rows[0].clone(),
            values: vec![(1, Some("depois".into()))],
        }],
    };
    let live = app.connections[0].live.as_mut().unwrap();
    live.session.send(Command::SaveGrid(batch)).unwrap();
    live.running = Some(id);
    app.tab_mut().unwrap().saving = Some(Saving::Sent);
    let start = Instant::now();
    while execute("SELECT EXISTS (SELECT FROM pg_locks WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))")
        .sets[0].rows[0][0].as_deref() != Some("t")
    {
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(20));
    }
    frame(&mut app, &ctx);
    app.cancel();
    wait(&mut app);
    assert!(app.tab().unwrap().saving.is_none());
    assert!(start.elapsed() < Duration::from_secs(8));
    execute("ROLLBACK");
    assert_eq!(
        execute(&format!("SELECT v FROM {table}")).sets[0].rows[0][0].as_deref(),
        Some("antes")
    );
    execute(&format!("DROP TABLE {table}"));
}

#[test]
#[ignore = "Requires disposable native Oracle on loopback"]
fn oracle_loads_pending_lobs_in_place_before_export() {
    if env::var_os("DBEAR_TEST_OCI").is_some() {
        return;
    }
    let var = |k| env::var(k).unwrap();
    assert_eq!(var("ORACLE_HOST"), "127.0.0.1");
    let profile = Profile {
        engine: Engine::Oracle,
        host: var("ORACLE_HOST"),
        port: var("ORACLE_PORT").parse().unwrap(),
        database: var("ORACLE_SERVICE"),
        user: var("ORACLE_USER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.settings_writer = None;
    app.connections[0].connecting = Some(Session::connect(profile, var("ORACLE_PASSWORD"), || {}));
    app.new_tab(
        None,
        "SELECT level, to_clob('texto-' || level) FROM dual CONNECT BY level <= 125".into(),
        Some(0),
    );
    assert!(!app.tab().unwrap().defer_lobs);
    app.tab_mut().unwrap().defer_lobs = true;
    app.execute(false);
    wait(&mut app);
    frame(&mut app, &ctx);
    assert!(result(app.tab().unwrap()).pending_lobs.is_some());
    app.begin_export(data_grid::CsvScope::Visible);
    assert!(app.notice.take().unwrap().contains("LOBs"));
    assert!(app.dialog.is_none());
    app.tab_mut().unwrap().fetch = Some(Fetch::Next);
    wait(&mut app);
    let pending = result(app.tab().unwrap());
    assert!(pending.cursor.is_none() && pending.pending_lobs.is_some());
    assert_eq!(pending.sets[0].rows.len(), 125);
    assert!(
        pending.sets[0].rows[124][1]
            .as_ref()
            .unwrap()
            .contains("não carregado")
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("saved-clob.txt");
    let id = pending.pending_lobs.as_ref().unwrap().id;
    app.tab_mut().unwrap().lob_export = Some(database::LobExport {
        id,
        row: 124,
        column: 1,
        path: path.clone(),
    });
    app.tab_mut().unwrap().fetch = Some(Fetch::Lobs);
    wait(&mut app);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "texto-125");
    assert!(result(app.tab().unwrap()).pending_lobs.is_some());
    app.tab_mut().unwrap().fetch = Some(Fetch::Lobs);
    wait(&mut app);
    frame(&mut app, &ctx);
    let loaded = result(app.tab().unwrap());
    assert!(loaded.pending_lobs.is_none(), "{:?}", loaded.notices);
    for (i, row) in loaded.sets[0].rows.iter().enumerate() {
        assert_eq!(row[1], Some(format!("texto-{}", i + 1)));
    }
    assert_eq!(app.history.len(), 1);
    app.begin_export(data_grid::CsvScope::Visible);
    assert!(matches!(app.dialog, Some(Dialog::Export(_))));
}

#[test]
#[ignore = "Requires local disposable PostgreSQL and Oracle with ORACLE_* and PG* variables"]
fn concurrent_providers_keep_editor_tabs_catalogs_and_tools_isolated() {
    let ctx = egui::Context::default();
    let var = |k| env::var(k).unwrap();
    assert_eq!(var("PGHOST"), "127.0.0.1");
    assert_eq!(var("ORACLE_HOST"), "127.0.0.1");
    let profiles = vec![
        Profile {
            name: "PG".into(),
            host: var("PGHOST"),
            port: var("PGPORT").parse().unwrap(),
            database: var("PGDATABASE"),
            user: var("PGUSER"),
            tls: TlsMode::Disable,
            ..Profile::default()
        },
        Profile {
            engine: Engine::Oracle,
            name: "ORA".into(),
            oracle_legacy: env::var_os("DBEAR_TEST_OCI").is_some(),
            oracle_client_dir: env::var("DBEAR_TEST_OCI").unwrap_or_default(),
            host: var("ORACLE_HOST"),
            port: var("ORACLE_PORT").parse().unwrap(),
            database: var("ORACLE_SERVICE"),
            user: var("ORACLE_USER"),
            tls: TlsMode::Disable,
            ..Profile::default()
        },
    ];
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles,
            ..Default::default()
        }),
    );
    app.settings_writer = None;
    for (c, pw) in app
        .connections
        .iter_mut()
        .zip(["PGPASSWORD", "ORACLE_PASSWORD"])
    {
        c.connecting = Some(Session::connect(c.profile.clone(), var(pw), || {}));
        c.open = true;
    }
    wait(&mut app);
    for c in &app.connections {
        let l = c.live.as_ref().unwrap();
        assert_eq!(c.profile.engine, l.catalog.engine);
        assert!(
            l.catalog
                .schemas
                .iter()
                .any(|s| s.name == l.catalog.default_schema)
        );
    }
    app.new_tab(None, "SELECT 'postgres'::text;".into(), Some(0));
    app.execute(true);
    app.new_tab(
        None,
        "BEGIN DBMS_OUTPUT.PUT_LINE(q'[oracle; /]'); END;\n/\nSELECT 7 FROM dual;".into(),
        Some(1),
    );
    app.execute(false);
    wait(&mut app);
    assert_eq!(
        result(&app.tabs[0]).sets[0].rows[0][0].as_deref(),
        Some("postgres")
    );
    let ora = result(&app.tabs[1]);
    assert!(
        ora.notices.contains("oracle; /") && ora.sets.is_empty(),
        "{ora:?}"
    );
    frame(&mut app, &ctx);
    app.execute(true);
    wait(&mut app);
    assert_eq!(
        result(&app.tabs[1]).sets[0].rows[0][0].as_deref(),
        Some("7")
    );
    assert_eq!(app.history[0].connection, Some(1));
    assert_eq!(app.history.last().unwrap().connection, Some(0));
    let saved = app.active;
    for id in [1, 0] {
        for query in [
            crate::provider::QuickQuery::Tables,
            crate::provider::QuickQuery::Sizes,
        ] {
            app.use_profile(id, ChooseAction::Quick(query));
            app.execute(true);
            wait(&mut app);
            assert_eq!(result(app.tab().unwrap()).sets.len(), 1);
        }
    }
    app.activate(saved);
    app.use_profile(0, ChooseAction::Tab);
    assert_eq!(app.tab().unwrap().connection, Some(1));
    app.new_tab(None, "SELECT 'other'::text".into(), Some(0));
    app.execute(true);
    wait(&mut app);
    assert_eq!(
        result(app.tab().unwrap()).sets[0].rows[0][0].as_deref(),
        Some("other")
    );
    frame(&mut app, &ctx);
    for restore in [false, true] {
        app.open_backup(1, restore);
        assert!(matches!(&app.dialog,Some(Dialog::DataPump(d)) if !d.running()));
        frame(&mut app, &ctx);
        app.dialog = None;
    }
    app.login(Some(1));
    frame(&mut app, &ctx);
}

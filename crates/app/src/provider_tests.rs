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
    run(&mut app, "SELECT * FROM tx_test", false);
    assert_eq!(state(&app), Transaction::Open);
    assert_eq!(result(app.tab().unwrap()).sets[0].rows.len(), 1);
    click_label(&mut app, &char::from(theme::Icon::Check).to_string());
    click_label(&mut app, "Confirmar (COMMIT)");
    wait(&mut app);
    assert!(app.dialog.is_none() && !app.exit);
    assert_eq!(state(&app), Transaction::Idle);
    assert!(!app.connections[0].profile.autocommit);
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
    app.tabs[0].editor.text.clone_from(&draft);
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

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
            .all(|c| c.live.as_ref().is_some_and(|l| !l.busy()))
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
    }) = app.dialog.take()
    else {
        panic!("unfiltered DELETE must require confirmation");
    };
    app.execute_checked(script, Some((tab, connection, &sql)));
    wait(&mut app);
    assert_eq!(result(app.tab().unwrap()).affected, 3);

    execute(&mut app, "BEGIN; INSERT INTO guard VALUES (4,true);", true);
    assert!(!app.request_exit());
    wait(&mut app);
    assert!(!app.finish_exit_check());
    frame(&mut app, &ctx);
    assert!(
        matches!(app.dialog.take(), Some(Dialog::ExitTransaction(text)) if text.contains("Homologação"))
    );
    assert!(!app.exit);
    execute(&mut app, "SELECT id FROM guard", false);
    assert_eq!(
        result(app.tab().unwrap()).sets[0].rows[0][0].as_deref(),
        Some("4")
    );
    execute(&mut app, "ROLLBACK", true);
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
    assert!(app.finish_exit_check());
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
    assert_eq!(app.history[0].0, Some(1));
    assert_eq!(app.history.last().unwrap().0, Some(0));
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
    assert!(matches!(app.tab().unwrap().output, Output::Idle));
    app.tab_mut().unwrap().editor = SqlEditor::new("SELECT 'other'::text");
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

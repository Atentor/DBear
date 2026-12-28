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

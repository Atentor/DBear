use super::*;
use database::{Profile, TlsMode};
use settings::Settings;
use std::env;

fn online_fixture() -> App {
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![Profile::default()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting = Some(Session::with_catalog(Default::default()));
    app.poll();
    app
}

fn access_reader(owner: SessionContext, reply: Event) -> Reader {
    struct Worker(std::cell::RefCell<Option<Event>>);
    impl database::DatabaseSession for Worker {
        fn send(&self, command: Command) -> Result<(), String> {
            assert!(matches!(command, Command::Execute(sql)
                if sql == Report::Access.sql(Engine::PostgreSql, None).unwrap()));
            Ok(())
        }
        fn send_with_autocommit(&self, _: Command, _: bool) -> Result<(), String> {
            panic!("no editor commands on a reader")
        }
        fn try_recv(&self) -> Option<Event> {
            self.0.borrow_mut().take()
        }
        fn cancel(&self) {}
    }
    Reader {
        session: Session::fixture(owner.engine, Worker(std::cell::RefCell::new(Some(reply)))),
        owner,
        started: None,
        stage: Stage::Idle,
        report: Some(Report::Access),
        limited: false,
        partial: false,
        disconnected: false,
    }
}

fn access_result() -> Event {
    Event::Finished(database::QueryResult {
        sets: vec![ResultSet {
            columns: vec!["schema".into(), "object".into()],
            rows: vec![vec![Some("app".into()), Some("orders".into())]],
            ..Default::default()
        }],
        ..Default::default()
    })
}

#[test]
fn refresh_admin_reconnects_once_and_keeps_the_view_without_stale_rows() {
    let mut app = online_fixture();
    let ctx = app.ctx.clone();
    let owner = app.connections[0]
        .live
        .as_ref()
        .unwrap()
        .info
        .context
        .clone();
    app.open_admin(0);
    fn center(app: &mut App) -> &mut Center {
        app.tab_mut().unwrap().admin.as_deref_mut().unwrap()
    }
    center(&mut app).report = Report::Access;
    center(&mut app).reader = Some(access_reader(owner.clone(), access_result()));
    app.poll_admin();
    assert!(center(&mut app).data.is_some());
    let grid = &mut center(&mut app).grid;
    grid.set_report_filter(Some(0), "app", true);
    let mut pos = egui::Pos2::ZERO;
    ctx.run_ui(Default::default(), |ui| {
        pos = ui
            .scope(|ui| grid.mask_checkbox(ui, 1, "Mask"))
            .response
            .rect
            .center();
    })
    .drop_without_applying_deltas();
    let mut events = vec![egui::Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    }));
    ctx.run_ui(
        egui::RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            ui.scope(|ui| grid.mask_checkbox(ui, 1, "Mask"));
        },
    )
    .drop_without_applying_deltas();
    assert!(grid.is_masked(1));
    app.connections[0].disconnect(&mut app.tabs);
    app.poll_admin();
    assert!(app.dialog.is_none() && app.connections[0].connecting.is_none());
    assert!(center(&mut app).data.is_none() && !center(&mut app).refresh);
    app.refresh_admin();
    assert!(
        matches!(&app.dialog,Some(crate::model::Dialog::Login(login)) if login.existing == Some(0))
    );
    app.poll_admin();
    assert!(center(&mut app).refresh);
    app.dialog = None;
    app.connections[0].connecting = Some(Session::with_catalog(Default::default()));
    app.poll();
    let next = app.connections[0]
        .live
        .as_ref()
        .unwrap()
        .info
        .context
        .clone();
    assert!(!owner.same_session(&next));
    center(&mut app).reader = Some(access_reader(next, access_result()));
    app.poll_admin();
    let current = center(&mut app);
    assert_eq!(current.report, Report::Access);
    assert!(current.grid.has_report_filter() && current.grid.is_masked(1));
    assert!(current.data.is_some() && current.updated.is_some() && !current.refresh);
    assert!(app.history.is_empty());
}

#[test]
fn only_an_authenticated_reader_gets_one_retry_for_a_disconnected_report() {
    let app = online_fixture();
    let c = &app.connections[0];
    let owner = c.live.as_ref().unwrap().info.context.clone();
    let lost = || access_reader(owner.clone(), Event::Disconnected("10054".into()));
    let mut center = Center {
        report: Report::Access,
        refresh: true,
        reader: Some(lost()),
        ..Default::default()
    };
    center.poll(c, true, &app.ctx).unwrap();
    assert!(center.retrying && center.refresh && center.reader.is_none());
    center.reader = Some(lost());
    assert_eq!(center.poll(c, true, &app.ctx).unwrap_err(), "10054");
    center.stop();
    let mut login = lost();
    login.stage = Stage::Connect;
    login.started = Some(Instant::now());
    center.reader = Some(login);
    assert!(center.poll(c, true, &app.ctx).is_err());
    assert!(!center.retrying && !center.refresh);
    center.stop();
    center.reader = Some(access_reader(owner, Event::Error("10054".into())));
    center.request();
    assert!(center.poll(c, true, &app.ctx).is_err());
    assert!(!center.retrying && !center.refresh);
}

#[test]
fn simultaneous_primary_drop_keeps_one_explicit_refresh_but_never_a_timer() {
    for explicit in [true, false] {
        let mut app = online_fixture();
        app.open_admin(0);
        let c = &mut app.connections[0];
        let live = c.live.as_mut().unwrap();
        let owner = live.info.context.clone();
        live.session_password = Some(zeroize::Zeroizing::new("fixture".into()));
        let center = app.tabs.iter_mut().find_map(|t| t.admin.as_mut()).unwrap();
        center.owner = Some(owner.clone());
        center.report = Report::Access;
        center.resume_requested = explicit;
        center.every = 5;
        center.reader = Some(access_reader(owner, access_result()));
        assert!(
            c.lost_session(&mut app.tabs, &app.ctx, "10054", false)
                .is_ok()
        );
        assert!(c.can_resume() && c.connecting.is_none());
        // The in-flight replacement is a fixture, so no socket or vault is used.
        c.connecting = Some(Session::with_catalog(Default::default()));
        app.poll_admin();
        let center = app.tab().unwrap().admin.as_ref().unwrap();
        assert_eq!(center.refresh, explicit);
        assert!(!center.resume_requested && !center.has_reader());
        assert_eq!(center.every, 0);
        app.connections[0].connecting = None;
        app.poll_admin();
        assert!(app.connections[0].connecting.is_none());
        assert!(!app.tab().unwrap().admin.as_ref().unwrap().refresh);
    }
}

#[test]
fn cancelled_admin_login_and_cross_schema_reconnect_never_start_a_report() {
    let mut app = online_fixture();
    let owner = app.connections[0]
        .live
        .as_ref()
        .unwrap()
        .info
        .context
        .clone();
    app.open_admin(0);
    let center = app.tab_mut().unwrap().admin.as_mut().unwrap();
    center.owner = Some(owner);
    center.report = Report::Awr;
    center.authorized = true;
    app.connections[0].disconnect(&mut app.tabs);
    app.refresh_admin();
    let center = app.tab().unwrap().admin.as_ref().unwrap();
    assert!(!center.authorized && !center.refresh);
    app.dialog = None;
    app.tab_mut().unwrap().admin.as_mut().unwrap().report = Report::Roles;
    app.refresh_admin();
    app.dialog = None;
    app.poll_admin();
    assert!(!app.tab().unwrap().admin.as_ref().unwrap().refresh);
    assert!(app.dialog.is_none() && app.connections[0].connecting.is_none());
    app.connections[0].bound_context = None;
    app.connections[0].connecting = Some(Session::with_catalog(database::Catalog {
        default_schema: "other".into(),
        ..Default::default()
    }));
    app.poll();
    app.poll_admin();
    let center = app.tab().unwrap().admin.as_ref().unwrap();
    assert!(center.error.is_some() && !center.refresh && center.reader.is_none());
}

fn wait(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        assert!(app.notice.is_none(), "{:?}", app.notice);
        if done(app) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(40));
        std::thread::sleep(Duration::from_millis(3));
    }
}
fn related_and_back(app: &mut App, table: &str, engine: Engine) {
    fn loaded(app: &mut App) {
        wait(app, |a| {
            let center = a.tab().unwrap().admin.as_ref().unwrap();
            assert!(center.error.is_none(), "{:?}", center.error);
            !center.busy() && !center.refresh && center.data.is_some()
        });
        let ctx = app.ctx.clone();
        for width in [430., 910.] {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        Default::default(),
                        egui::vec2(width, 450.),
                    )),
                    ..Default::default()
                },
                |ui| app.admin_workspace(ui),
            )
            .drop_without_applying_deltas();
        }
    }
    fn center(app: &mut App) -> &mut Center {
        app.tab_mut().unwrap().admin.as_mut().unwrap()
    }
    let origin = app.active;
    center(app).visit(Report::Tables, None);
    loaded(app);
    let c = center(app);
    let name = if engine == Engine::PostgreSql {
        table.to_lowercase()
    } else {
        table.to_string()
    };
    c.grid.set_report_filter(Some(1), &name, true);
    loaded(app);
    let c = center(app);
    assert_eq!(c.grid.visible_count(), 1);
    let set = c.data.as_ref().unwrap();
    let physical = set
        .rows
        .iter()
        .position(|r| r[1].as_deref() == Some(&name))
        .unwrap();
    assert!(c.grid.select_report_row(physical));
    c.browser.panel = browser::Panel::Actions;
    loaded(app);
    let c = center(app);
    let index_link = browser::links(
        c.report,
        engine,
        &c.owner.as_ref().unwrap().schema,
        c.data.as_ref().unwrap(),
        physical,
    )
    .into_iter()
    .find(|l| l.report == Report::Indexes)
    .unwrap();
    c.visit(index_link.report, Some(index_link));
    loaded(app);
    let c = center(app);
    assert!(c.grid.has_report_filter());
    assert_eq!(c.grid.visible_count(), 1);
    c.go(true);
    loaded(app);
    let c = center(app);
    assert_eq!(c.report, Report::Tables);
    assert_eq!(c.grid.visible_count(), 1);
    let row = c.grid.selected_row().expect("restored selection");
    assert_eq!(
        c.data.as_ref().unwrap().rows[row][1].as_deref(),
        Some(name.as_str())
    );
    c.go(false);
    loaded(app);
    assert_eq!(center(app).report, Report::Indexes);
    assert_eq!(center(app).grid.visible_count(), 1);
    assert_eq!(origin, app.active);
    assert!(app.history.is_empty());
}

fn integration(engine: Engine) {
    let pg = engine == Engine::PostgreSql;
    let var = |k| env::var(k).unwrap();
    let [host, port, database, user, password] = match engine {
        Engine::SqlServer => [
            "127.0.0.1".into(),
            var("DBEAR_MSSQL_PORT"),
            "dbear".into(),
            "sa".into(),
            var("DBEAR_MSSQL_PASSWORD"),
        ],
        Engine::PostgreSql => ["PGHOST", "PGPORT", "PGDATABASE", "PGUSER", "PGPASSWORD"].map(var),
        Engine::Oracle => [
            "ORACLE_HOST",
            "ORACLE_PORT",
            "ORACLE_SERVICE",
            "ORACLE_USER",
            "ORACLE_PASSWORD",
        ]
        .map(var),
        Engine::MySql => [
            "MYSQL_HOST",
            "MYSQL_TCP_PORT",
            "MYSQL_DATABASE",
            "MYSQL_USER",
            "MYSQL_PASSWORD",
        ]
        .map(var),
    };
    let mssql = engine == Engine::SqlServer;
    let mut profile = Profile {
        engine,
        host,
        port: port.parse().unwrap(),
        database,
        user,
        tls: if matches!(engine, Engine::MySql | Engine::SqlServer) {
            TlsMode::Require
        } else {
            TlsMode::Disable
        },
        ..Profile::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    let schema = format!("DBEAR_DBA_{}", std::process::id());
    let recv = |s: &Session| {
        let started = Instant::now();
        loop {
            if let Some(event) = s.try_recv() {
                break event;
            }
            assert!(started.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let setup = mssql.then(|| {
        let s = Session::connect(profile.clone(), password.clone(), || {});
        assert!(matches!(recv(&s), Event::Connected(_)));
        s.send(Command::Execute(format!("CREATE SCHEMA {schema}")))
            .unwrap();
        assert!(matches!(recv(&s), Event::Finished(_)));
        profile.schema = schema.clone();
        s
    });
    let protected = mssql.then(|| {
        let mut p = profile.clone();
        p.read_only = true;
        (p, password.clone())
    });
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Settings::default()
        }),
    );
    app.connections[0].connecting = Some(Session::connect(profile, password, || {}));
    wait(&mut app, |a| {
        a.connections[0].live.as_ref().is_some_and(|l| !l.busy())
    });
    let table = format!("DBEAR_TX_{}", std::process::id());
    let relation = if mssql {
        format!("{schema}.{table}")
    } else {
        table.clone()
    };
    // Keep at least one populated dictionary entry in the result, including a LONG default on Oracle.
    let response = |s: &Session, sql: &str| {
        s.send(Command::Execute(sql.into())).unwrap();
        recv(s)
    };
    let execute = |s: &Session, sql: &str| match response(s, sql) {
        Event::Finished(result) => result,
        Event::Error(e) | Event::Disconnected(e) => panic!("{sql} · {e}"),
        _ => panic!("unexpected response to {sql}"),
    };
    execute(
        &app.connections[0].live.as_ref().unwrap().session,
        &format!("CREATE TABLE {relation} (id INT DEFAULT 11 PRIMARY KEY)"),
    );
    if let Some((profile, password)) = protected {
        let s = Session::connect(profile.clone(), password.clone(), || {});
        assert!(matches!(recv(&s), Event::Connected(_)));
        for report in Report::list(engine) {
            let sql = report.sql(engine, Some(&schema)).unwrap();
            assert_eq!(execute(&s, &sql).sets.len(), 1, "{report:?}");
            if let Some((_, detail)) = dbear_mssql::admin::detail(report, &schema) {
                assert_eq!(execute(&s, &detail).sets.len(), 1, "{report:?}");
            }
        }
        assert!(matches!(
            response(&s, &format!("UPDATE {relation} SET id=id WHERE 1=0")),
            Event::Error(e) if e.contains("somente leitura")
        ));
        let m = Session::connect_monitor(profile, password, || {});
        assert!(matches!(recv(&m), Event::Connected(_)));
        let plan = |measure| Command::ExplainSelection {
            sql: format!("SELECT id FROM {relation} WHERE id=11"),
            measure,
        };
        assert!(m.send(plan(true)).unwrap_err().contains("somente leitura"));
        m.send(plan(false)).unwrap();
        assert!(matches!(recv(&m), Event::SessionPlan(xml) if xml.join("").contains("RelOp")));
    }
    app.open_admin(0);
    let mut errors = Vec::new();
    let mut structure = None;
    for report in Report::list(engine)
        .filter(|r| !r.restricted())
        .chain([Report::Health, Report::Top])
    {
        app.tab_mut()
            .unwrap()
            .admin
            .as_mut()
            .unwrap()
            .change(report);
        wait(&mut app, |a| {
            let center = a.tab().unwrap().admin.as_ref().unwrap();
            !center.refresh && !center.busy()
        });
        let ctx = app.ctx.clone();
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Default::default(),
                    egui::vec2(1024., 660.),
                )),
                ..Default::default()
            },
            |ui| app.admin_workspace(ui),
        )
        .drop_without_applying_deltas();
        let center = app.tab().unwrap().admin.as_ref().unwrap();
        match center.data.as_ref() {
            Some(set) => {
                assert!(!set.columns.is_empty());
                if report == Report::Structure {
                    structure = Some(set.rows.clone());
                    let row = set
                        .rows
                        .iter()
                        .find(|r| {
                            r[0].as_deref()
                                .is_some_and(|name| name.eq_ignore_ascii_case(&table))
                        })
                        .unwrap();
                    assert!(
                        row[if engine == Engine::Oracle { 13 } else { 4 }]
                            .as_deref()
                            .is_some_and(|v| v.contains("11"))
                    );
                }
                assert!(set.rows.iter().all(|r| r.len() == set.columns.len()));
                eprintln!("{report:?} · {} linhas", set.rows.len())
            }
            None if pg && matches!(report, Report::Jobs | Report::Runs) => {
                assert!(center.error.as_deref().unwrap().contains("pg_cron"))
            }
            None => errors.push(format!("{report:?} · {:?}", center.error)),
        }
        if report == Report::Structure && structure.is_some() {
            super::navigation::integration(&mut app, &table);
        }
    }
    assert!(errors.is_empty(), "{errors:#?}");
    related_and_back(&mut app, &table, engine);
    app.independent_query(0);
    wait(&mut app, |a| {
        a.connections
            .get(1)
            .and_then(|c| c.live.as_ref())
            .is_some_and(|l| !l.busy())
    });
    let source = &app.connections[0].live.as_ref().unwrap().info.context;
    let own = &app.connections[1].live.as_ref().unwrap().info.context;
    assert_eq!(source.workspace(), own.workspace());
    assert!(!source.same_session(own));
    assert!(!app.connections[1].saved);
    let session = |i: usize| &app.connections[i].live.as_ref().unwrap().session;
    let run = |i: usize, sql: &str| execute(session(i), sql);
    if engine != Engine::Oracle {
        let begin = if mssql { "BEGIN TRANSACTION" } else { "BEGIN" };
        run(0, begin);
        run(1, begin);
    }
    run(0, &format!("INSERT INTO {relation} VALUES (1)"));
    let count = |i| {
        // SQL Server READ COMMITTED normally waits for a locked new row.
        let hint = if mssql && i == 1 {
            " WITH (READPAST, READCOMMITTEDLOCK)"
        } else {
            ""
        };
        run(i, &format!("SELECT count(*) FROM {relation}{hint}")).sets[0].rows[0][0]
            .clone()
            .unwrap()
    };
    let statistics =
        (engine == Engine::Oracle).then(|| actions::oracle_table_statistics(source, &table));
    if let Some(sql) = &statistics {
        let blocked = response(session(0), sql);
        assert!(
            matches!(&blocked, Event::Error(e) if e.contains("ORA-20081")),
            "{blocked:?}"
        );
    }
    assert_eq!(count(1), "0");
    run(1, "ROLLBACK");
    assert_eq!(count(0), "1");
    run(0, "ROLLBACK");
    assert_eq!(count(0), "0");
    if let Some(sql) = &statistics {
        run(0, sql);
    }
    let source = source.clone();
    run(
        1,
        &format!("ALTER TABLE {relation} ADD changed_elsewhere INT"),
    );
    let sql = if pg || mssql {
        "SELECT 42"
    } else {
        "SELECT 42 FROM dual"
    };
    app.new_tab(None, sql.into(), Some(0));
    let tab = app.tab_mut().unwrap();
    tab.mark_generated();
    tab.expected = Some(Expected::structure(source, structure.unwrap()));
    app.execute(true);
    let start = Instant::now();
    let ctx = app.ctx.clone();
    while matches!(app.dialog, Some(crate::model::Dialog::CheckChange(_))) {
        ctx.run_ui(egui::RawInput::default(), |ui| app.change_dialog(ui.ctx()))
            .drop_without_applying_deltas();
        assert!(start.elapsed() < Duration::from_secs(35));
        std::thread::sleep(Duration::from_millis(4));
    }
    assert!(
        app.notice
            .as_deref()
            .is_some_and(|s| s.contains("Nada enviado")),
        "{:?}",
        app.notice
    );
    assert!(!app.tab().unwrap().running() && app.history.is_empty());
    execute(
        &app.connections[0].live.as_ref().unwrap().session,
        &format!(
            "DROP TABLE {relation}{}",
            if engine == Engine::Oracle {
                " PURGE"
            } else {
                ""
            }
        ),
    );
    if let Some(s) = setup {
        execute(&s, &format!("DROP SCHEMA {schema}"));
    }
}
#[test]
#[ignore = "Requires disposable SQL Server on loopback with DBEAR_MSSQL_PORT and DBEAR_MSSQL_PASSWORD"]
fn mssql_admin_integration() {
    integration(Engine::SqlServer);
}
#[test]
#[ignore = "Requires disposable MySQL 8 with administrative privileges on loopback and MYSQL_*"]
fn mysql_admin_integration() {
    integration(Engine::MySql)
}
#[test]
#[ignore = "Requires disposable PostgreSQL on loopback with pg_stat_statements and PG*"]
fn postgres_center() {
    integration(Engine::PostgreSql)
}
#[test]
#[ignore = "Requires disposable Oracle on loopback with SELECT_CATALOG_ROLE, AUDIT_VIEWER and ORACLE_*"]
fn oracle_center() {
    integration(Engine::Oracle)
}

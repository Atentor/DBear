use super::*;
use database::TlsMode;
use std::env;

impl Connection {
    pub(crate) fn start_names_read_for_test(&mut self, ctx: &egui::Context) {
        let live = self.live.as_mut().unwrap();
        live.reader.session = Some(Session::fixture(live.session.engine, Probe::default()));
        self.begin_metadata(CatalogScope::Names, ctx).unwrap();
    }

    pub(crate) fn open_tables_for_test(&mut self, schema_name: &str) {
        let root = egui::Id::unique("server");
        let db = root.with(("db", self.live.as_ref().unwrap().info.database.as_str()));
        let schema = egui::Id::unique(("schema", schema_name));
        let path = [
            root,
            root.with("dbs"),
            db,
            db.with("schemas"),
            schema,
            schema.with(database::ObjectKind::Table),
        ];
        self.tree.restore_expansion(
            path.windows(2)
                .map(|pair| (pair[1].value(), pair[0].value()))
                .collect(),
        );
    }
}

fn current(app: &App) -> &Live {
    app.connections[0].live.as_ref().unwrap()
}

#[derive(Clone, Default)]
struct Probe {
    commands: std::rc::Rc<std::cell::RefCell<Vec<CatalogScope>>>,
    replies: std::rc::Rc<std::cell::RefCell<std::collections::VecDeque<Event>>>,
    stopped: std::rc::Rc<std::cell::Cell<bool>>,
    reject_send: bool,
}

impl database::DatabaseSession for Probe {
    fn send(&self, command: Command) -> Result<(), String> {
        let Command::LoadMetadata(scope) = command else {
            panic!("unexpected SQL on the catalog connection")
        };
        if self.reject_send {
            return Err("Canal encerrado.".into());
        }
        self.commands.borrow_mut().push(scope);
        Ok(())
    }
    fn send_with_autocommit(&self, _: Command, _: bool) -> Result<(), String> {
        panic!("unexpected user command");
    }
    fn try_recv(&self) -> Option<Event> {
        self.replies.borrow_mut().pop_front()
    }
    fn cancel(&self) {
        self.stopped.set(true);
    }
}

fn workspace(engine: database::Engine) -> database::SessionContext {
    database::WorkspaceContext {
        engine,
        schema: "APP".into(),
        user: "reader".into(),
        ..Default::default()
    }
    .into()
}

fn connected(owner: &database::SessionContext) -> Event {
    Event::Connected(database::ServerInfo {
        context: owner.workspace().clone().into(),
        version: String::new(),
        oracle_context: None,
        connect_elapsed: Default::default(),
    })
}

#[test]
fn reconnects_only_the_interrupted_metadata_scope_within_its_budget() {
    let ctx = egui::Context::default();
    let scope = CatalogScope::Group("APP".into(), ObjectKind::Table);
    for engine in [database::Engine::PostgreSql, database::Engine::Oracle] {
        for reject_send in [false, true] {
            let owner = workspace(engine);
            let first = Probe {
                reject_send,
                ..Default::default()
            };
            first
                .replies
                .borrow_mut()
                .push_back(Event::Disconnected("10054".into()));
            let mut reader = Reader::link_fixture(Session::fixture(engine, first));
            let new = Probe::default();
            new.replies.borrow_mut().extend([
                connected(&owner),
                Event::Catalog(Catalog {
                    engine,
                    default_schema: "APP".into(),
                    ..Default::default()
                }),
            ]);
            let opened = std::cell::Cell::new(0);
            let connect = || {
                opened.set(opened.get() + 1);
                Ok(Session::fixture(engine, new.clone()))
            };
            let limit = Some(NAVIGATION_TIMEOUT);
            reader
                .begin(scope.clone(), &ctx, &owner, limit, connect)
                .unwrap();
            let deadline = reader.retry_deadline.or(reader.deadline).unwrap();
            let started = reader.started;
            if !reject_send {
                assert!(
                    reader
                        .receive(&ctx, &owner, limit, connect)
                        .unwrap()
                        .is_none()
                );
            }
            assert!(reader.retrying && reader.connecting);
            assert!(reader.deadline.unwrap() <= deadline);
            assert!(new.commands.borrow().is_empty());
            assert!(
                reader
                    .receive(&ctx, &owner, limit, connect)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(reader.started, started);
            assert_eq!(reader.deadline, Some(deadline));
            assert_eq!(
                new.commands.borrow().as_slice(),
                std::slice::from_ref(&scope)
            );
            let (resolved, _) = reader
                .receive(&ctx, &owner, limit, connect)
                .unwrap()
                .unwrap();
            assert_eq!(resolved, scope);
            assert!(!reader.active() && reader.deadline.is_none());
            new.replies
                .borrow_mut()
                .push_back(Event::Disconnected("idle".into()));
            assert!(
                reader
                    .receive(&ctx, &owner, limit, connect)
                    .unwrap()
                    .is_none()
            );
            assert_eq!(opened.get(), 1);
            assert!(reader.session.is_none());
        }
    }
}

#[test]
fn cancelled_expired_replaced_and_denied_metadata_reads_do_not_reconnect() {
    let ctx = egui::Context::default();
    let owner = workspace(database::Engine::Oracle);
    let never = || panic!("unexpected automatic login");
    for outcome in ["cancel", "discard", "deadline", "session", "sql", "login"] {
        let probe = Probe::default();
        let session = Session::fixture(owner.engine, probe.clone());
        let mut reader = if outcome == "login" {
            let mut r = Reader::default();
            r.begin(CatalogScope::Roots, &ctx, &owner, None, || Ok(session))
                .unwrap();
            r
        } else {
            let mut r = Reader::link_fixture(session);
            r.begin(CatalogScope::Roots, &ctx, &owner, None, never)
                .unwrap();
            r
        };
        let mut origin = owner.clone();
        match outcome {
            "cancel" => reader.cancel_link(),
            "discard" => reader.discard = true,
            "deadline" => reader.deadline = Some(Instant::now()),
            "session" => origin = owner.workspace().clone().into(),
            _ => {}
        }
        probe.replies.borrow_mut().push_back(if outcome == "sql" {
            Event::Error("10054".into())
        } else {
            Event::Disconnected("10054".into())
        });
        let res = reader.receive(&ctx, &origin, None, never);
        if outcome == "discard" {
            assert!(res.unwrap().is_none() && !reader.active());
        } else {
            assert!(res.is_err(), "{outcome}");
        }
    }
}

#[test]
fn catalog_replacement_must_match_workspace_and_cannot_retry_again() {
    let ctx = egui::Context::default();
    let owner = workspace(database::Engine::PostgreSql);
    let limit = Some(NAVIGATION_TIMEOUT);
    let never = || panic!("unexpected extra login");
    for outcome in ["workspace", "login", "deadline", "read"] {
        let first = Probe::default();
        let mut reader = Reader::link_fixture(Session::fixture(owner.engine, first.clone()));
        reader
            .begin(CatalogScope::Names, &ctx, &owner, limit, never)
            .unwrap();
        first
            .replies
            .borrow_mut()
            .push_back(Event::Disconnected("10054".into()));
        let next = Probe::default();
        reader
            .receive(&ctx, &owner, limit, || {
                Ok(Session::fixture(owner.engine, next.clone()))
            })
            .unwrap();
        let mut info = owner.workspace().clone();
        if outcome == "workspace" {
            info.user = "other".into();
        } else if outcome == "deadline" {
            reader.deadline = Some(Instant::now());
        }
        next.replies.borrow_mut().push_back(if outcome == "login" {
            Event::Disconnected("login".into())
        } else {
            connected(&info.into())
        });
        if outcome == "read" {
            assert!(
                reader
                    .receive(&ctx, &owner, limit, never)
                    .unwrap()
                    .is_none()
            );
            next.replies
                .borrow_mut()
                .push_back(Event::Disconnected("10054".into()));
        }
        assert!(
            reader.receive(&ctx, &owner, limit, never).is_err(),
            "{outcome}"
        );
        assert_eq!(next.commands.borrow().len(), usize::from(outcome == "read"));
    }
}

fn editor_frame(app: &mut App, events: Vec<egui::Event>) -> egui::FullOutput {
    app.ctx.clone().run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900., 550.),
            )),
            events,
            ..Default::default()
        },
        |ui| app.workspace(ui),
    )
}

fn ctrl_click_in_editor(app: &mut App, sql: &str, name: &str) {
    use egui::{Event, Modifiers, PointerButton, Shape, text::CCursor};

    let out = editor_frame(app, vec![]);
    let byte = sql.find(name).unwrap();
    let pos = out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == sql => {
                let cursor = CCursor::new(sql[..byte].chars().count() + 1);
                Some(text.pos + text.galley.pos_from_cursor(cursor).center().to_vec2())
            }
            _ => None,
        })
        .expect("posição do nome no editor");
    out.drop_without_applying_deltas();
    editor_frame(app, vec![Event::PointerMoved(pos)]).drop_without_applying_deltas();
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    editor_frame(app, vec![Event::ModifiersChanged(ctrl)]).drop_without_applying_deltas();
    editor_frame(
        app,
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: ctrl,
        }],
    )
    .drop_without_applying_deltas();
    editor_frame(
        app,
        vec![
            Event::ModifiersChanged(Modifiers::NONE),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    )
    .drop_without_applying_deltas();
}

#[test]
fn ctrl_click_loads_one_table_while_the_name_list_is_busy() {
    use database::{Column, DbObject, Engine, Schema};

    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![Profile::default()],
            ..Default::default()
        }),
    );
    let fragment = |objects| Catalog {
        default_schema: "public".into(),
        schemas: vec![Schema {
            name: "public".into(),
            objects,
        }],
        ..Default::default()
    };
    let catalog = Catalog {
        partial: Some([CatalogScope::Roots].into()),
        ..fragment(vec![])
    };
    app.sidebar = false;
    app.connections[0].connecting = Some(Session::with_catalog(catalog));
    app.poll();
    let background = Probe::default();
    let navigation = Probe::default();
    let live = app.connections[0].live.as_mut().unwrap();
    live.reader.session = Some(Session::fixture(Engine::PostgreSql, background.clone()));
    live.navigation_reader.session = Some(Session::fixture(Engine::PostgreSql, navigation.clone()));
    let ctx = app.ctx.clone();
    app.connections[0]
        .begin_metadata(CatalogScope::Names, &ctx)
        .unwrap();

    let sql = "select *\nfrom tbvideos a";
    app.new_tab(None, String::new(), Some(0));
    app.tab_mut().unwrap().editor.text = sql.into();
    let query = app.active;
    ctrl_click_in_editor(&mut app, sql, "tbvideos");
    app.poll_catalogs();
    assert_eq!(app.active, query);
    let lookup = CatalogScope::Lookup {
        schema: None,
        name: "tbvideos".into(),
    };
    assert_eq!(
        navigation.commands.borrow().as_slice(),
        std::slice::from_ref(&lookup)
    );

    let mut table = DbObject {
        oid: 42,
        name: "tbvideos".into(),
        kind: ObjectKind::Table,
        routine_name: None,
        return_type: None,
        routine_args: None,
        is_domain: false,
        ordered_set: false,
        columns: vec![],
        table_options: None,
        size: None,
        sections: Default::default(),
    };
    navigation
        .replies
        .borrow_mut()
        .push_back(Event::Catalog(fragment(vec![table.clone()])));
    app.poll_catalogs();
    editor_frame(&mut app, vec![]).drop_without_applying_deltas();
    app.poll_catalogs();
    let details = CatalogScope::Object("public".into(), ObjectKind::Table, 42, "tbvideos".into());
    assert_eq!(*navigation.commands.borrow(), [lookup, details]);

    table.columns.push(Column {
        name: "id".into(),
        data_type: "integer".into(),
        nullable: false,
        primary_key: true,
        details: Default::default(),
    });
    navigation
        .replies
        .borrow_mut()
        .push_back(Event::Catalog(fragment(vec![table])));
    app.poll_catalogs();
    editor_frame(&mut app, vec![]).drop_without_applying_deltas();

    assert_ne!(app.active, query);
    assert_eq!(app.tab().unwrap().connection, Some(0));
    assert!(matches!(&app.tab().unwrap().output, Output::Waiting { .. }));
    assert!(
        app.tab()
            .unwrap()
            .object
            .as_ref()
            .unwrap()
            .spec
            .same_object(&explorer::ObjectSpec::relation(&current(&app).catalog, 42).unwrap())
    );
    assert_eq!(*background.commands.borrow(), [CatalogScope::Names]);
    assert_eq!(current(&app).reader.outstanding, Some(CatalogScope::Names));
    assert_eq!(app.tabs[0].editor.text, sql);
    assert!(app.history.is_empty());
}

#[test]
fn late_catalog_cannot_open_an_object_in_another_tab_or_change_its_cache() {
    use database::{Engine, Schema};
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![Profile::default(), Profile::default()],
            ..Default::default()
        }),
    );
    app.sidebar = false;
    for (conn, owner) in app.connections.iter_mut().zip(["compras", "vendas"]) {
        conn.connecting = Some(Session::with_catalog(Catalog {
            default_schema: owner.into(),
            schemas: vec![Schema {
                name: owner.into(),
                ..Default::default()
            }],
            partial: Some([CatalogScope::Roots].into()),
            ..Default::default()
        }));
    }
    app.poll();
    app.new_tab(None, "select 1".into(), Some(0));
    let ctx = app.ctx.clone();
    app.object_action(
        &ctx,
        0,
        Action::Design(Box::new(explorer::Design::new(
            "TABLE",
            Some("compras"),
            None,
        ))),
    );
    assert!(current(&app).reader.action.is_some());
    let source = Probe::default();
    let live = app.connections[0].live.as_mut().unwrap();
    live.reader.session = Some(Session::fixture(Engine::PostgreSql, source.clone()));
    app.poll_catalogs();
    assert_eq!(*source.commands.borrow(), [CatalogScope::Full]);
    app.new_tab(None, "select 2".into(), Some(1));
    let selected = app.active;
    source
        .replies
        .borrow_mut()
        .push_back(Event::Catalog(Catalog {
            default_schema: "compras".into(),
            schemas: vec![Schema {
                name: "compras".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
    app.poll_catalogs();
    assert_eq!(
        (app.active, app.selected, app.tabs.len()),
        (selected, Some(1), 2)
    );
    assert!(current(&app).catalog.loaded(&CatalogScope::Full));
    assert!(
        !app.connections[1]
            .live
            .as_ref()
            .unwrap()
            .catalog
            .loaded(&CatalogScope::Full)
    );
    let wrong = app.connections[1].live.as_ref().unwrap().info.clone();
    assert!(app.connections[0].verify_context(&wrong).is_err());
    let expected = current(&app).info.context.clone();
    for reply in [
        Event::Connected(wrong),
        Event::Catalog(app.connections[1].live.as_ref().unwrap().catalog.clone()),
    ] {
        let reader = &mut app.connections[0].live.as_mut().unwrap().reader;
        reader.outstanding = Some(CatalogScope::Names);
        source.replies.borrow_mut().push_back(reply);
        assert!(reader.receive(&ctx, &expected, None, || panic!()).is_err());
    }
}

#[test]
fn oracle_ddl_invalidates_an_already_queued_catalog_reply() {
    let worker = Probe::default();
    let reader = Reader {
        session: Some(Session::fixture(database::Engine::Oracle, worker.clone())),
        outstanding: Some(CatalogScope::Roots),
        refresh: Some(Refresh::default()),
        ..Default::default()
    };
    worker
        .replies
        .borrow_mut()
        .push_back(Event::Catalog(Catalog::default()));
    let editor = Session::with_catalog(Catalog {
        engine: database::Engine::Oracle,
        ..Default::default()
    });
    let Some(Event::Connected(info)) = editor.try_recv() else {
        panic!()
    };
    let mut live = Live::new(editor, info, &Profile::default());
    live.reader = reader;
    live.queue_oracle_refresh(true);
    assert!(worker.stopped.get());
    assert!(
        live.reader
            .receive(
                &egui::Context::default(),
                &live.info.context,
                None,
                || panic!()
            )
            .unwrap()
            .is_none()
    );
    assert!(!live.reader.active() && live.reader.session.is_none());
    assert!(live.reader.refresh.is_none() && live.reader.refresh_requested);
}

#[test]
fn oracle_f5_is_atomic_coalesced_and_recoverable_after_timeout() {
    use database::{Engine::Oracle, Schema};
    let profile = Profile {
        engine: Oracle,
        ..Default::default()
    };
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    let schema = |name: &str| Schema {
        name: name.into(),
        ..Default::default()
    };
    let mut old = Catalog {
        engine: Oracle,
        default_schema: "APP".into(),
        schemas: vec![schema("APP")],
        sections: [("Antes".into(), vec!["snapshot".into()])].into(),
        ..Default::default()
    };
    let roots = Catalog {
        schemas: vec![schema("APP")],
        sections: Default::default(),
        ..old.clone()
    };
    old.partial = Some(
        [
            CatalogScope::Roots,
            CatalogScope::Group("APP".into(), ObjectKind::Table),
        ]
        .into(),
    );
    app.sidebar = true;
    app.connections[0].open = true;
    app.connections[0].connecting = Some(Session::with_catalog(old));
    app.poll();
    app.connections[0].open_tables_for_test("APP");
    let group = CatalogScope::Group("APP".into(), ObjectKind::Table);
    for attempt in 0..3 {
        let worker = Probe::default();
        let live = app.connections[0].live.as_mut().unwrap();
        live.editor_used = true;
        live.activity.transaction = Transaction::Open;
        live.reader.session = Some(Session::fixture(Oracle, worker.clone()));
        app.refresh(0);
        app.poll();
        assert!(!current(&app).busy());
        assert!(current(&app).replacing_catalog());
        worker
            .replies
            .borrow_mut()
            .push_back(Event::Catalog(roots.clone()));
        app.poll();
        for _ in 0..5 {
            app.refresh(0);
            app.poll();
        }
        assert_eq!(
            *worker.commands.borrow(),
            [CatalogScope::Roots, group.clone()]
        );
        assert!(current(&app).catalog.sections.contains_key("Antes"));
        assert!(
            current(&app)
                .catalog_progress()
                .unwrap()
                .contains("Tabelas")
        );
        match attempt {
            0 => {
                app.connections[0].live.as_mut().unwrap().reader.deadline = Some(Instant::now());
            }
            1 => {
                app.connections[0].live.as_mut().unwrap().cancel_catalog();
                assert!(worker.stopped.get());
                // Even a racing success must not replace the previous view.
                worker
                    .replies
                    .borrow_mut()
                    .push_back(Event::Catalog(roots.clone()));
            }
            _ => worker
                .replies
                .borrow_mut()
                .push_back(Event::Catalog(roots.clone())),
        }
        app.poll();
        let live = current(&app);
        assert!(!live.busy() && !live.loading);
        assert_eq!(live.activity.transaction, Transaction::Open);
        assert_eq!(live.catalog_failed(), attempt < 2);
        assert_eq!(live.reader.session.is_none(), attempt < 2);
        assert_eq!(worker.stopped.get(), attempt < 2);
        assert_eq!(live.catalog.sections.contains_key("Antes"), attempt < 2);
        for _ in 0..3 {
            app.poll();
        }
        assert_eq!(worker.commands.borrow().len(), 2);
    }
    assert!(current(&app).catalog.loaded(&group));
}

fn run_sql(app: &mut App, sql: &str) {
    app.send_sql(app.active.unwrap(), sql.into(), true);
    assert!(matches!(app.tab().unwrap().output, Output::Running(_)));
    wait(app, |l| {
        !l.busy() && !l.loading && !l.reader.refresh_requested
    });
    if let Output::Error(e) = &app.tab().unwrap().output {
        panic!("{sql}: {e}");
    }
    assert!(matches!(app.tab().unwrap().output, Output::Finished(_)));
}

#[test]
#[ignore = "Requires a disposable loopback Oracle service with ORACLE_* settings"]
fn oracle_reader_roundtrip() {
    let var = |k| env::var(k).unwrap();
    let client = env::var("DBEAR_TEST_OCI").ok();
    let profile = Profile {
        engine: database::Engine::Oracle,
        autocommit: false,
        oracle_legacy: client.is_some(),
        oracle_client_dir: client.unwrap_or_default(),
        host: var("ORACLE_HOST"),
        port: var("ORACLE_PORT").parse().unwrap(),
        database: var("ORACLE_SERVICE"),
        user: var("ORACLE_USER"),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.sidebar = true;
    app.connections[0].open = true;
    app.connections[0].connecting = Some(Session::connect(profile, var("ORACLE_PASSWORD"), || {}));
    wait(&mut app, |l| {
        !l.loading && l.catalog.loaded(&CatalogScope::Roots)
    });
    assert!(
        current(&app)
            .catalog
            .schemas
            .iter()
            .all(|s| s.objects.is_empty())
    );
    let owner = current(&app).catalog.default_schema.clone();
    // Only expanded groups are refreshed by DDL. Exercise the same path the
    // explorer uses to display a new table, without loading every schema.
    app.connections[0].open_tables_for_test(&owner);
    let group = CatalogScope::Group(owner.clone(), ObjectKind::Table);
    app.connections[0]
        .begin_metadata(group.clone(), &ctx)
        .unwrap();
    wait(&mut app, |l| !l.loading && l.catalog.loaded(&group));
    let table = format!("DBEAR_READER_{}", std::process::id());
    let find = |app: &App| {
        current(app)
            .catalog
            .schemas
            .iter()
            .find(|s| s.name == owner)
            .and_then(|s| s.objects.iter().find(|o| o.name == table))
            .map(|o| (o.oid, o.columns.len()))
    };
    app.new_tab(None, String::new(), Some(0));
    run_sql(
        &mut app,
        &format!("CREATE TABLE {table} (id NUMBER PRIMARY KEY)"),
    );
    let (oid, cols) = find(&app).unwrap();
    assert_eq!(cols, 0);
    assert!(!current(&app).catalog.loaded(&CatalogScope::Names));
    let scope = CatalogScope::Object(owner.clone(), ObjectKind::Table, oid, table.clone());
    app.connections[0]
        .begin_metadata(scope.clone(), &ctx)
        .unwrap();
    wait(&mut app, |l| !l.loading);
    assert_eq!(find(&app), Some((oid, 1)));
    let spec = explorer::ObjectSpec::relation(&current(&app).catalog, oid).unwrap();
    app.open_object(0, spec, None);
    wait(&mut app, |l| !l.busy() && !l.loading);
    app.new_tab(None, String::new(), Some(0));
    run_sql(
        &mut app,
        &format!("ALTER TABLE {table} ADD extra VARCHAR2(50)"),
    );
    assert_eq!(find(&app), Some((oid, 2)));
    run_sql(&mut app, &format!("INSERT INTO {table} (id) VALUES (1)"));
    assert_eq!(current(&app).activity.transaction, Transaction::Open);
    let start = Instant::now();
    app.refresh(0);
    app.poll();
    assert!(current(&app).reader.active() && !current(&app).busy());
    for _ in 0..10 {
        app.refresh(0);
    }
    assert!(!current(&app).reader.refresh_requested);
    app.tab_mut().unwrap().editor =
        sql_editor::SqlEditor::new("SELECT LEVEL FROM dual CONNECT BY LEVEL <= 300");
    app.execute(false);
    assert!(matches!(app.tab().unwrap().output, Output::Running(_)));
    wait(&mut app, |l| !l.busy());
    println!(
        "SQL during F5 {:?}, reader active={}",
        start.elapsed(),
        current(&app).reader.active()
    );
    wait(&mut app, |l| !l.loading);
    assert!(current(&app).catalog.loaded(&scope));
    assert!(!current(&app).catalog.loaded(&CatalogScope::Full));
    assert!(matches!(&app.tab().unwrap().output, Output::Finished(r) if r.cursor.is_some()));
    app.refresh(0);
    wait(&mut app, |l| !l.loading && !l.reader.refresh_requested);
    app.tab_mut().unwrap().fetch = Some(Fetch::Next);
    wait(&mut app, |l| !l.busy());
    assert!(
        matches!(&app.tab().unwrap().output, Output::Finished(r) if r.sets[0].rows.len() == 200)
    );
    assert_eq!(current(&app).activity.transaction, Transaction::Open);
    run_sql(&mut app, "ROLLBACK");
    run_sql(&mut app, &format!("SELECT COUNT(*) FROM {table}"));
    assert!(
        matches!(&app.tab().unwrap().output, Output::Finished(r) if r.sets[0].rows[0][0].as_deref() == Some("0"))
    );
    app.refresh(0);
    app.poll();
    app.connections[0].live.as_mut().unwrap().cancel_catalog();
    let start = Instant::now();
    while !current(&app).reader.failed {
        app.poll();
        assert!(start.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(find(&app), Some((oid, 2)));
    assert!(current(&app).reader.session.is_none());
    app.refresh(0);
    wait(&mut app, |l| !l.loading && !l.reader.refresh_requested);
    assert!(current(&app).catalog.loaded(&scope));
    run_sql(&mut app, "ALTER SESSION SET CURRENT_SCHEMA = SYSTEM");
    assert_eq!(current(&app).catalog.default_schema, owner);
    run_sql(
        &mut app,
        &format!("ALTER SESSION SET CURRENT_SCHEMA = {owner}"),
    );
    assert_eq!(current(&app).catalog.default_schema, owner);
    run_sql(&mut app, &format!("DROP TABLE {table} PURGE"));
    assert!(find(&app).is_none());
    app.refresh(0);
    wait(&mut app, |l| !l.loading && !l.reader.refresh_requested);
    assert!(!current(&app).catalog.loaded(&CatalogScope::Names));
    run_sql(&mut app, "SET ROLE NONE");
    app.connections[0]
        .begin_metadata(CatalogScope::Sections, &ctx)
        .unwrap();
    wait(&mut app, |l| !l.loading);
    assert!(
        current(&app)
            .catalog
            .sections
            .get("Papéis")
            .is_none_or(Vec::is_empty)
    );
}

fn wait(app: &mut App, ready: impl Fn(&Live) -> bool) {
    let start = Instant::now();
    loop {
        app.poll();
        assert!(app.notice.is_none(), "{:?}", app.notice);
        if app.connections[0].live.as_ref().is_some_and(&ready) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_catalog_lock_does_not_delay_sql() {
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
    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = Session::connect(profile.clone(), var("PGPASSWORD"), move || {
        let _ = tx.send(());
    });
    let next = || {
        rx.recv_timeout(Duration::from_secs(60)).unwrap();
        holder.try_recv().unwrap()
    };
    assert!(matches!(next(), Event::Connected(_)));
    let execute = |sql: &str| {
        holder.send(Command::Execute(sql.into())).unwrap();
        match next() {
            Event::Finished(r) => r,
            other => panic!("{other:?}"),
        }
    };
    let schema = format!("dbear_perf_{}", std::process::id());
    execute(&format!(
        "CREATE SCHEMA {schema}; DO $$ BEGIN FOR n IN 1..1000 LOOP EXECUTE format('CREATE TABLE {schema}.t%s (id int PRIMARY KEY, a text, b int, c numeric, d text)',n); END LOOP; END $$"
    ));
    let profile = Profile {
        schema: schema.clone(),
        ..profile
    };
    app.connections[0].profile = profile.clone();
    app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));
    wait(&mut app, |_| true);
    assert!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .reader
            .session
            .is_none()
    );
    let fetch = |app: &mut App, scope: CatalogScope| {
        let start = Instant::now();
        app.connections[0]
            .begin_metadata(scope.clone(), &ctx)
            .unwrap();
        wait(app, |l| !l.loading);
        println!("{scope:?} {:?}", start.elapsed());
    };
    fetch(&mut app, CatalogScope::Roots);
    assert!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .catalog
            .schemas
            .iter()
            .all(|s| s.objects.is_empty())
    );
    fetch(
        &mut app,
        CatalogScope::Group(schema.clone(), ObjectKind::Table),
    );
    let objects = &app.connections[0]
        .live
        .as_ref()
        .unwrap()
        .catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)
        .unwrap()
        .objects;
    assert_eq!(objects.len(), 1000);
    assert!(
        objects
            .iter()
            .all(|o| o.columns.is_empty() && o.sections.is_empty() && o.size.is_none())
    );
    let oid = objects[0].oid;
    let name = objects[0].name.clone();
    fetch(&mut app, CatalogScope::Sizes(vec![oid]));
    fetch(
        &mut app,
        CatalogScope::Object(schema.clone(), ObjectKind::Table, oid, name.clone()),
    );
    // A foreign-key link can point at another relation whose projection
    // has not been loaded. The inspector must wait for that one relation.
    let other = app.connections[0]
        .live
        .as_ref()
        .unwrap()
        .catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)
        .unwrap()
        .objects[1]
        .oid;
    app.open_relation(0, other);
    assert!(app.tab().is_none());
    wait(&mut app, |l| {
        !l.busy() && !l.loading && l.reader.action.is_none()
    });
    assert!(matches!(app.tab().unwrap().output, Output::Finished(_)));
    app.close_tab(app.active.unwrap(), true);
    fetch(&mut app, CatalogScope::Names);
    let table = app.connections[0]
        .live
        .as_ref()
        .unwrap()
        .catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)
        .unwrap()
        .objects
        .iter()
        .find(|o| o.oid == oid && o.kind == ObjectKind::Table)
        .unwrap();
    assert!(table.size.is_some() && table.columns.len() == 5 && table.columns[0].primary_key);
    fetch(&mut app, CatalogScope::Sections);
    fetch(&mut app, CatalogScope::Full);
    execute(&format!(
        "BEGIN; LOCK TABLE {schema}.{name} IN ACCESS EXCLUSIVE MODE"
    ));
    app.connections[0]
        .begin_metadata(CatalogScope::Full, &ctx)
        .unwrap();
    let start = Instant::now();
    let blocked = "SELECT EXISTS (SELECT FROM pg_locks WHERE NOT granted AND pg_backend_pid() = ANY(pg_blocking_pids(pid)))";
    while execute(blocked).sets[0].rows[0][0].as_deref() != Some("t") {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    let start = Instant::now();
    app.new_tab(None, "SELECT 42".into(), Some(0));
    app.execute(false);
    assert!(matches!(app.tab().unwrap().output, Output::Running(_)));
    wait(&mut app, |l| !l.busy());
    assert!(app.connections[0].live.as_ref().unwrap().loading);
    let Output::Finished(result) = &app.tab().unwrap().output else {
        panic!("editor blocked")
    };
    assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("42"));
    println!("SQL during catalog lock {:?}", start.elapsed());
    execute("ROLLBACK");
    wait(&mut app, |l| !l.loading);
    let live = app.connections[0].live.as_mut().unwrap();
    live.reader.idle_since = Some(Instant::now() - Duration::from_secs(61));
    app.poll();
    assert!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .reader
            .session
            .is_none()
    );
    execute(&format!("DROP SCHEMA {schema} CASCADE"));
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL with PG* variables"]
fn postgres_catalog_ctrl_click_loads_only_the_target_while_names_are_busy() {
    let var = |name| env::var(name).unwrap();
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
    let (tx, rx) = std::sync::mpsc::channel();
    let holder = Session::connect(profile.clone(), var("PGPASSWORD"), move || {
        let _ = tx.send(());
    });
    let next = || {
        rx.recv_timeout(Duration::from_secs(30)).unwrap();
        holder.try_recv().unwrap()
    };
    assert!(matches!(next(), Event::Connected(_)));
    let execute = |sql: &str| {
        holder.send(Command::Execute(sql.into())).unwrap();
        let reply = next();
        assert!(matches!(reply, Event::Finished(_)), "{sql}: {reply:?}");
    };
    let schema = format!("dbear_link_{}", std::process::id());
    execute(&format!("CREATE SCHEMA {schema}"));
    let tested = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        execute(&format!(
            "CREATE TABLE {schema}.tbvideos (id int PRIMARY KEY, titulo text); \
             CREATE TABLE {schema}.untargeted (id int PRIMARY KEY)"
        ));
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
        app.sidebar = false;
        app.connections[0].connecting = Some(Session::connect(profile, var("PGPASSWORD"), || {}));
        wait(&mut app, |_| true);
        app.connections[0]
            .begin_metadata(CatalogScope::Roots, &ctx)
            .unwrap();
        wait(&mut app, |live| live.catalog.loaded(&CatalogScope::Roots));
        assert!(
            current(&app)
                .catalog
                .schemas
                .iter()
                .all(|schema| schema.objects.is_empty())
        );

        let background = Probe::default();
        app.connections[0].live.as_mut().unwrap().reader.session = Some(Session::fixture(
            database::Engine::PostgreSql,
            background.clone(),
        ));
        app.connections[0]
            .begin_metadata(CatalogScope::Names, &ctx)
            .unwrap();

        let sql = "select *\nfrom tbvideos a";
        app.new_tab(None, String::new(), Some(0));
        app.tab_mut().unwrap().editor.text = sql.into();
        let query = app.active;
        ctrl_click_in_editor(&mut app, sql, "tbvideos");
        app.poll_catalogs();
        let lookup = CatalogScope::Lookup {
            schema: None,
            name: "tbvideos".into(),
        };
        assert_eq!(
            current(&app).navigation_reader.outstanding,
            Some(lookup.clone())
        );
        wait(&mut app, |live| live.catalog.loaded(&lookup));
        assert_eq!(app.active, query);
        let lookup_objects: Vec<_> = current(&app)
            .catalog
            .schemas
            .iter()
            .flat_map(|schema| &schema.objects)
            .collect();
        let [table] = lookup_objects.as_slice() else {
            panic!("A busca pelo nome deve carregar só tbvideos");
        };
        assert_eq!(table.name, "tbvideos");
        assert!(table.columns.is_empty());
        let oid = table.oid;
        let details =
            CatalogScope::Object(schema.clone(), ObjectKind::Table, oid, "tbvideos".into());
        editor_frame(&mut app, vec![]).drop_without_applying_deltas();
        app.poll_catalogs();
        assert_eq!(
            current(&app).navigation_reader.outstanding,
            Some(details.clone())
        );
        wait(&mut app, |live| live.catalog.loaded(&details));
        editor_frame(&mut app, vec![]).drop_without_applying_deltas();
        let inspector = app.active;
        assert_ne!(inspector, query);
        assert_eq!(app.tab().unwrap().connection, Some(0));
        let catalog = &current(&app).catalog;
        let expected = explorer::ObjectSpec::relation(catalog, oid).unwrap();
        assert!(
            app.tab()
                .unwrap()
                .object
                .as_ref()
                .unwrap()
                .spec
                .same_object(&expected)
        );
        let columns = &catalog
            .schemas
            .iter()
            .find(|s| s.name == schema)
            .unwrap()
            .objects[0]
            .columns;
        assert_eq!(
            columns
                .iter()
                .map(|col| col.name.as_str())
                .collect::<Vec<_>>(),
            ["id", "titulo"]
        );

        app.activate(query);
        ctrl_click_in_editor(&mut app, sql, "tbvideos");
        assert_eq!(app.active, inspector);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(*background.commands.borrow(), [CatalogScope::Names]);
        assert_eq!(current(&app).reader.outstanding, Some(CatalogScope::Names));
        assert!(!current(&app).catalog.loaded(&CatalogScope::Names));
        assert_eq!(app.tabs[0].editor.text, sql);
        assert!(matches!(app.tabs[0].output, Output::Idle) && app.history.is_empty());
    }));
    execute(&format!("DROP SCHEMA {schema} CASCADE"));
    if let Err(failure) = tested {
        std::panic::resume_unwind(failure);
    }
}

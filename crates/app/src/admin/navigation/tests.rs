use super::*;
use crate::provider::Session;
use database::{Column, Command, DatabaseSession, Event, Profile, Schema, WorkspaceContext};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

fn owner(engine: Engine) -> SessionContext {
    WorkspaceContext {
        engine,
        schema: "App".into(),
        ..Default::default()
    }
    .into()
}

fn row(cells: &[&str]) -> ResultSet {
    ResultSet {
        rows: vec![cells.iter().map(|s| Some((*s).to_owned())).collect()],
        ..Default::default()
    }
}

fn object(kind: Kind, name: &str, oid: u32) -> DbObject {
    DbObject {
        kind,
        name: name.into(),
        oid,
        routine_name: None,
        routine_args: None,
        return_type: None,
        is_domain: false,
        ordered_set: false,
        columns: vec![],
        size: None,
        sections: Default::default(),
        table_options: None,
    }
}

fn catalog(objects: Vec<DbObject>) -> Catalog {
    Catalog {
        default_schema: "App".into(),
        schemas: vec![Schema {
            name: "App".into(),
            objects,
        }],
        ..Default::default()
    }
}

#[test]
fn mssql_access_opens_the_original_routine_without_offering_table_data() {
    let sql_server = Engine::SqlServer;
    let access = row(&[
        "App",
        "run",
        "analyst",
        "EXECUTE",
        "GRANT",
        "dbo",
        "",
        "SQL_STORED_PROCEDURE",
        "0",
        "152",
    ]);
    let target = target(Report::Access, sql_server, &access, 0, &owner(sql_server)).unwrap();
    assert!(!target.pages().contains(&"Dados"));
    assert!(target.object.matches(&object(Kind::Procedure, "run", 152)));
    assert!(!target.object.matches(&object(Kind::Table, "run", 152)));
    assert!(!target.object.matches(&object(Kind::Procedure, "run", 154)));
    assert_eq!(target.resolve(None).unwrap().1, Some("Permissões"));
}

#[test]
fn foreign_key_drilldown_and_related_links_reject_remote_or_vanished_targets() {
    let pg = Engine::PostgreSql;
    let ora = Engine::Oracle;
    let mut table = object(Kind::Table, "R", 23);
    table
        .sections
        .insert("Chaves estrangeiras".into(), vec!["fk A".into()]);
    let missing = object(Kind::Table, "R", 23);
    let catalog = catalog(vec![table.clone()]);
    let constraint = target(
        Report::Constraints,
        pg,
        &row(&["R", "fk A", "f"]),
        0,
        &owner(pg),
    )
    .unwrap();
    let Action::Inspect { spec, .. } = constraint.inspector(&catalog, &table, None).unwrap() else {
        panic!()
    };
    assert!(
        matches!(spec.target(&catalog),Some(Node::Item(group,"fk A")) if group.label=="Chaves estrangeiras")
    );
    assert!(constraint.inspector(&catalog, &missing, None).is_err());
    let mut dependency = row(&["FK", "R", "fk A", "App", "Parent", "TABLE", "REMOTE"]);
    let reference = |data: &ResultSet| {
        target(Report::Dependencies, ora, data, 0, &owner(ora))
            .unwrap()
            .resolve(Some("Referência"))
    };
    assert!(reference(&dependency).is_none());
    dependency.rows[0][6] = None;
    let (related, _) = reference(&dependency).unwrap();
    assert!(related.object.matches(&object(Kind::Table, "Parent", 21)));
    assert!(!related.object.matches(&object(Kind::View, "Parent", 21)));
    let (parent, _) = target(
        Report::Partitions,
        pg,
        &row(&["App", "child", "App", "Parent"]),
        0,
        &owner(pg),
    )
    .unwrap()
    .resolve(Some("Tabela pai"))
    .unwrap();
    assert_eq!(parent.object.name, "Parent");
}

#[test]
fn name_column_decides_between_index_table_and_reference() {
    let pg = Engine::PostgreSql;
    let ora = Engine::Oracle;
    let clicked = |engine, report, values: &[&str], column| {
        let (object, page) =
            target(report, engine, &row(values), 0, &owner(engine))?.for_cell(column)?;
        object.resolve(page).map(|(t, page)| (t.object.name, page))
    };
    let index = ["App", "x_idx", "x"];
    assert_eq!(
        clicked(pg, Report::Indexes, &index, 1),
        Some(("x_idx".into(), None))
    );
    assert_eq!(
        clicked(pg, Report::Indexes, &index, 2),
        Some(("x".into(), None))
    );
    assert_eq!(clicked(ora, Report::Indexes, &index, 2), None);
    let mysql = Engine::MySql;
    assert_eq!(
        clicked(mysql, Report::Indexes, &index, 2),
        Some(("x".into(), None))
    );
    let mysql_index = target(Report::Indexes, mysql, &row(&index), 0, &owner(mysql)).unwrap();
    assert!(matches!(mysql_index.child,Some(Child::Item("Índices",n)) if n == "x_idx"));
    assert_eq!(
        clicked(mysql, Report::Code, &["tick", "EVENT"], 0),
        Some(("tick".into(), None))
    );
    assert_eq!(
        clicked(ora, Report::Partitions, &["App", "x", "p1"], 2),
        Some(("x".into(), Some("Partições")))
    );
    assert_eq!(
        clicked(ora, Report::Partitions, &["App", "x", "p1"], 1),
        Some(("x".into(), None))
    );
    assert_eq!(
        clicked(pg, Report::Structure, &["x", "col"], 0),
        Some(("x".into(), None))
    );
    let dependency = ["FK", "x", "x_fk", "App", "y", "TABLE", "REMOTE"];
    assert_eq!(clicked(ora, Report::Dependencies, &dependency, 4), None);
    assert_eq!(
        clicked(pg, Report::Dependencies, &dependency[..6], 4),
        Some(("y".into(), None))
    );
    assert_eq!(clicked(pg, Report::Dependencies, &dependency[..6], 3), None);
}

#[test]
fn links_require_matching_schema_kind_and_signature() {
    let pg = Engine::PostgreSql;
    let ora = Engine::Oracle;
    let pg_row = |report, cells: &[&str]| target(report, pg, &row(cells), 0, &owner(pg));
    assert_eq!(open_columns(Report::Structure, pg), [0, 1]);
    assert_eq!(open_columns(Report::Partitions, ora), [1, 2]);
    assert!(pg_row(Report::Tables, &["APP", "x"]).is_none());
    assert!(pg_row(Report::Tables, &["App", ""]).is_none());
    assert!(pg_row(Report::Roles, &["user"]).is_none());
    assert!(
        pg_row(Report::Partitions, &["App", "p", "other", "parent"])
            .unwrap()
            .resolve(Some("Tabela pai"))
            .is_none()
    );
    assert!(
        pg_row(
            Report::Dependencies,
            &["FK", "p", "fk", "other", "parent", "TABLE"]
        )
        .unwrap()
        .resolve(Some("Referência"))
        .is_none()
    );
    let index = target(
        Report::Indexes,
        ora,
        &row(&["App", "idx", "t", "", "", "", "", "", "", "", "", "other"]),
        0,
        &owner(ora),
    )
    .unwrap();
    assert!(index.resolve(Some("Tabela")).is_none());
    let call = pg_row(Report::Code, &["Mixed", "v integer", "irrelevant"]).unwrap();
    let mut first = object(Kind::Function, "\"Mixed\"(v text)", 12);
    first.routine_name = Some("Mixed".into());
    let mut second = first.clone();
    second.name = "\"Mixed\"(v integer)".into();
    second.oid = 21;
    let catalog = catalog(vec![object(Kind::Table, "Mixed", 2), first, second]);
    assert_eq!(call.identify(&catalog).unwrap().unwrap().oid, 21);
    let access = pg_row(Report::Access, &["App", "Mixed"]).unwrap();
    assert!(
        access
            .identify(&catalog)
            .unwrap()
            .is_some_and(|o| o.kind == Kind::Table)
    );
    assert!(
        call.identify(&Catalog {
            default_schema: "Other".into(),
            ..catalog
        })
        .is_err()
    );
}

#[derive(Default, Clone)]
struct Probe {
    cancelled: Rc<Cell<bool>>,
    sent: Rc<RefCell<Vec<CatalogScope>>>,
    results: Rc<RefCell<VecDeque<Event>>>,
}
impl DatabaseSession for Probe {
    fn send(&self, cmd: Command) -> Result<(), String> {
        let Command::LoadMetadata(scope) = cmd else {
            panic!("expected metadata only")
        };
        self.sent.borrow_mut().push(scope);
        Ok(())
    }
    fn send_with_autocommit(&self, _: Command, _: bool) -> Result<(), String> {
        panic!("unexpected user SQL")
    }
    fn try_recv(&self) -> Option<Event> {
        self.results.borrow_mut().pop_front()
    }
    fn cancel(&self) {
        self.cancelled.set(true);
    }
}

fn fixture() -> (App, Target, Probe) {
    let mut app = App::new(
        &egui::Context::default(),
        Ok(settings::Settings {
            profiles: vec![Profile::default()],
            ..Default::default()
        }),
    );
    app.settings_writer = None;
    app.sidebar = false;
    app.connections[0].connecting = Some(Session::with_catalog(Catalog {
        partial: Some([CatalogScope::Roots].into()),
        ..catalog(vec![])
    }));
    app.poll();
    app.open_admin(0);
    let live = app.connections[0].live.as_mut().unwrap();
    let owner = live.info.context.clone();
    let probe = Probe::default();
    live.navigation_reader =
        Reader::link_fixture(Session::fixture(Engine::PostgreSql, probe.clone()));
    let data = row(&["t'\"Mixed", "a"]);
    let item = target(Report::Structure, Engine::PostgreSql, &data, 0, &owner).unwrap();
    let center = app.tab_mut().unwrap().admin.as_mut().unwrap();
    center.data = Some(data);
    center.report = Report::Structure;
    center.owner = Some(owner);
    center.refresh = false;
    (app, item, probe)
}

#[test]
fn resolves_when_the_explorer_never_loaded_roots() {
    let (mut app, item, probe) = fixture();
    let live = app.connections[0].live.as_mut().unwrap();
    live.catalog.schemas.clear();
    live.catalog.partial = Some(Default::default());
    app.navigate_admin(0, item.clone(), Some("Tabela"));
    assert_eq!(*probe.sent.borrow(), [CatalogScope::Roots]);
    probe
        .results
        .borrow_mut()
        .push_back(Event::Catalog(catalog(vec![])));
    app.poll_admin_navigation();
    assert_eq!(*probe.sent.borrow(), [CatalogScope::Roots, item.lookup()]);
    let table = object(Kind::Table, &item.object.name, 42);
    for _ in 0..2 {
        probe
            .results
            .borrow_mut()
            .push_back(Event::Catalog(catalog(vec![table.clone()])));
        app.poll_admin_navigation();
    }
    assert!(app.notice.is_none(), "{:?}", app.notice);
    assert!(
        app.connections[0]
            .live
            .as_ref()
            .unwrap()
            .catalog
            .loaded(&CatalogScope::Roots)
    );
    assert_eq!(
        app.tab().unwrap().object.as_ref().unwrap().spec.title,
        table.name
    );
}

#[test]
fn lookup_opens_the_exact_column_and_reuses_the_inspector() {
    let (mut app, item, probe) = fixture();
    let original = app.active;
    let mut table = object(Kind::Table, &item.object.name, 42);
    app.navigate_admin(0, item.clone(), None);
    assert_eq!(*probe.sent.borrow(), [item.lookup()]);
    probe
        .results
        .borrow_mut()
        .push_back(Event::Catalog(catalog(vec![table.clone()])));
    app.poll_admin_navigation();
    assert_eq!(app.active, original);
    assert_eq!(
        probe.sent.borrow().last(),
        Some(&CatalogScope::Object(
            "App".into(),
            Kind::Table,
            42,
            table.name.clone()
        ))
    );
    table.columns.push(Column {
        name: "a".into(),
        data_type: "integer".into(),
        nullable: true,
        primary_key: false,
        details: Default::default(),
    });
    probe
        .results
        .borrow_mut()
        .push_back(Event::Catalog(catalog(vec![table.clone()])));
    app.poll_admin_navigation();
    assert!(app.notice.is_none(), "{:?}", app.notice);
    let tab = app.tab().unwrap();
    let inspector = tab.id;
    let spec = &tab.object.as_ref().unwrap().spec;
    assert!(
        matches!(spec.target(&app.connections[0].live.as_ref().unwrap().catalog),Some(Node::Column(_,obj,col)) if obj.oid==42 && col.name=="a")
    );
    app.activate(original);
    app.connections[0].live.as_mut().unwrap().navigation_reader =
        Reader::link_fixture(Session::fixture(Engine::PostgreSql, probe.clone()));
    app.navigate_admin(0, item, None);
    for _ in 0..2 {
        probe
            .results
            .borrow_mut()
            .push_back(Event::Catalog(catalog(vec![table.clone()])));
        app.poll_admin_navigation();
    }
    assert_eq!(app.active, Some(inspector));
}

#[test]
fn switch_reconnect_and_recreation_invalidate_pending_navigation() {
    for change in 0..3 {
        let (mut app, item, probe) = fixture();
        let original = app.active;
        app.navigate_admin(0, item.clone(), None);
        assert!(
            app.tab()
                .unwrap()
                .admin
                .as_ref()
                .unwrap()
                .navigation
                .pending()
        );
        match change {
            0 => {
                app.activate(None);
                app.activate(original);
            }
            1 => app.connections[0].live.as_mut().unwrap().info.context = owner(Engine::PostgreSql),
            _ => {
                for oid in [42, 99] {
                    probe
                        .results
                        .borrow_mut()
                        .push_back(Event::Catalog(catalog(vec![object(
                            Kind::Table,
                            &item.object.name,
                            oid,
                        )])));
                    app.poll_admin_navigation();
                }
                assert!(app.notice.as_deref().is_some_and(|s| s.contains(CHANGED)));
            }
        }
        app.poll_admin_navigation();
        assert_eq!(app.active, original);
        assert!(
            !app.tab()
                .unwrap()
                .admin
                .as_ref()
                .unwrap()
                .navigation
                .pending()
        );
        if change < 2 {
            assert!(probe.cancelled.get());
        }
        assert!(
            !app.connections[0]
                .live
                .as_ref()
                .unwrap()
                .catalog
                .loaded(&item.lookup())
        );
    }
}

//! Opt-in integration tests on a disposable loopback server.
use database::{Command, Event, Profile, QueryResult, TlsMode};
use restgo_postgres::Session;
use std::{env, sync::mpsc, time::Duration};

#[test]
fn object_drafts_follow_tabs_and_cannot_run_as_sql_or_close_silently() {
    use super::Designer;
    use crate::model::{App, Dialog};
    let mut app = App::new(&egui::Context::default(), Ok(settings::Settings::default()));
    let draft = |app: &mut App, kind: &'static str| {
        app.add_tab(kind.into(), String::new(), Some(0), None);
        let tab = app.tab_mut().unwrap();
        let mut form = Designer::new(
            explorer::Design::new(kind, Some("public"), None),
            egui::Id::unique(tab.id),
        );
        form.name = "itens".into();
        tab.design = Some(Box::new(form));
        tab.id
    };
    let table = draft(&mut app, "TABLE");
    let view = draft(&mut app, "VIEW");
    app.activate(Some(table));
    assert!(app.tab().unwrap().dirty());
    app.execute(true);
    assert!(app.dialog.is_none() && app.history.is_empty());
    app.close_tab(table, false);
    assert!(matches!(app.dialog.take(),Some(Dialog::Discard(id)) if id==table));
    assert_eq!(app.tab().unwrap().design.as_ref().unwrap().name, "itens");
    app.revert_design();
    assert_eq!(app.active, Some(view));
    assert_eq!(
        app.tab().unwrap().design.as_ref().unwrap().spec.kind,
        "VIEW"
    );
}

pub(super) fn run(test: impl FnOnce(&dyn Fn(&str) -> QueryResult)) {
    run_with_catalog(|exec, _| test(exec));
}

pub(super) fn run_with_catalog(
    test: impl FnOnce(&dyn Fn(&str) -> QueryResult, &dyn Fn() -> database::Catalog),
) {
    let host = env::var("PGHOST").unwrap();
    assert_eq!(host, "127.0.0.1", "Use PostgreSQL descartável em loopback.");
    let profile = Profile {
        host,
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        user: env::var("PGUSER").unwrap(),
        tls: match env::var("PGSSLMODE").as_deref() {
            Ok("disable") => TlsMode::Disable,
            Ok("require") => TlsMode::Require,
            _ => TlsMode::VerifyFull,
        },
        ca_file: env::var("PGSSLROOTCERT").unwrap_or_default(),
        ..Profile::default()
    };
    let (tx, rx) = mpsc::channel();
    let session = Session::connect(profile, env::var("PGPASSWORD").unwrap(), move || {
        let _ = tx.send(());
    });
    let next = || {
        rx.recv_timeout(Duration::from_secs(12)).unwrap();
        session.try_recv().unwrap()
    };
    assert!(matches!(next(), Event::Connected(_)));
    let execute = |sql: &str| {
        session.send(Command::Execute(sql.to_owned())).unwrap();
        match next() {
            Event::Finished(r) => r,
            e => panic!("{e:?}\n{sql}"),
        }
    };
    let load = || {
        session.send(Command::LoadCatalog).unwrap();
        match next() {
            Event::Catalog(catalog) => catalog,
            event => panic!("{event:?}"),
        }
    };
    execute("BEGIN");
    test(&execute, &load);
    execute("ROLLBACK");
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL instance"]
fn new_table_with_inline_constraint_and_index() {
    use super::{Child, Designer, RelationForm};
    run(|exec| {
        exec("CREATE SCHEMA designer_nested");
        let mut d = Designer::new(
            explorer::Design::new("TABLE", Some("designer_nested"), None),
            egui::Id::unique("nested"),
        );
        d.name = "Clientes da loja".into();
        for (kind, name) in [("INDEX", "indice de nome"), ("CONSTRAINT", "nome único")] {
            let mut form = RelationForm::new(kind);
            form.preselect("nome");
            d.children.push(Child {
                kind,
                name: name.into(),
                form,
            });
        }
        exec(&d.sql(&database::Catalog::default()).unwrap());
        let q =
            exec("SELECT count(*) FROM pg_catalog.pg_indexes WHERE schemaname='designer_nested'");
        assert_eq!(q.sets[0].rows[0][0].as_deref(), Some("3"));
    });
}

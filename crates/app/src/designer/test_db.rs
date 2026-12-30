//! Opt-in integration tests on a disposable loopback server.
use crate::model::pg_test_schema as support;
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
    app.toggle_tab_pin(table);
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
    run_with_catalog("", |exec, _| test(exec));
}

fn profile() -> Profile {
    let host = env::var("PGHOST").unwrap();
    assert_eq!(host, "127.0.0.1", "Use PostgreSQL descartável em loopback.");
    Profile {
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
    }
}

pub(super) fn run_with_catalog(
    schema: &str,
    test: impl FnOnce(&dyn Fn(&str) -> QueryResult, &dyn Fn() -> database::Catalog),
) {
    let (tx, rx) = mpsc::channel();
    let password = env::var("PGPASSWORD").unwrap();
    let mut profile = profile();
    let _namespace = (!schema.is_empty())
        .then(|| support::TestSchema::create(&profile, password.clone(), schema));
    profile.schema = schema.into();
    let session = Session::connect(profile, password, move || {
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
fn table_drop_rechecks_oid_and_preserves_the_user_transaction() {
    use crate::model::{App, Output};
    let wait = |app: &mut App| {
        let start = std::time::Instant::now();
        loop {
            app.poll();
            assert!(app.notice.is_none(), "{:?}", app.notice);
            if app.connections[0].live.as_ref().is_some_and(|l| !l.busy())
                && app.tabs.iter().all(|t| !t.running())
            {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(12));
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let query = |app: &mut App, sql: &str| {
        app.new_tab(None, sql.into(), Some(0));
        app.execute(true);
        wait(app);
        let Output::Finished(result) = &app.tab().unwrap().output else {
            panic!("Failed to execute {sql}");
        };
        result.sets[0].rows[0][0].clone().unwrap()
    };
    run(|other| {
        let name = format!("dbear\"drop_{}", std::process::id());
        let table = super::qualified("public", &name).unwrap();
        let old = format!("dbear_old_{}", std::process::id());
        other(&format!("CREATE TABLE {table} AS SELECT 1 AS id; COMMIT"));
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![profile()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting = Some(crate::provider::Session::connect(
            profile(),
            env::var("PGPASSWORD").unwrap(),
            || {},
        ));
        wait(&mut app);
        // The designer needs column identities, unlike an editor-only login.
        app.connections[0].live.as_mut().unwrap().refresh().unwrap();
        wait(&mut app);
        let catalog = &app.connections[0].live.as_ref().unwrap().catalog;
        let spec = explorer::ObjectSpec::created(catalog, "TABLE", "public", &name).unwrap();
        let col = spec.selected_item(catalog, "Colunas", "id").unwrap();
        let drop_column = col.change(catalog, false).unwrap();
        let action = spec.change(catalog, false).unwrap();
        let explorer::Action::Change(mut rename) = spec.change(catalog, true).unwrap() else {
            panic!("expected table rename");
        };
        rename.new_name = Some(format!("dbear_renamed_{}", std::process::id()));
        app.object_action(&ctx, 0, drop_column);
        wait(&mut app);
        other(&format!(
            "ALTER TABLE {table} RENAME COLUMN id TO prior_id; ALTER TABLE {table} ADD COLUMN id integer DEFAULT 1"
        ));
        app.save_design(true);
        wait(&mut app);
        assert!(
            app.tab()
                .unwrap()
                .design
                .as_ref()
                .unwrap()
                .error
                .as_deref()
                .unwrap()
                .contains("coluna")
        );
        assert_eq!(
            other(&format!("SELECT prior_id, id FROM {table}")).sets[0].rows[0].len(),
            2
        );
        app.close_tab(app.active.unwrap(), true);
        app.object_action(&ctx, 0, action);
        wait(&mut app);
        let draft_id = app.active;

        other(&format!(
            "SET lock_timeout = '2s'; ALTER TABLE {table} RENAME TO {old};
             CREATE TABLE {table} AS SELECT 2 AS id"
        ));
        let txid = query(&mut app, "BEGIN; SELECT pg_catalog.txid_current()");
        app.activate(draft_id);
        app.save_design(true);
        wait(&mut app);
        let draft = app.tab().unwrap().design.as_ref().unwrap();
        assert!(draft.error.as_ref().unwrap().contains("mudou"));
        for change in [
            explorer::Action::Change(rename),
            explorer::Action::Maintenance {
                title: "Esvaziar",
                sql: format!("TRUNCATE TABLE {table};"),
                object: Some(spec.clone()),
            },
        ] {
            app.close_tab(app.active.unwrap(), true);
            app.object_action(&ctx, 0, change);
            wait(&mut app);
            app.save_design(true);
            wait(&mut app);
            let draft = app.tab().unwrap().design.as_ref().unwrap();
            assert!(draft.error.as_ref().unwrap().contains("mudou"));
        }
        assert_eq!(query(&mut app, "SELECT pg_catalog.txid_current()"), txid);
        let rows = other(&format!(
            "SELECT id FROM public.{old} UNION ALL SELECT id FROM {table} ORDER BY id"
        ));
        assert_eq!(
            rows.sets[0].rows,
            [vec![Some("1".into())], vec![Some("2".into())]]
        );
        drop(app);
        other(&format!("DROP TABLE public.{old}, {table}"));
    });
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

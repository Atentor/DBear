use super::*;
use database::TlsMode;
use std::env;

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

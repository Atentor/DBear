use database::{
    Catalog, CatalogScope, Command, DatabaseSession, Event, ObjectKind, Profile, TlsMode,
};
use restgo_postgres::Session;
use std::{env, sync::mpsc, time::Duration};

struct Db {
    session: Session,
    events: mpsc::Receiver<()>,
}

impl Db {
    fn open(profile: &Profile, password: String) -> (Self, database::SessionContext) {
        let (wake, events) = mpsc::channel();
        let session = Session::connect(profile.clone(), password, move || {
            let _ = wake.send(());
        });
        let db = Self { session, events };
        let Event::Connected(info) = db.next() else {
            panic!("login {}", profile.user)
        };
        (db, info.context)
    }
    fn next(&self) -> Event {
        self.events.recv_timeout(Duration::from_secs(15)).unwrap();
        self.session.try_recv().unwrap()
    }
    fn run(&self, command: Command) -> Event {
        self.session.send(command).unwrap();
        self.next()
    }
    fn sql(&self, sql: &str) -> database::QueryResult {
        let Event::Finished(result) = self.run(Command::Execute(sql.into())) else {
            panic!("SQL failed")
        };
        result
    }
    fn catalog(&self, scope: CatalogScope) -> Catalog {
        let Event::Catalog(cat) = self.run(Command::LoadMetadata(scope)) else {
            panic!("catalog failed")
        };
        cat
    }
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL server"]
fn exact_catalog_lookup_respects_search_path_and_bound_schema() {
    let profile = Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        user: env::var("PGUSER").unwrap(),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    let password = env::var("PGPASSWORD").unwrap();
    let (setup, _) = Db::open(&profile, password.clone());
    let owner = format!("dbear_exact_lookup_{}", std::process::id());
    setup.sql(&format!(
        "CREATE SCHEMA {owner};
         CREATE TABLE {owner}.pg_class (id integer);
         CREATE TABLE {owner}.\"Odd_%'Case\" (id integer);
         CREATE TABLE {owner}.\"Odd_AnotherCase\" (id integer);
         CREATE FUNCTION {owner}.length(text) RETURNS integer LANGUAGE sql AS 'SELECT 1';
         CREATE FUNCTION {owner}.length(integer) RETURNS integer LANGUAGE sql AS 'SELECT 2';
         CREATE DOMAIN {owner}.int4 AS pg_catalog.int4"
    ));
    let profile = Profile {
        schema: owner.clone(),
        ..profile
    };
    let (db, context) = Db::open(&profile, password);
    let lookup = |schema: Option<&str>, name: &str| {
        db.catalog(CatalogScope::Lookup {
            schema: schema.map(str::to_owned),
            name: name.into(),
        })
    };
    for hidden in ["pg_class", "int4"] {
        let implicit = lookup(None, hidden);
        assert!(implicit.matches_context(&context));
        assert!(implicit.schemas[0].objects.is_empty(), "{hidden}");
        let explicit = lookup(Some(&owner), hidden);
        let objects = &explicit.schemas[0].objects;
        assert_eq!(objects.len(), 1, "{hidden}");
        assert_eq!(objects[0].name, hidden);
    }
    let implicit = lookup(None, "length");
    let explicit = lookup(Some(&owner), "length");
    assert_eq!(implicit.schemas[0].objects.len(), 1);
    assert_eq!(explicit.schemas[0].objects.len(), 2);
    let exact = lookup(None, "Odd_%'Case");
    let objects = &exact.schemas[0].objects;
    assert_eq!(objects.len(), 1);
    assert_eq!(objects[0].name, "Odd_%'Case");
    assert!(objects[0].columns.is_empty());
    assert!(lookup(None, "odd_%'case").schemas[0].objects.is_empty());
    assert!(matches!(
        db.run(Command::LoadMetadata(CatalogScope::Lookup {
            schema: Some("pg_catalog".into()),
            name: "pg_class".into(),
        })),
        Event::Error(_)
    ));
    setup.sql(&format!("DROP SCHEMA {owner} CASCADE"));
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL server with CREATEROLE"]
fn workspace_identity_search_path_transactions_and_async_catalogs() {
    let profile = Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        user: env::var("PGUSER").unwrap(),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    assert_eq!(profile.host, "127.0.0.1");
    let (admin, root) = Db::open(&profile, env::var("PGPASSWORD").unwrap());
    let role_a = format!("dbear_a_{}", std::process::id());
    let role_b = format!("dbear_b_{}", std::process::id());
    let pw = "OnlyForTheDisposableFixture";
    for role in [&role_a, &role_b] {
        admin.sql(&format!(
            "CREATE ROLE {role} LOGIN PASSWORD '{pw}';
            CREATE SCHEMA AUTHORIZATION {role}; SET ROLE {role};
            CREATE TABLE {role}.items (id int PRIMARY KEY, {role} text);
            INSERT INTO {role}.items VALUES (1,'{role}'); RESET ROLE"
        ));
    }
    admin.sql(&format!(
        "GRANT USAGE ON SCHEMA {role_b} TO {role_a};
                        GRANT SELECT ON {role_b}.items TO {role_a}"
    ));
    let a = Profile {
        user: role_a.clone(),
        ..profile.clone()
    };
    let b = Profile {
        user: role_b.clone(),
        ..profile.clone()
    };
    let (left, ctx_a) = Db::open(&a, pw.into());
    let (right, ctx_b) = Db::open(&b, pw.into());
    assert_eq!(ctx_a.schema, role_a);
    assert_eq!(ctx_b.schema, role_b);
    assert_eq!(root.database, ctx_a.database);
    admin.sql(&format!("SET ROLE {role_a}"));
    assert_eq!(
        admin.sql("SELECT current_user").sets[0].rows[0][0].as_deref(),
        Some(role_a.as_str())
    );
    DatabaseSession::send_scoped(
        &admin.session,
        &root,
        Command::Execute("SELECT 1".into()),
        Some(true),
    )
    .unwrap();
    assert!(matches!(admin.next(),Event::Error(e) if e.contains("Papel efetivo")));
    admin.sql("RESET ROLE");
    DatabaseSession::send_scoped(
        &left.session,
        &ctx_b,
        Command::ApplyDdl("TRUNCATE items".into()),
        Some(true),
    )
    .unwrap();
    assert!(matches!(left.next(), Event::Error(_)));
    assert_eq!(
        left.sql("SELECT count(*) FROM items").sets[0].rows[0][0].as_deref(),
        Some("1")
    );
    let path = left.sql("SHOW search_path");
    assert_eq!(
        path.sets[0].rows[0][0].as_deref(),
        Some("\"$user\", public")
    );
    let group = |schema: &str| CatalogScope::Group(schema.into(), ObjectKind::Table);
    left.session
        .send(Command::LoadMetadata(group(&role_a)))
        .unwrap();
    right
        .session
        .send(Command::LoadMetadata(group(&role_b)))
        .unwrap();
    // Deliberately consume the second request first.
    let mut identities = Vec::new();
    for (db, ctx) in [(&right, &ctx_b), (&left, &ctx_a)] {
        let Event::Catalog(part) = db.next() else {
            panic!()
        };
        let mut cache = db.catalog(CatalogScope::Roots);
        cache.merge(group(&ctx.schema), part);
        assert!(cache.matches_context(ctx));
        let table = cache.schemas[0]
            .objects
            .iter()
            .find(|o| o.name == "items")
            .unwrap();
        let details = CatalogScope::Object(
            ctx.schema.clone(),
            table.kind,
            table.oid,
            table.name.clone(),
        );
        identities.push(table.oid);
        cache.merge(details.clone(), db.catalog(details));
        assert_eq!(cache.schemas[0].objects[0].columns[1].name, ctx.schema);
    }
    assert_ne!(identities[0], identities[1]);
    assert!(admin.catalog(CatalogScope::Names).matches_context(&root));
    assert!(matches!(
        left.run(Command::LoadMetadata(group(&role_b))),
        Event::Error(_)
    ));
    DatabaseSession::send_with_autocommit(
        &left.session,
        Command::GridQuery("INSERT INTO items VALUES(2,NULL)".into()),
        false,
    )
    .unwrap();
    assert!(matches!(left.next(), Event::Finished(_)));
    assert!(matches!(
        left.run(Command::CheckTransaction),
        Event::TransactionOpen(true)
    ));
    assert!(matches!(
        right.run(Command::CheckTransaction),
        Event::TransactionOpen(false)
    ));
    assert_eq!(
        admin
            .sql(&format!("SELECT count(*) FROM {role_a}.items"))
            .sets[0]
            .rows[0][0]
            .as_deref(),
        Some("1")
    );
    left.sql("ROLLBACK");
    let explicit = Profile {
        schema: role_b.clone(),
        ..a.clone()
    };
    let (foreign, context) = Db::open(&explicit, pw.into());
    assert_eq!(context.user, role_a);
    assert_eq!(context.schema, role_b);
    assert_eq!(
        foreign.sql(&format!("SELECT {role_b} FROM items")).sets[0].rows[0][0].as_deref(),
        Some(role_b.as_str())
    );
    let Event::Finished(result) =
        left.run(Command::GridQuery(format!("SELECT * FROM {role_b}.items")))
    else {
        panic!()
    };
    assert_eq!(result.sets[0].rows.len(), 1);
    assert!(matches!(result.grid, Some(Err(_))));
    assert!(matches!(
        foreign.run(Command::Execute("DELETE FROM items".into())),
        Event::Error(_)
    ));
    // Even with the same first schema, unqualified types and functions can resolve differently.
    left.sql(&format!("SET search_path TO {role_a}, {role_b}"));
    DatabaseSession::send_scoped(
        &left.session,
        &ctx_a,
        Command::Execute("TRUNCATE items".into()),
        Some(true),
    )
    .unwrap();
    assert!(matches!(left.next(), Event::Error(_)));
    assert_eq!(
        left.sql("SELECT count(*) FROM items").sets[0].rows[0][0].as_deref(),
        Some("1")
    );
    left.sql(&format!("SET search_path TO {role_b}"));
    assert!(left.catalog(CatalogScope::Names).matches_context(&ctx_a));
    assert!(matches!(
        left.run(Command::ApplyDdl("TRUNCATE items".into())),
        Event::Error(_)
    ));
    drop((left, right, foreign));
    let (reconnected, recovered) = Db::open(&explicit, pw.into());
    assert_eq!(recovered.workspace(), context.workspace());
    assert!(!recovered.same_session(&context));
    DatabaseSession::send_scoped(
        &reconnected.session,
        &context,
        Command::Execute("SELECT 1".into()),
        None,
    )
    .unwrap();
    assert!(matches!(reconnected.next(), Event::Error(_)));
    drop(reconnected);
    let expected = Profile {
        expected_workspace: Some(Box::new(ctx_a.workspace().clone())),
        ..a.clone()
    };
    admin.sql(&format!("ALTER ROLE {role_a} SET search_path TO {role_b}"));
    let (ready, reply) = mpsc::channel();
    let changed = Session::connect(expected, pw.into(), move || {
        let _ = ready.send(());
    });
    reply.recv_timeout(Duration::from_secs(15)).unwrap();
    assert!(
        matches!(changed.try_recv(), Some(Event::Disconnected(message)) if message.contains("workspace"))
    );
    admin.sql(&format!(
        "DROP SCHEMA {role_a}, {role_b} CASCADE; DROP ROLE {role_a}, {role_b}"
    ));
}

//! Opt in with a disposable PostgreSQL instance. All test DDL is rolled back.
use database::{Command, Event, MAX_ROWS, ObjectKind, Profile, QueryResult, TlsMode};
use restgo_postgres::Session;
use std::env;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[test]
fn mandatory_tls_stops_before_login_if_the_server_declines_encryption() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    for tls in [TlsMode::Require, TlsMode::VerifyFull] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let profile = Profile {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            database: "test".into(),
            user: "test".into(),
            tls,
            ..Default::default()
        };
        let wait = Duration::from_secs(5);
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(wait)).unwrap();
            let mut request = [0; 8];
            socket.read_exact(&mut request).unwrap();
            assert_eq!(request, [0, 0, 0, 8, 4, 210, 22, 47]); // PostgreSQL SSLRequest
            socket.write_all(b"N").unwrap();
            assert_eq!(
                socket.read(&mut request).unwrap(),
                0,
                "unexpected plaintext login"
            );
        });
        let (wake, events) = mpsc::channel();
        let session = Session::connect(profile, String::new(), move || {
            let _ = wake.send(());
        });
        events.recv_timeout(wait).unwrap();
        let Some(Event::Disconnected(message)) = session.try_recv() else {
            panic!("expected a TLS refusal for {tls:?}");
        };
        assert!(message.contains("server does not support TLS"), "{message}");
        server.join().unwrap();
    }
}

#[test]
#[ignore = "Requires PGHOST, PGPORT, PGDATABASE, PGUSER, PGPASSWORD and a disposable database"]
fn native_session() {
    #[path = "../test-support/schema.rs"]
    mod support;
    let profile = Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        show_all_databases: true,
        user: env::var("PGUSER").unwrap(),
        tls: match env::var("PGSSLMODE").as_deref() {
            Ok("disable") => TlsMode::Disable,
            Ok("require") => TlsMode::Require,
            Ok("verify-full") | Err(_) => TlsMode::VerifyFull,
            _ => panic!("PGSSLMODE must be verify-full, require or disable"),
        },
        ca_file: env::var("PGSSLROOTCERT").unwrap_or_default(),
        ..Default::default()
    };
    let _schema = support::TestSchema::create(
        &profile,
        env::var("PGPASSWORD").unwrap(),
        "dbadmin_native_test",
    );
    let profile = Profile {
        schema: "dbadmin_native_test".into(),
        ..profile
    };
    let (wake, events) = mpsc::channel();
    let started = Instant::now();
    let session = Session::connect(
        profile.clone(),
        env::var("PGPASSWORD").unwrap(),
        move || {
            let _ = wake.send(());
        },
    );
    let next = || {
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        session.try_recv().unwrap()
    };
    let execute = |sql: &str| -> QueryResult {
        session.send(Command::Execute(sql.into())).unwrap();
        match next() {
            Event::Finished(result) => result,
            event => panic!("expected query results, got {event:?}"),
        }
    };
    match next() {
        Event::Connected(server) => {
            assert!(!server.connect_elapsed.is_zero());
            assert!(server.connect_elapsed <= started.elapsed());
            assert_eq!(server.user, profile.user);
            assert_eq!(server.database, profile.database);
            assert!(!server.version.is_empty());
        }
        event => panic!("expected connection, got {event:?}"),
    }
    let result = execute(
        "SELECT ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_backend_pid();
                          SELECT NULL, '', 'NULL', 42, 'café', '[1]'::jsonb;
                          SELECT 0 AS id WHERE false",
    );
    assert_eq!(result.sets.len(), 3);
    let expected_tls = match profile.tls {
        TlsMode::VerifyFull | TlsMode::Require => "t",
        TlsMode::Disable => "f",
    };
    assert_eq!(result.sets[0].rows[0][0].as_deref(), Some(expected_tls));
    assert_eq!(
        result.sets[1].rows[0],
        [
            None,
            Some("".into()),
            Some("NULL".into()),
            Some("42".into()),
            Some("café".into()),
            Some("[1]".into()),
        ]
    );
    assert_eq!(result.sets[2].columns, ["id"]);
    assert!(result.sets[2].rows.is_empty());

    execute("CREATE TEMP TABLE bind_test(id int PRIMARY KEY, a text, b numeric, c date)");
    execute("BEGIN");
    let bound = |sql: &str, values: &[Option<&str>]| {
        let (mut delivery, _) = database::PageDelivery::new(Box::new(|| {}), false);
        delivery.binds = values.iter().map(|v| v.map(str::to_owned)).collect();
        session
            .send(Command::Interactive {
                sql: sql.to_owned(),
                script: false,
                delivery,
            })
            .unwrap();
        let Event::Finished(result) = next() else {
            panic!("expected bound result for {sql}")
        };
        result
    };
    let result = bound(
        "INSERT INTO bind_test VALUES ($1::integer, $2::text, $3::numeric, $4::date)",
        &[
            Some("1"),
            Some("D'Avila; --"),
            Some("12345678901234567890.010"),
            Some("2024-02-29"),
        ],
    );
    assert_eq!(result.affected, 1);
    let result = bound(
        "SELECT id, a, b, c FROM bind_test WHERE id = $1::integer",
        &[Some("1")],
    );
    assert_eq!(
        result.sets[0].rows[0],
        [
            Some("1".into()),
            Some("D'Avila; --".into()),
            Some("12345678901234567890.010".into()),
            Some("2024-02-29".into())
        ]
    );
    let result = bound("SELECT $1::text, $2::text", &[Some("001"), None]);
    assert_eq!(result.sets[0].rows[0], [Some("001".into()), None]);
    execute("ROLLBACK");
    assert!(execute("SELECT * FROM bind_test").sets[0].rows.is_empty());
    let result = bound(
        "SELECT i FROM generate_series(1, $1::integer) i",
        &[Some("250")],
    );
    assert_eq!(result.sets[0].rows.len(), database::QUERY_BATCH_SIZE);
    assert!(result.cursor.is_some());
    drop(result);
    execute("DROP TABLE bind_test");

    execute(
        r#"BEGIN;
               SET LOCAL quote_all_identifiers = off;
               CREATE TABLE dbadmin_native_test."Itens" (id bigint PRIMARY KEY, valor numeric(10,2));
               CREATE TABLE dbadmin_native_test.vendas (item bigint REFERENCES dbadmin_native_test."Itens");
               CREATE TYPE dbadmin_native_test.estado AS ENUM ('inativo', 'ativo');
               CREATE DOMAIN dbadmin_native_test."D""valor" AS integer;
               CREATE TYPE dbadmin_native_test.par AS (x integer, y integer);
               CREATE TABLE dbadmin_native_test.tipos (
                   id integer GENERATED BY DEFAULT AS IDENTITY,
                   opcoes dbadmin_native_test.estado[],
                   preco dbadmin_native_test."D""valor" DEFAULT 42,
                   total integer GENERATED ALWAYS AS (id + 1) STORED,
                   dupla dbadmin_native_test.par,
                   vigencia tstzrange,
                   notas text DEFAULT ''
               );
               COMMENT ON COLUMN dbadmin_native_test.tipos.preco IS 'Custo unitário';
               CREATE FUNCTION dbadmin_native_test."F""Teste"(
                   dado dbadmin_native_test."D""valor", VARIADIC extra text[]
               ) RETURNS integer LANGUAGE sql AS $$ SELECT 1 $$;
               CREATE PROCEDURE dbadmin_native_test.calcular(IN valor integer, OUT resultado text)
                   LANGUAGE sql AS $$ SELECT $1::text $$;
               CREATE AGGREGATE dbadmin_native_test.soma(integer) (SFUNC = int4pl, STYPE = integer);
               CREATE AGGREGATE dbadmin_native_test.linhas(*) (SFUNC = int8inc, STYPE = bigint, INITCOND = '0');
               CREATE AGGREGATE dbadmin_native_test.ordenado(ORDER BY integer)
                   (SFUNC = int4pl, STYPE = integer, INITCOND = '0');
               CREATE VIEW dbadmin_native_test.resumo AS SELECT id FROM dbadmin_native_test."Itens";"#,
    );
    session.send(Command::ListDatabases).unwrap();
    let Event::Databases(names) = next() else {
        panic!("expected database list")
    };
    assert!(names.contains(&profile.database));
    let access = execute(
        "SELECT datname, datallowconn, datistemplate,
        has_database_privilege(current_user, oid, 'CONNECT')
        FROM pg_catalog.pg_database ORDER BY datname",
    );
    let expected: Vec<_> = access.sets[0]
        .rows
        .iter()
        .filter(|row| {
            row[1].as_deref() == Some("t")
                && row[2].as_deref() == Some("f")
                && row[3].as_deref() == Some("t")
        })
        .map(|row| row[0].as_ref().unwrap())
        .collect();
    assert_eq!(names.iter().collect::<Vec<_>>(), expected);
    session.send(Command::LoadCatalog).unwrap();
    match next() {
        Event::Catalog(catalog) => {
            assert_eq!(catalog.databases, names);
            assert!(!catalog.schemas.iter().any(|s| s.name.starts_with("pg_")));
            assert!(!catalog.sections.contains_key("field_type"));
            assert!(!catalog.sections.contains_key("server_version_num"));
            assert!(catalog.server_version_num > 0);
            let field_type = |schema: &str, name: &str| {
                catalog
                    .field_types
                    .iter()
                    .find(|t| t.schema == schema && t.name == name)
            };
            for name in ["int4", "int8", "jsonpath", "point", "tstzrange", "varbit"] {
                assert!(field_type("pg_catalog", name).unwrap().array);
            }
            for name in [
                "_int4",
                "anyelement",
                "void",
                "trigger",
                "pg_class",
                "pg_node_tree",
            ] {
                assert!(field_type("pg_catalog", name).is_none());
            }
            let custom = |name| field_type("dbadmin_native_test", name);
            assert!(custom("tipos").is_none());
            assert!(custom("_estado").is_none());
            assert!(custom("par").unwrap().array);
            assert!(custom("D\"valor").is_some());
            let estado = custom("estado").unwrap();
            assert!(estado.array);
            assert_eq!(estado.enum_labels, ["inativo", "ativo"]);
            let schema = catalog
                .schemas
                .iter()
                .find(|s| s.name == "dbadmin_native_test")
                .unwrap();
            let table = schema.objects.iter().find(|o| o.name == "Itens").unwrap();
            let fields = &schema
                .objects
                .iter()
                .find(|o| o.name == "tipos")
                .unwrap()
                .columns;
            let details = |index: usize| &fields[index].details;
            assert_eq!(details(0).type_schema, "pg_catalog");
            assert_eq!(details(0).type_name, "int4");
            assert_eq!(details(0).identity, "d");
            assert!(details(0).generated.is_empty());
            assert!(details(1).is_array);
            assert_eq!(details(1).type_schema, "dbadmin_native_test");
            assert_eq!(details(1).type_name, "estado");
            assert!(details(1).default_sql.is_none());
            assert_eq!(details(2).type_name, "D\"valor");
            assert_eq!(details(2).comment, "Custo unitário");
            assert!(details(2).default_sql.as_ref().unwrap().contains("42"));
            assert_eq!(details(3).generated, "s");
            assert!(details(3).default_sql.as_ref().unwrap().contains("id"));
            assert_eq!(details(4).type_name, "par");
            assert!(!details(4).is_array);
            assert_eq!(details(5).type_name, "tstzrange");
            assert!(details(6).default_sql.as_ref().unwrap().starts_with("''"));
            assert_eq!(table.kind, ObjectKind::Table);
            assert!(table.routine_name.is_none() && table.routine_args.is_none());
            let domain = schema
                .objects
                .iter()
                .find(|o| o.name == "D\"valor")
                .unwrap();
            assert!(domain.is_domain);
            assert!(
                !schema
                    .objects
                    .iter()
                    .find(|o| o.name == "estado")
                    .unwrap()
                    .is_domain
            );
            let routine = |name: &str| {
                schema
                    .objects
                    .iter()
                    .find(|o| o.routine_name.as_deref() == Some(name))
                    .unwrap()
            };
            let function = routine("F\"Teste");
            let args = function.routine_args.as_deref().unwrap();
            assert_eq!(
                args,
                r#"dbadmin_native_test."D""valor", VARIADIC pg_catalog.text[]"#
            );
            let procedure = routine("calcular").routine_args.as_deref().unwrap();
            assert_eq!(procedure, "IN pg_catalog.int4");
            assert_eq!(routine("linhas").routine_args.as_deref(), Some("*"));
            assert!(!routine("soma").ordered_set);
            let ordered = routine("ordenado");
            assert!(ordered.ordered_set);
            let ordered_args = ordered.routine_args.as_deref().unwrap();
            assert_eq!(ordered_args, "pg_catalog.int4");
            let ids = execute(
                r#"SELECT 'dbadmin_native_test."Itens"'::regclass::oid,
                          'dbadmin_native_test."D""valor"'::regtype::oid,
                          'dbadmin_native_test."F""Teste"'::regproc::oid"#,
            );
            assert_eq!(
                ids.sets[0].rows[0],
                [table.oid, domain.oid, function.oid].map(|oid| Some(oid.to_string()))
            );
            execute(&format!(
                r#"COMMENT ON FUNCTION dbadmin_native_test."F""Teste"({args}) IS 'signature';
                   COMMENT ON PROCEDURE dbadmin_native_test.calcular({procedure}) IS 'signature';
                   COMMENT ON AGGREGATE dbadmin_native_test.ordenado({ordered_args}) IS 'signature';"#
            ));
            assert_eq!(table.columns.len(), 2);
            assert!(table.columns[0].primary_key);
            assert!(!table.columns[0].nullable);
            assert!(table.columns[1].nullable);
            assert_eq!(table.columns[1].data_type, "numeric(10,2)");
            assert!(table.size.is_some());
            assert_eq!(table.sections["Índices"], ["Itens_pkey"]);
            assert!(
                table.sections["Restrições"]
                    .iter()
                    .any(|c| c == "Itens_pkey")
            );
            assert_eq!(table.sections["Referências"].len(), 1);
            let vendas = schema.objects.iter().find(|o| o.name == "vendas").unwrap();
            assert_eq!(vendas.sections["Chaves estrangeiras"], ["vendas_item_fkey"]);
            for kind in [
                ObjectKind::Index,
                ObjectKind::DataType,
                ObjectKind::Aggregate,
            ] {
                assert!(schema.objects.iter().any(|o| o.kind == kind));
            }
            for name in [
                "Banco",
                "Servidor",
                "Espaços de tabelas",
                "Papéis",
                "Sessões",
            ] {
                assert!(!catalog.sections[name].is_empty());
            }
            assert!(schema.objects.iter().any(|o| o.kind == ObjectKind::View));
        }
        event => panic!("expected catalog, got {event:?}"),
    }
    execute("ROLLBACK");

    let result = execute("SELECT generate_series(1, 2500)");
    assert_eq!(result.affected, 2500);
    assert_eq!(result.sets[0].rows.len(), MAX_ROWS);
    assert!(result.truncated);
    session
        .send(Command::Execute(
            "SELECT generate_series(1, 2500); SELECT 1/0".into(),
        ))
        .unwrap();
    assert!(matches!(next(), Event::Error(message) if message.contains("22012")));

    session
        .send(Command::Execute("SELECT pg_sleep(20)".into()))
        .unwrap();
    assert!(session.send(Command::LoadCatalog).is_err());
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0..5 {
        session.cancel();
    }
    assert!(session.send(Command::LoadCatalog).is_err());
    match next() {
        Event::Error(message) => assert!(message.contains("57014"), "{message}"),
        event => panic!("expected cancellation, got {event:?}"),
    }
    assert_eq!(execute("SELECT 1").affected, 1);
    execute("BEGIN");
    execute("CREATE TEMP TABLE savepoint_target (id int)");
    execute("INSERT INTO savepoint_target VALUES (1)");
    execute("SAVEPOINT DBR_1_1");
    execute("INSERT INTO savepoint_target VALUES (2)");
    session.send(Command::Execute("SELECT 1/0".into())).unwrap();
    assert!(matches!(next(), Event::Error(_)));
    session.send(Command::CheckTransaction).unwrap();
    assert!(matches!(next(), Event::TransactionAborted));
    execute("ROLLBACK TO SAVEPOINT DBR_1_1");
    session.send(Command::CheckTransaction).unwrap();
    assert!(matches!(next(), Event::TransactionOpen(true)));
    execute("RELEASE SAVEPOINT DBR_1_1");
    assert_eq!(
        execute("SELECT COUNT(*) FROM savepoint_target").sets[0].rows[0][0].as_deref(),
        Some("1")
    );
    execute("ROLLBACK");
    verify_drop_during_query(profile.clone(), execute);
    execute("SET idle_session_timeout = '300ms'");
    assert!(matches!(next(), Event::Disconnected(_)));
    assert!(session.send(Command::LoadCatalog).is_err());

    for sql in [
        "CREATE TEMP TABLE copy_test (n int); COPY copy_test FROM STDIN",
        "COPY (SELECT 1) TO STDOUT",
    ] {
        let (wake, events) = mpsc::channel();
        let session = Session::connect(
            profile.clone(),
            env::var("PGPASSWORD").unwrap(),
            move || {
                let _ = wake.send(());
            },
        );
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        assert!(matches!(session.try_recv(), Some(Event::Connected(_))));
        session
            .send(Command::Execute(
                "BEGIN; CREATE TEMP TABLE pending_before_copy(id int)".into(),
            ))
            .unwrap();
        events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(session.try_recv(), Some(Event::Finished(_))));
        let error = session.send(Command::Execute(sql.into())).unwrap_err();
        assert!(error.contains("COPY"), "{error}");
        session.send(Command::GridScript(
            "SELECT to_regclass('pg_temp.copy_test') IS NULL FROM pending_before_copy RIGHT JOIN (VALUES (1)) v(x) ON true; ROLLBACK".into()
        )).unwrap();
        events.recv_timeout(Duration::from_secs(5)).unwrap();
        let Some(Event::Finished(result)) = session.try_recv() else {
            panic!("session or transaction lost after {sql}")
        };
        assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("t"));
    }

    // Optional: the same disposable server under an address absent from its SAN.
    if profile.tls == TlsMode::VerifyFull
        && let Ok(host) = env::var("DBADMIN_TEST_MISMATCH_HOST")
    {
        let (wake, events) = mpsc::channel();
        let session = Session::connect(Profile { host, ..profile }, String::new(), move || {
            let _ = wake.send(());
        });
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        match session.try_recv() {
            Some(Event::Disconnected(error)) => {
                assert!(
                    error.contains("TLS") && error.contains("valid for"),
                    "{error}"
                );
            }
            other => panic!("expected TLS hostname failure, got {other:?}"),
        }
    }
}

/// Closing a connection with an active query must interrupt work on the server.
fn verify_drop_during_query(profile: Profile, observe: impl Fn(&str) -> QueryResult) {
    let (wake, events) = mpsc::channel();
    let session = Session::connect(profile, env::var("PGPASSWORD").unwrap(), move || {
        let _ = wake.send(());
    });
    events.recv_timeout(Duration::from_secs(15)).unwrap();
    assert!(matches!(session.try_recv(), Some(Event::Connected(_))));
    session
        .send(Command::Execute("SELECT pg_backend_pid()".into()))
        .unwrap();
    events.recv_timeout(Duration::from_secs(5)).unwrap();
    let Some(Event::Finished(result)) = session.try_recv() else {
        panic!("expected backend pid");
    };
    let pid: i32 = result.sets[0].rows[0][0].as_ref().unwrap().parse().unwrap();
    let state_matches = |expected: Option<&str>| {
        (0..60).any(|_| {
            std::thread::sleep(Duration::from_millis(50));
            let result = observe(&format!(
                "SELECT state FROM pg_stat_activity WHERE pid = {pid}"
            ));
            let state = result.sets[0]
                .rows
                .first()
                .and_then(|row| row[0].as_deref());
            state == expected
        })
    };
    session
        .send(Command::Execute("SELECT pg_sleep(20)".into()))
        .unwrap();
    assert!(state_matches(Some("active")));
    drop(session);
    assert!(state_matches(None), "backend still executing after drop");
}

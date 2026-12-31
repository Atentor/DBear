//! Opt-in menu smoke test on a disposable PostgreSQL database.
use super::*;
use database::{Command as DbCommand, Event, Profile, TlsMode};
use restgo_postgres::Session;
use std::env;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn actions(menu: Menu) -> Vec<Action> {
    let mut items = Vec::new();
    for entry in menu.0 {
        match entry.command {
            Command::One(action) => items.push(action),
            Command::Sub(menu) => items.extend(actions(menu)),
            Command::Divider | Command::OpenScript => {}
        }
    }
    items
}

#[path = "../../../postgres/test-support/schema.rs"]
mod support;

fn connect(schema: &str) -> (support::TestSchema, Session, mpsc::Receiver<()>) {
    let profile = Profile {
        host: env::var("PGHOST").unwrap(),
        port: env::var("PGPORT").unwrap().parse().unwrap(),
        database: env::var("PGDATABASE").unwrap(),
        user: env::var("PGUSER").unwrap(),
        tls: match env::var("PGSSLMODE").as_deref() {
            Ok("disable") => TlsMode::Disable,
            Ok("require") => TlsMode::Require,
            Ok("verify-full") | Err(_) => TlsMode::VerifyFull,
            _ => panic!("unsupported PGSSLMODE"),
        },
        ca_file: env::var("PGSSLROOTCERT").unwrap_or_default(),
        ..Default::default()
    };
    let namespace = support::TestSchema::create(&profile, env::var("PGPASSWORD").unwrap(), schema);
    let profile = Profile {
        schema: schema.into(),
        ..profile
    };
    let (wake, events) = mpsc::channel();
    let session = Session::connect(profile, env::var("PGPASSWORD").unwrap(), move || {
        let _ = wake.send(());
    });
    (namespace, session, events)
}

#[test]
#[ignore = "Requires a disposable database and PGHOST, PGPORT, PGDATABASE, PGUSER, PGPASSWORD"]
fn native_menu_sql() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("menu'\"_{stamp}");
    let (_namespace, session, events) = connect(&schema);
    let next = || {
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        session.try_recv().unwrap()
    };
    let Event::Connected(info) = next() else {
        panic!("login failed")
    };
    let execute = |sql: &str| {
        session.send(DbCommand::Execute(sql.into())).unwrap();
        match next() {
            Event::Finished(result) => result,
            Event::Error(e) | Event::Disconnected(e) => panic!("{e}\n{sql}"),
            _ => panic!("expected SQL result"),
        }
    };

    let ns = quote(&schema);
    let single_set = |sql: &str| {
        let mut sets = execute(sql).sets;
        assert_eq!(sets.len(), 1, "{sql}");
        sets.pop().unwrap()
    };
    let check = |target: Target<'_>, expected_changes| {
        let mut changes = 0;
        let mut reads = 0;
        if let Some(Action::Inspect { spec, .. }) = target.inspect(None) {
            let relation = matches!(target, Target::Object(_, obj) if readable(obj.kind));
            if relation {
                assert!(spec.summary.is_some() && spec.data.is_some());
            }
            if let Some(sql) = &spec.summary {
                let result = single_set(sql);
                if relation {
                    assert_eq!(result.columns.len(), 8);
                    assert_eq!(result.rows.len(), 1);
                }
            }
            if let Some(sql) = &spec.data {
                single_set(&format!("{} LIMIT 10", sql.trim().trim_end_matches(';')));
            }
            assert!(!spec.sections.is_empty());
            let mut expected = match target {
                Target::Object(_, obj) => match obj.name.as_str() {
                    "origem" => Some("Chaves estrangeiras"),
                    "destino" => Some("Referências"),
                    "historico" | "historico_1" => Some("Partições"),
                    _ => None,
                },
                _ => None,
            };
            for (title, sql) in &spec.sections {
                let result = single_set(sql);
                if *title == "Impacto"
                    && matches!(target, Target::Object(_, obj) if obj.name == "origem")
                {
                    assert!(result.rows.iter().any(|row| row[0].as_deref() == Some("2")
                        && row[3].as_deref().is_some_and(|s| s.ends_with(".cadeia"))));
                }
                if expected == Some(*title) {
                    assert!(!result.rows.is_empty(), "{sql}");
                    expected = None;
                }
                if *title == "DDL" {
                    assert_eq!(result.columns, ["DDL"]);
                    assert_eq!(result.rows.len(), 1);
                    assert!(result.rows[0][0].as_deref().is_some_and(
                        |ddl| ddl.ends_with(';') && (!relation || ddl.starts_with("CREATE "))
                    ));
                }
                if spec.section_has_row_ddl(title)
                    && *title != "Dependências"
                    && !result.rows.is_empty()
                {
                    let keys = result.columns.iter().position(|c| c == "Chave estrangeira");
                    let selection: Vec<_> = result
                        .rows
                        .iter()
                        .enumerate()
                        .filter(|(_, row)| keys.is_none_or(|column| row[column].is_some()))
                        .map(|(index, _)| index)
                        .collect();
                    if !selection.is_empty() {
                        let query = spec.section_row_ddl(title, &result, &selection).unwrap();
                        let scripts = single_set(&query);
                        assert_eq!(scripts.columns, ["DDL"]);
                        assert!(!scripts.rows.is_empty(), "{title}\n{query}");
                        if *title == "Rotinas" {
                            assert_eq!(scripts.rows.len(), selection.len());
                        }
                        assert!(
                            scripts.rows.iter().all(|row| {
                                row[0].as_ref().is_some_and(|script| script.ends_with(';'))
                            }),
                            "{title}\n{query}\n{:?}",
                            scripts.rows
                        );
                    }
                }
                reads += 1;
            }
            assert!(expected.is_none(), "missing section {expected:?}");
        } else {
            assert!(
                matches!(target, Target::Folder(_)),
                "missing object inspector"
            );
        }
        for action in actions(build(target)) {
            match action {
                Action::Query { title, sql } => {
                    assert!(sql.starts_with("SELECT "));
                    let result = execute(&sql);
                    assert!(!result.sets.is_empty(), "{sql}");
                    if title == "Propriedades" {
                        assert!(!result.sets[0].rows.is_empty(), "{sql}");
                    }
                    reads += 1;
                }
                Action::Change(mut change) if expected_changes > 0 => {
                    if let Some(name) = &mut change.new_name {
                        *name = "Renomeado '\"".into();
                    }
                    let sql = change.sql().unwrap();
                    assert!(!change.database && sql.contains(&ns));
                    execute(&format!(
                        "SAVEPOINT menu_ddl; {sql} ROLLBACK TO menu_ddl; RELEASE menu_ddl;"
                    ));
                    changes += 1;
                }
                _ => {}
            }
        }
        assert!(reads > 0);
        assert_eq!(changes, expected_changes);
    };
    execute("BEGIN; SET LOCAL search_path = pg_catalog;");
    check(Target::Database(&info.database), 0);
    check(Target::Schema(&schema), 2);
    execute(&format!(
        r#"
        CREATE TABLE {ns}."T'""b" ("C'""l" int CONSTRAINT positivo CHECK ("C'""l" > 0));
        INSERT INTO {ns}."T'""b" VALUES (42);
        CREATE INDEX indice ON {ns}."T'""b" ("C'""l");
        CREATE RULE regra AS ON DELETE TO {ns}."T'""b" DO INSTEAD NOTHING;
        CREATE POLICY politica ON {ns}."T'""b" USING (true);
        CREATE TRIGGER gatilho BEFORE UPDATE ON {ns}."T'""b" FOR EACH ROW
            EXECUTE FUNCTION pg_catalog.suppress_redundant_updates_trigger();
        CREATE VIEW {ns}.vista AS SELECT 1 AS id;
        CREATE MATERIALIZED VIEW {ns}.materializada AS SELECT 1 AS id;
        CREATE TYPE {ns}.estado AS ENUM ('ativo');
        CREATE DOMAIN {ns}.codigo AS text;
        CREATE SEQUENCE {ns}.sequencia;
        CREATE FUNCTION {ns}."F'""n"(VARIADIC v text[]) RETURNS int LANGUAGE sql AS $$ SELECT 1 $$;
        CREATE FUNCTION {ns}."F'""n"() RETURNS int LANGUAGE sql AS $$ SELECT 2 $$;
        CREATE PROCEDURE {ns}.proc(IN x int, OUT y text) LANGUAGE sql AS $$ SELECT $1::text $$;
        CREATE AGGREGATE {ns}.soma(ORDER BY int) (SFUNC = int4pl, STYPE = int, INITCOND = '0');
        CREATE AGGREGATE {ns}.linhas(*) (SFUNC = int8inc, STYPE = bigint, INITCOND = '0');
    "#
    ));
    session.send(DbCommand::LoadCatalog).unwrap();
    let Event::Catalog(catalog) = next() else {
        panic!("expected catalog")
    };
    let objects = &catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)
        .unwrap()
        .objects;
    assert_eq!(objects.len(), 12);
    for obj in objects {
        check(Target::Object(&schema, obj), 2);
        for col in &obj.columns {
            check(
                Target::Column(&schema, obj, col),
                if obj.kind == Kind::Table { 2 } else { 1 },
            );
        }
        for (label, names) in &obj.sections {
            let group = Group::table(label, &schema, obj);
            check(Target::Folder(group), 0);
            for name in names {
                check(Target::Item(group, name), 2);
            }
        }
    }
    // These related tables exercise both directions without dropping dependencies.
    execute(&format!(
        r#"CREATE TABLE {ns}.destino ("ID'""chave" int PRIMARY KEY);
           CREATE TABLE {ns}.origem (id int CONSTRAINT "FK'""destino" REFERENCES {ns}.destino);
           CREATE VIEW {ns}.vista_origem AS SELECT id FROM {ns}.origem;
           CREATE VIEW {ns}.cadeia AS SELECT id FROM {ns}.vista_origem;
           CREATE TABLE {ns}.historico (id int, "Valor '"" total" text DEFAULT 'Teste') PARTITION BY RANGE (id);
           CREATE TABLE {ns}.historico_1 PARTITION OF {ns}.historico FOR VALUES FROM (0) TO (10);
           INSERT INTO {ns}.historico VALUES (1);"#
    ));
    session.send(DbCommand::LoadCatalog).unwrap();
    let Event::Catalog(catalog) = next() else {
        panic!("expected updated catalog")
    };
    let objects = &catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)
        .unwrap()
        .objects;
    for name in ["origem", "destino", "historico", "historico_1"] {
        let obj = objects.iter().find(|o| o.name == name).unwrap();
        check(Target::Object(&schema, obj), 0);
    }
    check(Target::Schema(&schema), 0);
    let historical = objects.iter().find(|o| o.name == "historico").unwrap();
    let Some(Action::Inspect { spec, .. }) = Target::Object(&schema, historical).inspect(None)
    else {
        panic!("missing table inspector");
    };
    let (_, columns) = spec
        .sections
        .iter()
        .find(|(page, _)| *page == "Colunas")
        .unwrap();
    let columns = single_set(columns);
    assert!(
        spec.section_row_ddl("Colunas", &columns, &[0, 99])
            .is_none()
    );
    let query = spec.section_row_ddl("Colunas", &columns, &[1, 0]).unwrap();
    let scripts = single_set(&query);
    assert_eq!(scripts.rows.len(), 2);
    assert!(
        scripts.rows[0][0]
            .as_ref()
            .unwrap()
            .contains(r#"ADD COLUMN "Valor '"" total" text DEFAULT 'Teste'"#)
    );
    assert!(
        scripts.rows[1][0]
            .as_ref()
            .unwrap()
            .contains("ADD COLUMN id integer")
    );
    for (name, page, target, ddl) in [
        ("vista_origem", "Dependências", ".origem", "CREATE TABLE"),
        ("origem", "Referências", ".vista_origem", "CREATE VIEW"),
    ] {
        let object = objects.iter().find(|o| o.name == name).unwrap();
        let Some(Action::Inspect { spec, .. }) = Target::Object(&schema, object).inspect(None)
        else {
            panic!("missing inspector for {name}");
        };
        let (_, sql) = spec
            .sections
            .iter()
            .find(|(label, _)| *label == page)
            .unwrap();
        let set = single_set(sql);
        let row = set
            .rows
            .iter()
            .position(|row| row[0].as_ref().is_some_and(|label| label.ends_with(target)))
            .unwrap();
        let query = spec.section_row_ddl(page, &set, &[row]).unwrap();
        assert!(
            single_set(&query).rows[0][0]
                .as_ref()
                .is_some_and(|sql| sql.starts_with(ddl))
        );
    }
    execute("ROLLBACK");
}

#[test]
#[ignore = "Requires a disposable PostgreSQL 18 database with CREATE on the database"]
fn native_ddl_round_trip() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("ddl_{stamp}");
    let (_namespace, session, events) = connect(&schema);
    let next = || {
        events.recv_timeout(Duration::from_secs(15)).unwrap();
        session.try_recv().unwrap()
    };
    assert!(matches!(next(), Event::Connected(_)));
    let execute = |sql: &str| {
        session.send(DbCommand::Execute(sql.into())).unwrap();
        match next() {
            Event::Finished(result) => result,
            Event::Error(e) | Event::Disconnected(e) => panic!("{e}\n{sql}"),
            _ => panic!("expected SQL result"),
        }
    };

    let get_ddl = |name: &str| {
        session.send(DbCommand::LoadCatalog).unwrap();
        let Event::Catalog(catalog) = next() else {
            panic!("catalog unavailable")
        };
        let objects = &catalog
            .schemas
            .iter()
            .find(|s| s.name == schema)
            .unwrap()
            .objects;
        let obj = objects
            .iter()
            .find(|o| o.name == name || o.routine_name.as_deref() == Some(name))
            .unwrap();
        let target = Target::Object(&schema, obj);
        let Action::Inspect { spec, page } = target.route(
            actions(build(target))
                .into_iter()
                .find(|a| matches!(a, Action::Query {title, ..} if title == "Ver definição"))
                .unwrap(),
        ) else {
            panic!("expected DDL page")
        };
        assert_eq!(page, Some("DDL"));
        let (_, sql) = spec
            .sections
            .iter()
            .find(|(label, _)| *label == "DDL")
            .unwrap();
        let result = execute(sql);
        assert_eq!(result.sets.len(), 1);
        assert_eq!(result.sets[0].rows.len(), 1);
        assert_eq!(
            execute("SHOW search_path").sets[0].rows[0][0].as_deref(),
            Some(schema.as_str())
        );
        result.sets[0].rows[0][0].clone().unwrap()
    };
    execute(&format!("BEGIN; SET LOCAL search_path = {schema};"));
    execute(include_str!("ddl_fixture.sql"));
    execute(&format!(
        "ALTER DEFAULT PRIVILEGES IN SCHEMA {schema} GRANT DELETE ON TABLES TO PUBLIC;"
    ));
    let round_trip = |name: &str, drop: &str, expected: &[&str]| {
        let script = get_ddl(name);
        for part in expected {
            assert!(script.contains(part), "missing {part}:\n{script}");
        }
        execute(&format!("SAVEPOINT ddl; DROP {drop};\n{script}"));
        assert_eq!(get_ddl(name), script);
        execute("ROLLBACK TO ddl; RELEASE ddl;");
    };
    round_trip(
        "videos",
        "TABLE videos",
        &[
            "CREATE SEQUENCE",
            "OWNED BY",
            "AS IDENTITY",
            "NOT NULL",
            "GENERATED ALWAYS AS",
            "PRIMARY KEY",
            "UNIQUE",
            "NOT VALID",
            "REFERENCES",
            "CREATE INDEX",
            "CREATE TRIGGER",
            "ENABLE ALWAYS TRIGGER",
            "CREATE RULE",
            "DISABLE RULE",
            "CREATE POLICY",
            "FORCE ROW LEVEL SECURITY",
            "COMMENT ON TABLE",
            "COMMENT ON COLUMN",
            "GRANT SELECT",
            "GRANT UPDATE",
            "WITH GRANT OPTION",
            "CREATE STATISTICS",
            "REPLICA IDENTITY USING INDEX",
            "OWNER TO",
        ],
    );
    round_trip(
        "historico",
        "TABLE historico",
        &[
            "PARTITION BY",
            "PARTITION OF",
            "ATTACH PARTITION",
            "CREATE TRIGGER",
        ],
    );
    round_trip(
        "vista",
        "VIEW vista",
        &[
            "CREATE VIEW",
            "SET DEFAULT",
            "security_barrier",
            "CREATE RULE",
            "GRANT SELECT",
            "COMMENT ON COLUMN",
        ],
    );
    round_trip(
        "resumo",
        "MATERIALIZED VIEW resumo",
        &[
            "WITH NO DATA",
            "CREATE UNIQUE INDEX",
            "COMMENT ON INDEX",
            "SET STATISTICS 83",
        ],
    );
    round_trip(
        "privado",
        "TABLE privado",
        &["REVOKE DELETE", "FROM PUBLIC"],
    );
    round_trip("intervalos", "TABLE intervalos", &["EXCLUDE USING gist"]);
    round_trip("vazia", "TABLE vazia", &["vazia ()"]);
    round_trip("tipada", "TABLE tipada", &["ALTER TABLE", " OF "]);
    round_trip("herdada", "TABLE herdada", &["INHERITS", "DEFAULT"]);
    round_trip(
        "sequencia",
        "SEQUENCE sequencia",
        &["CREATE SEQUENCE", "INCREMENT BY -2", "GRANT USAGE"],
    );
    round_trip(
        "estado",
        "TYPE estado",
        &["CREATE TYPE", "AS ENUM", "COMMENT ON TYPE"],
    );
    round_trip(
        "codigo",
        "DOMAIN codigo",
        &["CREATE DOMAIN", "CHECK", "REVOKE USAGE"],
    );
    round_trip(
        "soma",
        "AGGREGATE soma(ORDER BY int)",
        &["CREATE AGGREGATE", "ORDER BY", "SFUNC"],
    );
    round_trip(
        "dobro",
        "FUNCTION dobro(int)",
        &["CREATE OR REPLACE FUNCTION", "REVOKE EXECUTE"],
    );
    round_trip(
        "salvar",
        "PROCEDURE salvar(int)",
        &["CREATE OR REPLACE PROCEDURE", "COMMENT ON PROCEDURE"],
    );
    if execute("SHOW is_superuser").sets[0].rows[0][0].as_deref() == Some("on") {
        // A dummy FDW has no handler, validator, user mapping or network access.
        execute(&format!(
            "CREATE FOREIGN DATA WRAPPER {schema};
             CREATE SERVER {schema} FOREIGN DATA WRAPPER {schema} OPTIONS (password 'fake_secret');
             CREATE FOREIGN TABLE remota (chave int NOT NULL, rotulo text OPTIONS (column_name 'nome'))
                 SERVER {schema} OPTIONS (table_name 'origem');
             COMMENT ON FOREIGN TABLE remota IS 'lado local';"
        ));
        round_trip(
            "remota",
            "FOREIGN TABLE remota",
            &[
                "CREATE FOREIGN TABLE",
                "SERVER",
                "column_name",
                "table_name",
                "COMMENT ON FOREIGN TABLE",
            ],
        );
        let server = Target::Item(Group::new("Servidores estrangeiros"), &schema);
        let query = crate::ddl::query(server).unwrap();
        let ddl = execute(&query).sets[0].rows[0][0].clone().unwrap();
        assert!(ddl.contains("CREATE SERVER") && !ddl.contains("fake_secret"));
    }
    // The tree also exposes each component individually. Check inherited
    // objects at the leaf and both sides of a foreign key on a visible schema.
    session.send(DbCommand::LoadCatalog).unwrap();
    let Event::Catalog(catalog) = next() else {
        panic!("catalog unavailable")
    };
    let objects = &catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)
        .unwrap()
        .objects;
    let object = |name: &str| objects.iter().find(|o| o.name == name).unwrap();
    let script = |target| {
        let query = crate::ddl::query(target).unwrap();
        let result = execute(&query);
        assert_eq!(result.sets[0].rows.len(), 1, "{query}");
        result.sets[0].rows[0][0].clone().unwrap()
    };
    let item = |parent: &str, label, name| {
        script(Target::Item(
            Group::table(label, &schema, object(parent)),
            name,
        ))
    };
    let fk = item("videos", "Chaves estrangeiras", "fk");
    let typed = object("tipada");
    assert_eq!(
        script(Target::Column(&schema, typed, &typed.columns[0])),
        get_ddl("tipada")
    );
    assert!(fk.contains(&format!("REFERENCES {schema}.destino")));
    assert_eq!(item("destino", "Referências", "videos · fk"), fk);
    assert!(item("h2", "Triggers", "t").contains(&format!(" ON {schema}.historico ")));
    assert!(item("h2", "Restrições", "historico_id_check").contains("ADD CONSTRAINT"));
    assert!(item("videos", "Restrições", "chave").contains("COMMENT ON CONSTRAINT"));
    assert!(item("videos", "Políticas", "restritiva").contains("AS RESTRICTIVE FOR UPDATE"));
    assert!(item("videos", "Regras", "cancelar").contains("DISABLE RULE"));
    let videos = object("videos");
    let col = videos
        .columns
        .iter()
        .find(|c| c.name == "contador")
        .unwrap();
    let add = script(Target::Column(&schema, videos, col));
    assert!(add.contains("CREATE SEQUENCE") && add.contains("OWNED BY"));
    execute(&format!(
        "SAVEPOINT add_col; ALTER TABLE videos DROP COLUMN contador CASCADE; {add} ROLLBACK TO add_col;"
    ));
    // A dropped object yields no script. The lookup must still restore the path.
    let stale = crate::ddl::relation(&schema, object("privado"));
    let peer = format!("{schema}_peer");
    execute(&format!(
        "SAVEPOINT original_namespace; CREATE SCHEMA {peer}; ALTER TABLE privado SET SCHEMA {peer}; CREATE TABLE privado (n int)"
    ));
    assert!(execute(&stale).sets[0].rows.is_empty());
    execute("ROLLBACK TO original_namespace; DROP TABLE privado");
    assert!(execute(&stale).sets[0].rows.is_empty());
    assert_eq!(
        execute("SHOW search_path").sets[0].rows[0][0].as_deref(),
        Some(schema.as_str())
    );
    execute("ROLLBACK");
}

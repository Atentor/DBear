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
            Command::Divider => {}
        }
    }
    items
}

#[test]
#[ignore = "Requires a disposable database and PGHOST, PGPORT, PGDATABASE, PGUSER, PGPASSWORD"]
fn native_menu_sql() {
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
    let (wake, events) = mpsc::channel();
    let session = Session::connect(profile, env::var("PGPASSWORD").unwrap(), move || {
        let _ = wake.send(());
    });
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
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("menu'\"_{stamp}");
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
                if expected == Some(*title) {
                    assert!(!result.rows.is_empty(), "{sql}");
                    expected = None;
                }
                if relation && *title == "DDL" {
                    assert_eq!(result.columns.len(), 1);
                    assert_eq!(result.rows.len(), 1);
                    assert!(
                        result.rows[0][0]
                            .as_deref()
                            .is_some_and(|ddl| ddl.starts_with("CREATE "))
                    );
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
    execute(&format!(
        "BEGIN; SET LOCAL search_path = pg_catalog; CREATE SCHEMA {ns};"
    ));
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
           CREATE TABLE {ns}.historico (id int) PARTITION BY RANGE (id);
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
    execute("ROLLBACK");
}

use super::*;
use database::{Catalog, Schema};

fn actions(menu: Menu) -> Vec<Action> {
    let mut result = vec![];
    for entry in menu.0 {
        match entry.command {
            Command::One(action) => result.push(action),
            Command::Sub(children) => result.extend(actions(children)),
            Command::Divider => {}
        }
    }
    result
}

fn table() -> DbObject {
    DbObject {
        oid: 99,
        kind: Kind::Table,
        name: "t'este".into(),
        routine_name: None,
        return_type: None,
        routine_args: None,
        is_domain: false,
        ordered_set: false,
        columns: vec![Column {
            name: "Id".into(),
            data_type: "NUMBER".into(),
            nullable: false,
            primary_key: true,
            details: Default::default(),
        }],
        table_options: None,
        size: None,
        sections: Default::default(),
    }
}

#[test]
fn oracle_database_menu_does_not_offer_postgres_tools() {
    let actions = actions(build(Target::Database("FREEPDB1")));
    assert!(actions.iter().any(|a| matches!(a, Action::Sessions(None))));
    assert!(actions.iter().any(|a| matches!(a, Action::Backup)));
    assert!(actions.iter().any(|a| matches!(a, Action::Restore)));
    for item in actions {
        match item {
            Action::Change(_) | Action::OpenDatabase(_) | Action::Maintenance { .. } => {
                panic!("{item:?}")
            }
            Action::Query { sql, .. } => assert!(!sql.contains("pg_") && !sql.ends_with(';')),
            Action::Inspect { spec, .. } => {
                assert_eq!(spec.engine, Engine::Oracle);
                assert!(
                    spec.sections
                        .iter()
                        .all(|(_, sql)| !sql.contains("pg_catalog"))
                );
            }
            _ => {}
        }
    }
}

#[test]
fn oracle_tabs_preserve_engine_and_do_not_execute_child_scripts_on_open() {
    let mut catalog = Catalog {
        engine: Engine::Oracle,
        schemas: vec![Schema {
            name: "Owner".into(),
            objects: vec![table()],
        }],
        ..Default::default()
    };
    let mut spec = ObjectSpec::relation(&catalog, 99).unwrap();
    assert_eq!(
        spec.data_sql(None),
        "SELECT *\nFROM \"Owner\".\"t'este\"\nORDER BY \"Id\""
    );
    assert!(
        spec.data_sql(Some((201, 200)))
            .ends_with("OFFSET 200 ROWS FETCH NEXT 201 ROWS ONLY")
    );
    assert_eq!(spec.diagram, Some(99));
    assert!(
        spec.sections
            .iter()
            .all(|(_, sql)| sql.starts_with("SELECT ") && !sql.contains("pg_catalog"))
    );
    assert!(
        spec.sections
            .iter()
            .any(|(page, sql)| *page == "DDL"
                && sql.contains("GET_DDL('TABLE', 't''este', 'Owner')"))
    );
    let Action::Change(mut rename) = spec.change(&catalog, true).unwrap() else {
        panic!()
    };
    rename.new_name = Some("Outro".into());
    assert_eq!(
        rename.sql().unwrap(),
        "ALTER TABLE \"Owner\".\"t'este\" RENAME TO \"Outro\""
    );
    rename.new_name = Some("Bad\"; DROP TABLE t".into());
    assert!(rename.sql().is_err());
    catalog.schemas[0].objects[0].name = "Outro".into();
    assert!(spec.refresh(&catalog));
    assert!(spec.data_sql(None).contains("\"Outro\""));
    catalog.engine = Engine::PostgreSql;
    assert!(!spec.refresh(&catalog));
}

#[test]
fn oracle_objects_do_not_inherit_postgres_scripts_or_create_options() {
    let mut obj = table();
    for kind in [
        Kind::Table,
        Kind::View,
        Kind::MaterializedView,
        Kind::Index,
        Kind::Function,
        Kind::Procedure,
        Kind::Sequence,
        Kind::DataType,
        Kind::Package,
        Kind::PackageBody,
        Kind::Synonym,
        Kind::Trigger,
    ] {
        obj.kind = kind;
        let target = Target::Object("APP", &obj);
        let Some(Action::Inspect { spec, .. }) = target.inspect_for(Engine::Oracle, None) else {
            panic!()
        };
        assert!(spec.sections.iter().any(|(name, _)| *name == "DDL"));
        let mut dropped = false;
        for action in actions(target.menu(Engine::Oracle)) {
            match target.route_for(Engine::Oracle, action) {
                Action::Maintenance { object, sql, .. } => {
                    assert!(object.unwrap().same_object(&spec));
                    assert!(!sql.contains("VACUUM") && !sql.contains("REINDEX"));
                }
                Action::Design(design) => {
                    assert!(!matches!(design.kind, "POLICY" | "RULE" | "PUBLICATION"))
                }
                Action::Editor { sql, .. } | Action::Query { sql, .. } => {
                    assert!(
                        !sql.contains("LIMIT ")
                            && !sql.contains("pg_catalog")
                            && !sql.contains("::reg")
                    );
                }
                Action::Change(change) if change.new_name.is_none() => {
                    assert!(!change.sql().unwrap().ends_with(';'));
                    dropped = true;
                }
                _ => {}
            }
        }
        assert!(dropped);
    }
}

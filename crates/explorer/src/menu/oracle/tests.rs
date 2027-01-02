use super::*;
use database::{Catalog, Schema};

const MODERN: Dialect = Dialect {
    engine: Engine::Oracle,
    delegated_schema: false,
    oracle_legacy: false,
    mysql_version: 0,
};
const LEGACY: Dialect = Dialect {
    engine: Engine::Oracle,
    delegated_schema: false,
    oracle_legacy: true,
    mysql_version: 0,
};

fn actions(menu: Menu) -> Vec<Action> {
    let mut result = vec![];
    for entry in menu.0 {
        match entry.command {
            Command::One(action) => result.push(action),
            Command::Sub(children) => result.extend(actions(children)),
            Command::Divider | Command::OpenScript => {}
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
fn script_entry_opens_the_ddl_for_the_selected_routine_in_either_dialect() {
    let mut obj = table();
    let pg = Dialect::default();
    for dialect in [pg, MODERN, LEGACY] {
        for kind in [Kind::Function, Kind::Procedure] {
            obj.kind = kind;
            let target = Target::Object("Owner", &obj);
            let menu = target.menu(dialect);
            assert_eq!(
                menu.0
                    .iter()
                    .filter(|entry| entry.title == "Abrir script"
                        && matches!(entry.command, Command::OpenScript))
                    .count(),
                1
            );
            let Some(Action::OpenScript(spec)) = target.script_action(dialect) else {
                panic!("missing script action");
            };
            assert!(spec.has_script());
            if dialect.engine == Engine::Oracle {
                assert!(spec.replaceable_definition());
                assert_eq!(spec.oracle_legacy(), dialect.oracle_legacy);
            } else {
                let ddl = spec.script_query().unwrap();
                assert!(ddl.contains("pg_get_functiondef") && ddl.contains("99::pg_catalog.oid"));
                let mut overload = obj.clone();
                overload.oid = 101;
                let Some(Action::OpenScript(other)) =
                    Target::Object("Owner", &overload).script_action(dialect)
                else {
                    panic!("missing overload");
                };
                assert!(!spec.same_object(&other));
                assert!(
                    other
                        .script_query()
                        .unwrap()
                        .contains("101::pg_catalog.oid")
                );
            }
        }
        let monitor = Target::Item(Group::new("Sessões"), "123 · teste · idle");
        assert!(monitor.script_action(dialect).is_none());
        assert!(
            !monitor
                .menu(dialect)
                .0
                .iter()
                .any(|entry| matches!(entry.command, Command::OpenScript))
        );
    }
}

#[test]
fn debug_menu_uses_routine_identity_and_only_stages_compilation() {
    let mut obj = table();
    for (kind, sql) in [
        (Kind::Function, "FUNCTION"),
        (Kind::Procedure, "PROCEDURE"),
        (Kind::PackageBody, "PACKAGE"),
        (Kind::Trigger, "TRIGGER"),
    ] {
        obj.kind = kind;
        let choices = actions(build(Target::Object("Loja", &obj), MODERN));
        assert!(choices.iter().any(|a| matches!(a, Action::Debug(t)
            if t.oid == obj.oid && t.schema == "Loja" && t.name == obj.name && t.kind == kind)));
        let body = if kind == Kind::PackageBody {
            " BODY"
        } else {
            ""
        };
        let ddl = format!(
            "ALTER {sql} \"Loja\".\"t'este\" COMPILE DEBUG{body} PLSQL_CODE_TYPE=INTERPRETED PLSQL_OPTIMIZE_LEVEL=1 REUSE SETTINGS"
        );
        assert!(
            choices
                .iter()
                .any(|a| matches!(a, Action::Editor { sql, ddl:true, .. } if sql == &ddl))
        );
    }
    obj.kind = Kind::Package;
    assert!(
        !actions(build(Target::Object("Loja", &obj), MODERN))
            .iter()
            .any(|a| matches!(a, Action::Debug(_)))
    );

    obj.name = "somar(a integer)".into();
    obj.routine_name = Some("somar".into());
    for kind in [Kind::Function, Kind::Procedure] {
        obj.kind = kind;
        let options = actions(super::super::build(Target::Object("Loja", &obj)));
        assert!(options.iter().any(|a| matches!(a, Action::Debug(t)
            if t.oid == obj.oid && t.name == "somar" && t.kind == kind)));
    }
}

#[test]
fn legacy_pages_and_context_menus_match_the_connected_catalog() {
    let mut object = table();
    let mut extra = object.columns[0].clone();
    extra.name = "DBEAR_ROW_0".into();
    extra.primary_key = false;
    object.columns.push(extra);
    let mut catalog = Catalog {
        engine: Engine::Oracle,
        oracle_legacy: true,
        schemas: vec![Schema {
            name: "Owner".into(),
            objects: vec![object.clone()],
        }],
        ..Default::default()
    };
    let mut spec = ObjectSpec::relation(&catalog, 99).unwrap();
    assert!(spec.oracle_legacy());
    let sql = spec.data_sql(Some((201, 200)));
    assert!(
        sql.starts_with(r#"SELECT "Id", "DBEAR_ROW_0" FROM ("#),
        "{sql}"
    );
    assert!(
        sql.contains("ROWNUM") && sql.contains("401") && !sql.contains("FETCH"),
        "{sql}"
    );
    assert!(sql.contains(r#"ORDER BY "Id""#));
    let Action::Change(mut rename) = spec.change(&catalog, true).unwrap() else {
        panic!()
    };
    rename.new_name = Some("é".repeat(15));
    assert!(rename.sql().is_ok());
    rename.new_name = Some("é".repeat(16));
    assert!(rename.sql().is_err());
    let check = |sql: &str| {
        let upper = sql.to_ascii_uppercase();
        for unsupported in [
            "OFFSET ",
            "FETCH FIRST",
            "FETCH NEXT",
            "ORACLE_MAINTAINED",
            "CON_NAME",
            "IDENTITY_COLUMN",
            "SEARCH_CONDITION_VC",
            "VISIBILITY",
            "SUBPROGRAM_ID",
            "DEFAULTED",
            "AUTHID",
        ] {
            assert!(!upper.contains(unsupported), "{unsupported} in {sql}");
        }
    };
    let inspect = |target: Target<'_>| {
        for action in actions(target.menu(LEGACY)) {
            match target.route_for(LEGACY, action) {
                Action::Query { sql, .. }
                | Action::Editor { sql, .. }
                | Action::Maintenance { sql, .. } => check(&sql),
                Action::Inspect { spec, .. } | Action::Edit(spec) => {
                    assert!(spec.oracle_legacy());
                    for (_, sql) in &spec.sections {
                        check(sql);
                    }
                    if spec.data.is_some() {
                        check(&spec.data_sql(Some((10, 20))));
                    }
                }
                _ => {}
            }
        }
    };
    inspect(Target::Database("XE"));
    inspect(Target::Schema("Owner"));
    inspect(Target::Column("Owner", &object, &object.columns[0]));
    for label in [
        "Restrições",
        "Índices",
        "Chaves estrangeiras",
        "Procedimentos",
    ] {
        inspect(Target::Item(Group::table(label, "Owner", &object), "TEST"));
    }
    for kind in [
        Kind::Table,
        Kind::View,
        Kind::MaterializedView,
        Kind::Index,
        Kind::Procedure,
        Kind::Package,
        Kind::PackageBody,
    ] {
        object.kind = kind;
        inspect(Target::Object("Owner", &object));
    }
    catalog.oracle_legacy = false;
    assert!(spec.refresh(&catalog));
    assert!(spec.data_sql(Some((201, 200))).contains("FETCH NEXT"));
}

#[test]
fn oracle_database_menu_does_not_offer_postgres_tools() {
    let actions = actions(build(Target::Database("FREEPDB1"), MODERN));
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
                assert_eq!(spec.engine(), Engine::Oracle);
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
        let Some(Action::Inspect { spec, .. }) = target.inspect_for(MODERN, None) else {
            panic!()
        };
        assert!(spec.sections.iter().any(|(name, _)| *name == "DDL"));
        let mut dropped = false;
        for action in actions(target.menu(MODERN)) {
            match target.route_for(MODERN, action) {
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

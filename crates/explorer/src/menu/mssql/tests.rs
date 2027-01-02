use super::*;
use database::{ResultSet, Schema};
fn catalog() -> Catalog {
    Catalog {
        engine: Engine::SqlServer,
        schemas: vec![Schema {
            name: "d]bo".into(),
            objects: vec![DbObject {
                name: "t]'a".into(),
                oid: 354,
                kind: Kind::Table,
                routine_name: None,
                return_type: None,
                routine_args: None,
                is_domain: false,
                ordered_set: false,
                columns: vec![],
                table_options: None,
                size: None,
                sections: database::Sections::from([("Índices".into(), vec!["ix".into()])]),
            }],
        }],
        ..Default::default()
    }
}
#[test]
fn sql_server_paging_rename_and_scoped_index_actions() {
    let c = catalog();
    let spec = ObjectSpec::relation(&c, 354).unwrap();
    let data = spec.data_sql(Some((20, 80)));
    assert_eq!(
        data,
        "SELECT *\nFROM [d]]bo].[t]]'a]\nORDER BY (SELECT NULL)\nOFFSET 80 ROWS FETCH NEXT 20 ROWS ONLY"
    );
    let Some(Action::Change(mut change)) = spec.change(&c, true) else {
        panic!()
    };
    change.new_name = Some("x'novo]".into());
    assert_eq!(
        change.sql().unwrap(),
        "EXEC sys.sp_rename @objname=N'[d]]bo].[t]]''a]', @objtype=N'OBJECT', @newname=N'x''novo]'"
    );
    change.new_name = Some("𐍈".repeat(65));
    assert!(change.sql().is_err());
    let child = spec.selected_item(&c, "Índices", "ix").unwrap();
    let Some(Action::Change(change)) = child.change(&c, false) else {
        panic!()
    };
    assert_eq!(change.sql().unwrap(), "DROP INDEX [ix] ON [d]]bo].[t]]'a]");
}
#[test]
fn sql_server_module_grid_preserves_order_and_schema() {
    let c = catalog();
    let Some(Action::Inspect { spec, .. }) = Target::Schema("d]bo").open(&c) else {
        panic!()
    };
    let set = ResultSet {
        columns: vec!["Nome".into(), "ID".into()],
        rows: vec![
            vec![Some("proc".into()), Some("37".into())],
            vec![Some("fun'ção".into()), Some("5".into())],
        ],
        ..Default::default()
    };
    let sql = spec.section_row_ddl("Procedures", &set, &[1, 0]).unwrap();
    assert!(sql.contains("(0,5,N'fun''ção'),(1,37,N'proc')"));
    assert!(sql.contains("SCHEMA_ID(N'd]bo')"));
}

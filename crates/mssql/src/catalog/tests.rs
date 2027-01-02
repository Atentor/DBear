use super::*;
use database::{Profile, TlsMode};

#[tokio::test]
#[ignore = "SQL Server local descartável com DBEAR_MSSQL_PORT e DBEAR_MSSQL_PASSWORD"]
async fn sql_server_catalog_scopes_and_protected_changes() {
    let profile = Profile {
        engine: Engine::SqlServer,
        host: "127.0.0.1".into(),
        user: "sa".into(),
        database: "dbear".into(),
        port: std::env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
        tls: TlsMode::Require,
        ..Default::default()
    };
    let (mut conn, _, _) = crate::connect(&profile, std::env::var("DBEAR_MSSQL_PASSWORD").unwrap())
        .await
        .unwrap();
    let schema = format!("dbear_catalog_{}", std::process::id());
    let s = schema.as_str();
    assert!(
        databases(&mut conn)
            .await
            .unwrap()
            .contains(&"dbear".to_owned())
    );
    for sql in [
        "BEGIN TRANSACTION".to_owned(),
        format!("CREATE SCHEMA {s}"),
        format!("CREATE TABLE {s}.parent (a int NOT NULL,b int NOT NULL,PRIMARY KEY(a,b))"),
        format!(
            "CREATE TABLE {s}.[c]]h] (id int IDENTITY PRIMARY KEY,a int,b int,[náme] nvarchar(80) DEFAULT N'Água',total AS (a+b),CONSTRAINT fk_p FOREIGN KEY(a,b) REFERENCES {s}.parent(a,b))"
        ),
        format!("CREATE INDEX ix ON {s}.[c]]h](a,b)"),
        format!("CREATE TYPE {s}.code FROM nvarchar(8)"),
        format!("CREATE VIEW {s}.[v]]1] AS SELECT a,b FROM {s}.parent"),
        format!("CREATE VIEW {s}.indexed_v WITH SCHEMABINDING AS SELECT a,b FROM {s}.parent"),
        format!("CREATE UNIQUE CLUSTERED INDEX pk_v ON {s}.indexed_v(a,b)"),
        format!("CREATE OR ALTER PROC {s}.p @v int AS SELECT @v AS valor;"),
        format!("CREATE FUNCTION {s}.f(@x int) RETURNS int AS BEGIN RETURN @x; END"),
        format!("CREATE TRIGGER {s}.tr ON {s}.[c]]h] AFTER INSERT AS BEGIN SET NOCOUNT ON; END"),
    ] {
        rows(&mut conn, &sql)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    let cat = load(&mut conn, s, &Scope::Full).await.unwrap();
    assert!(cat.schemas.len() == 1 && cat.schemas[0].name == s);
    assert!(cat.server_version_num >= 140000);
    let objs = &cat.schemas[0].objects;
    let table = objs.iter().find(|o| o.name == "c]h").unwrap();
    assert_eq!(table.columns[0].details.identity, "IDENTITY(1,1)");
    assert_eq!(table.columns[3].data_type, "nvarchar(80)");
    assert!(
        table.columns[3]
            .details
            .default_sql
            .as_ref()
            .unwrap()
            .contains("Água")
    );
    assert!(!table.columns[4].details.generated.is_empty());
    assert_eq!(table.sections["Chaves estrangeiras"], ["fk_p"]);
    let parent = objs.iter().find(|o| o.name == "parent").unwrap();
    assert!(parent.columns.iter().all(|col| col.primary_key));
    assert_eq!(parent.sections["Referências"], ["fk_p"]);
    let mut snapshot = load(&mut conn, s, &Scope::Roots).await.unwrap();
    for scope in [
        Scope::Names,
        Scope::Group(s.into(), Kind::Table),
        Scope::Object(s.into(), Kind::Table, table.oid, table.name.clone()),
        Scope::Lookup {
            schema: Some(s.into()),
            name: "parent".into(),
        },
        Scope::Search("fk_p".into(), vec![s.into()]),
        Scope::Sections,
    ] {
        snapshot.merge(scope.clone(), load(&mut conn, s, &scope).await.unwrap());
    }
    assert_eq!(snapshot.search_parents.unwrap()[s].len(), 2);
    let expected = Some(("náme".into(), column_fingerprint(&table.columns[3])));
    verify_table(&mut conn, s, "c]h", table.oid, expected.clone())
        .await
        .unwrap();
    assert!(
        verify_table(&mut conn, s, "parent", table.oid, None)
            .await
            .is_err()
    );
    rows(
        &mut conn,
        &format!("ALTER TABLE {s}.[c]]h] ALTER COLUMN [náme] nvarchar(150) NULL"),
    )
    .await
    .unwrap();
    assert!(
        verify_table(&mut conn, s, "c]h", table.oid, expected)
            .await
            .is_err()
    );
    for name in ["v]1", "p", "f", "tr"] {
        let oid = objs.iter().find(|o| o.name == name).unwrap().oid;
        let marker = format!("/*dbear:edit-mssql*/ {oid}");
        let (_, original) = edit_definition(&mut conn, s, &marker).await.unwrap();
        let sql = format!("{original}\n-- alterado");
        let replacement = replace_definition(&mut conn, s, &marker, &original, oid, &sql)
            .await
            .unwrap();
        assert!(replacement.contains("-- alterado"));
        assert!(
            replace_definition(&mut conn, s, &marker, &original, oid, &sql)
                .await
                .is_err()
        );
    }
    rows(&mut conn, &format!("DISABLE TRIGGER {s}.tr ON {s}.[c]]h]"))
        .await
        .unwrap();
    for name in ["tr", "indexed_v"] {
        let oid = objs.iter().find(|o| o.name == name).unwrap().oid;
        let marker = format!("/*dbear:edit-mssql*/ {oid}");
        let (_, original) = edit_definition(&mut conn, s, &marker).await.unwrap();
        let err = replace_definition(&mut conn, s, &marker, &original, oid, &original)
            .await
            .unwrap_err();
        assert!(err.contains("view indexada"), "{err}");
    }
    rows(&mut conn, "ROLLBACK").await.unwrap();
}

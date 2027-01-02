use super::*;
use database::{
    Command, DatabaseProvider, DatabaseSession, Engine, Event, Profile, SessionPurpose, TlsMode,
};
use explorer::{Action, Group, ObjectSpec, Target};

#[test]
fn sql_server_types_and_identifiers_allow_only_a_single_target() {
    let catalog = Catalog {
        engine: Engine::SqlServer,
        ..Default::default()
    };
    let d = Design::new("TABLE", Some("s"), None);
    let mut form = SqlServerForm::new(&d);
    form.fields.push(Field {
        name: "nota]".into(),
        ty: "decimal(18, 2)".into(),
        default: "0".into(),
        ..Default::default()
    });
    let sql = form.sql(&d, &catalog, "s", "", "t]x").unwrap();
    assert!(sql.contains("CREATE TABLE [s].[t]]x]"));
    assert!(sql.contains("[nota]]] decimal(18,2) NULL DEFAULT (0)"));
    assert!(form.sql(&d, &catalog, "s", "", "#temporary").is_err());
    for bad in [
        "nvarchar(4001)",
        "varchar",
        "nvarchar",
        "binary",
        "varchar(20)) DROP TABLE t --",
        "decimal(1,2)",
        "int NOT NULL",
        "float(0)",
        "numeric(18,2); CREATE DATABASE x",
    ] {
        assert!(data_type(bad, &catalog).is_err(), "{bad}");
    }
    let p = Design::new("PROCEDURE", Some("s"), None);
    let mut form = SqlServerForm::new(&p);
    assert!(form.sql(&p, &catalog, "s", "", "##global").is_err());
    form.source.push_str("\nGO\nDROP TABLE t");
    assert!(form.sql(&p, &catalog, "s", "", "proc").is_err());
}

#[test]
fn sql_server_identity_and_type_validation() {
    let cat = Catalog::default();
    let mut f = Field {
        identity: true,
        ty: "bigint".into(),
        seed: "10".into(),
        step: "-5".into(),
        ..Default::default()
    };
    assert_eq!(
        f.definition(&cat, "a", None).unwrap(),
        "[a] bigint IDENTITY(10,-5) NOT NULL"
    );
    f.step = "0".into();
    assert!(f.definition(&cat, "a", None).is_err());
    f.step = "1".into();
    f.ty = "decimal(24,2)".into();
    assert!(f.definition(&cat, "a", None).is_err());
}

fn receive(session: &dyn DatabaseSession) -> Event {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Some(event) = session.try_recv() {
            return event;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "SQL Server sem resposta"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
fn connect(schema: &str) -> Box<dyn DatabaseSession> {
    let profile = Profile {
        engine: Engine::SqlServer,
        host: "127.0.0.1".into(),
        user: "sa".into(),
        database: "dbear".into(),
        port: std::env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
        tls: TlsMode::Require,
        schema: schema.to_owned(),
        ..Profile::default()
    };
    let session = dbear_mssql::Provider.open(
        profile,
        std::env::var("DBEAR_MSSQL_PASSWORD").unwrap(),
        SessionPurpose::Editor,
        Box::new(|| {}),
    );
    match receive(&*session) {
        Event::Connected(_) => {}
        e => panic!("{e:?}"),
    }
    session
}
fn run(db: &dyn DatabaseSession, cmd: Command) -> database::QueryResult {
    let debug = match &cmd {
        Command::Execute(sql)
        | Command::ApplyDdl(sql)
        | Command::ApplyTableDdl { sql, .. }
        | Command::ReplaceDefinition { sql, .. } => sql.clone(),
        _ => String::new(),
    };
    db.send(cmd).unwrap();
    match receive(db) {
        Event::Finished(result) => result,
        e => panic!("{debug} · {e:?}"),
    }
}

#[test]
#[ignore = "SQL Server local descartável com DBEAR_MSSQL_PORT e DBEAR_MSSQL_PASSWORD"]
fn sql_server_designer_and_inspector_roundtrip() {
    let schema = format!("dbear_design_{}", std::process::id());
    let server = connect("dbo");
    run(
        &*server,
        Command::ApplyDdl(format!("CREATE SCHEMA {schema}")),
    );
    let result = std::panic::catch_unwind(|| exercise(schema.clone()));
    run(&*server, Command::ApplyDdl(format!("DROP SCHEMA {schema}")));
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

fn exercise(schema: String) {
    let db = connect(&schema);
    let query = |sql: String| run(&*db, Command::Execute(sql));
    let catalog = || {
        db.send(Command::LoadCatalog).unwrap();
        match receive(&*db) {
            Event::Catalog(cat) => cat,
            e => panic!("{e:?}"),
        }
    };
    query("BEGIN TRANSACTION".into());
    for (kind, name) in [
        ("TABLE", "parent"),
        ("TABLE", "filh]o"),
        ("VIEW", "v"),
        ("PROCEDURE", "p"),
        ("FUNCTION", "f"),
        ("SEQUENCE", "seq"),
        ("TYPE", "codigo"),
        ("SYNONYM", "alias"),
    ] {
        let d = Design::new(kind, Some(&schema), None);
        let mut form = SqlServerForm::new(&d);
        form.target = "parent".into();
        if kind == "TABLE" {
            form.fields.push(Field {
                name: "pid".into(),
                ty: "int".into(),
                ..Default::default()
            });
            form.fields.push(Field {
                name: "nome".into(),
                default: "N'Água'".into(),
                ..Default::default()
            });
        }
        let sql = form.sql(&d, &catalog(), &schema, "", name).unwrap();
        run(&*db, Command::ApplyDdl(sql));
    }
    for (kind, name) in [
        ("EDIT COLUMN", "nome"),
        ("COLUMN", "outra"),
        ("FOREIGN KEY", "fk_parent"),
        ("INDEX", "ix_pid"),
        ("INDEX", "ix_store"),
        ("TRIGGER", "tr"),
        ("CONSTRAINT", "uq_nome"),
        ("EDIT TABLE", "filh]o"),
    ] {
        let cat = catalog();
        let obj = table(&cat, &schema, "filh]o").unwrap();
        let mut d = Design::new(kind, Some(&schema), Some(obj));
        if kind == "EDIT COLUMN" {
            d.column = Some(obj.columns[2].clone());
        }
        let mut form = SqlServerForm::new(&d);
        form.selected
            .push(if kind == "CONSTRAINT" { "nome" } else { "pid" }.into());
        form.target = "parent".into();
        form.references.push("id".into());
        if kind == "EDIT COLUMN" {
            form.fields[0].ty = "nvarchar(180)".into();
        }
        if kind == "EDIT TABLE" {
            form.source = "D'Ávila".into();
        }
        if name == "ix_pid" {
            form.included.push("nome".into());
            form.descending.insert("pid".into());
            form.source = "pid IS NOT NULL".into();
        } else if name == "ix_store" {
            form.mode = "NONCLUSTERED COLUMNSTORE";
        }
        let sql = form.sql(&d, &cat, &schema, &obj.name, name).unwrap();
        run(
            &*db,
            Command::ApplyTableDdl {
                sql,
                schema: schema.clone(),
                table: obj.name.clone(),
                oid: obj.oid,
                column: d
                    .column
                    .as_ref()
                    .map(|c| (c.name.clone(), dbear_mssql::column_fingerprint(c))),
            },
        );
    }
    query(format!(
        "ALTER TABLE {} ADD [segredo] nvarchar(30) MASKED WITH (FUNCTION='email()') NULL",
        qualified(&schema, "filh]o").unwrap()
    ));
    let previous = catalog();
    let child = table(&previous, &schema, "filh]o").unwrap();
    let mut comment = Design::new("EDIT COLUMN", Some(&schema), Some(child));
    comment.column = Some(child.columns[2].clone());
    let mut f = SqlServerForm::new(&comment);
    f.mode = "Comentário";
    f.source = "D'Ávila · texto".into();
    let original = f
        .sql(&comment, &previous, &schema, &child.name, "nome")
        .unwrap();
    run(&*db, Command::ApplyDdl(original.clone()));
    // Even with a case-insensitive database, stale edits must not overwrite a changed description.
    db.send(Command::ApplyDdl(original)).unwrap();
    let Event::Error(error) = receive(&*db) else {
        panic!("edição antiga aceita")
    };
    assert!(error.contains("comentário mudou"), "{error}");
    let c = catalog();
    let obj = table(&c, &schema, "filh]o").unwrap();
    assert_eq!(obj.table_options.as_ref().unwrap().comment, "D'Ávila");
    assert_eq!(obj.columns[2].data_type, "nvarchar(180)");
    assert_eq!(obj.columns[2].details.comment, "D'Ávila · texto");
    let inspect = |target: Target<'_>| {
        let Some(Action::Inspect { spec, .. }) = target.open(&c) else {
            panic!("Inspeção indisponível")
        };
        for (page, sql) in &spec.sections {
            let mut result = query(sql.clone());
            if spec.section_has_row_ddl(page) && !result.sets[0].rows.is_empty() {
                let sql = spec.section_row_ddl(page, &result.sets[0], &[0]).unwrap();
                let ddl = crate::designer::definition::ddl_text(&mut query(sql)).unwrap();
                assert!(ddl.ends_with("GO"));
            }
            if *page == "DDL" {
                let ddl = crate::designer::definition::ddl_text(&mut result)
                    .unwrap_or_else(|e| panic!("{}: {e}", spec.path));
                assert!(!ddl.is_empty());
                if spec.title == "filh]o" {
                    assert!(
                        ddl.contains("INCLUDE ([nome])")
                            && ddl.contains("[pid] DESC")
                            && ddl.contains("NONCLUSTERED COLUMNSTORE INDEX [ix_store]")
                            && ddl.contains("MASKED WITH (FUNCTION = 'email()')")
                            && ddl.contains("D''Ávila · texto")
                            && ddl.contains("[fk_parent]")
                            && ddl.contains("IDENTITY(1,1)"),
                        "{ddl}"
                    );
                }
            }
        }
        if let Some((oid, marker)) = spec.editable_script_query() {
            let definition =
                crate::designer::definition::ddl_text(&mut query(marker.clone())).unwrap();
            run(
                &*db,
                Command::ReplaceDefinition {
                    sql: format!("{definition}\n-- edição"),
                    original: definition.into(),
                    query: marker,
                    schema: schema.clone(),
                    oid,
                },
            );
        }
        if spec.diagram.is_some() {
            let result = query(crate::diagram::query_for(&spec));
            let rows = &result.sets[0].rows;
            assert_eq!(rows[0][0], spec.diagram.map(|n| n.to_string()));
            assert!(rows.iter().any(|r| r[9].as_deref() == Some("fk_parent")));
        }
        if spec.data.is_some() {
            query(spec.data_sql(Some((20, 0))));
        }
    };
    inspect(Target::Database("dbear"));
    inspect(Target::Schema(&schema));
    for group in [
        "Servidor",
        "Banco",
        "Bloqueios",
        "Papéis",
        "Grupos de arquivos",
    ] {
        for name in c.sections.get(group).into_iter().flatten() {
            inspect(Target::Item(Group::new(group), name));
        }
    }
    for obj in &c.schemas[0].objects {
        inspect(Target::Object(&schema, obj));
        for col in &obj.columns {
            inspect(Target::Column(&schema, obj, col));
        }
        for (label, names) in &obj.sections {
            for item in names {
                inspect(Target::Item(Group::table(label, &schema, obj), item));
            }
        }
    }
    let relation = ObjectSpec::relation(&c, obj.oid).unwrap();
    // Execute the generated logical table script and verify the recreated
    // relation, then restore the fixture and its triggers in the same transaction.
    let ddl =
        crate::designer::definition::ddl_text(&mut query(relation.script_query().unwrap().into()))
            .unwrap();
    query("SAVE TRANSACTION check_ddl".into());
    query(format!(
        "DROP TABLE {}",
        qualified(&schema, &obj.name).unwrap()
    ));
    run(&*db, Command::ApplyDdl(ddl));
    let recreated = catalog();
    let copy = table(&recreated, &schema, &obj.name).unwrap();
    assert_eq!(
        copy.columns[2].details.comment,
        obj.columns[2].details.comment
    );
    assert_eq!(
        copy.sections["Chaves estrangeiras"],
        obj.sections["Chaves estrangeiras"]
    );
    assert_eq!(copy.sections["Índices"], obj.sections["Índices"]);
    query("ROLLBACK TRANSACTION check_ddl".into());
    let Some(Action::Change(mut change)) = relation.change(&c, true) else {
        panic!()
    };
    change.new_name = Some("nov'o]".into());
    run(&*db, Command::ApplyDdl(change.sql().unwrap()));
    assert!(table(&catalog(), &schema, "nov'o]").is_some());
    query("ROLLBACK".into());
}

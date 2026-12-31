use super::*;
use crate::designer::{Designer, Form};
use crate::provider::Session;
use database::{Command, Engine, Event, Profile, QueryResult, TlsMode};
use explorer::ObjectSpec;
use std::{
    env,
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

fn draft(
    kind: &'static str,
    owner: &str,
    name: &str,
    parent: Option<&DbObject>,
    edit: impl FnOnce(&mut OracleForm),
) -> Designer {
    let spec = Design::new(kind, Some(owner), parent);
    let mut draft = Designer::new_for(spec, egui::Id::unique((kind, name)), Engine::Oracle);
    draft.name = name.to_owned();
    let Form::Oracle(form) = &mut draft.form else {
        panic!()
    };
    edit(form);
    draft
}

#[test]
fn oracle_drafts_guard_dialect_identifiers_and_statement_boundaries() {
    let mut catalog = Catalog {
        engine: Engine::Oracle,
        schemas: vec![database::Schema {
            name: "A'B".into(),
            objects: vec![],
        }],
        ..Default::default()
    };
    let table = draft("TABLE", "A'B", "ITEM", None, |f| {
        f.fields[0].name = "ID".into();
        f.fields[0].pk = true;
    });
    assert_eq!(
        table.sql(&catalog).unwrap(),
        "CREATE TABLE \"A'B\".\"ITEM\" (\n    \"ID\" VARCHAR2(100 CHAR),\n    PRIMARY KEY (\"ID\")\n)"
    );
    assert!(ident(&"é".repeat(64)).is_ok());
    assert!(ident(&"é".repeat(65)).is_err());
    assert!(ident("X\"; DROP USER A").is_err());
    let bad = draft("VIEW", "A'B", "V", None, |f| {
        f.source = "SELECT 1 FROM dual; DROP TABLE t".into()
    });
    assert!(bad.sql(&catalog).is_err());
    let bad = draft("PROCEDURE", "A'B", "P", None, |f| {
        f.source = "IS BEGIN NULL; END;\n/\nDROP TABLE T;".into()
    });
    assert!(bad.sql(&catalog).is_err());
    let routine = draft("FUNCTION", "A'B", "F", None, |_| {});
    assert!(routine.sql(&catalog).unwrap().ends_with("END;"));
    let spec = ObjectSpec::created(&catalog, "SCHEMA", "", "A'B").unwrap();
    assert!(
        spec.sections
            .iter()
            .all(|(_, sql)| sql.contains("'A''B'") && !sql.contains("pg_catalog"))
    );
    assert!(spec.section_design(&catalog, "Packages").is_some());
    assert!(spec.section_design(&catalog, "Políticas").is_none());
    catalog.engine = Engine::PostgreSql;
    assert!(routine.sql(&catalog).is_err());
    assert!(spec.target(&catalog).is_none());
}

#[test]
fn identifier_limit_follows_compatibility_and_server_not_transport() {
    let mut server = Catalog {
        engine: Engine::Oracle,
        server_version_num: 190000,
        oracle_compatible: Some(120100),
        ..Default::default()
    };
    assert!(short_identifiers(&server));
    server.oracle_compatible = Some(120200);
    assert!(!short_identifiers(&server));
    server.oracle_compatible = None;
    assert!(!short_identifiers(&server));
    server.server_version_num = 120100;
    assert!(short_identifiers(&server));
}

#[test]
fn legacy_designer_rejects_long_names_and_modern_ddl() {
    let catalog = Catalog {
        engine: Engine::Oracle,
        oracle_legacy: true,
        server_version_num: 100200,
        schemas: vec![database::Schema {
            name: "LEGACY".into(),
            objects: vec![],
        }],
        ..Default::default()
    };
    let good = draft("TABLE", "LEGACY", &"é".repeat(15), None, |form| {
        form.fields[0].name = "ID".into()
    });
    assert!(good.sql(&catalog).is_ok());
    let bad = draft("TABLE", "LEGACY", "OK", None, |form| {
        form.fields[0].name = "é".repeat(16)
    });
    assert!(bad.sql(&catalog).unwrap_err().contains("30 bytes"));
    let view = |source: &str| {
        draft("VIEW", "LEGACY", "VIEW_1", None, |form| {
            form.source = source.into()
        })
        .sql(&catalog)
    };
    assert!(
        view("SELECT 'abcdefghijklmnopqrstuvwxyz0123456789' AS V FROM dual WHERE ROWNUM <= 10")
            .is_ok()
    );
    assert!(view("SELECT * FROM dual FETCH FIRST 1 ROWS ONLY").is_err());
    assert!(view("SELECT * FROM dual OFFSET 5 ROWS").is_err());
    assert!(!uses_row_limiting_clause(
        "SELECT offset, \"fetch\" FROM items"
    ));
    assert!(uses_row_limiting_clause(
        "SELECT * FROM x FETCH NEXT 1 ROW ONLY"
    ));
    assert!(default_expression("my_seq.nextval", &catalog).is_err());
    assert!(default_expression("'nextval'", &catalog).is_ok());
}

#[test]
fn oracle_controls_render_in_narrow_tabs_and_preserve_catalog_type() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let catalog = Catalog {
        engine: Engine::Oracle,
        ..Default::default()
    };
    for kind in [
        "TABLE",
        "COLUMN",
        "EDIT TABLE",
        "EDIT COLUMN",
        "CONSTRAINT",
        "FOREIGN KEY",
        "INDEX",
        "VIEW",
        "MATERIALIZED VIEW",
        "SEQUENCE",
        "FUNCTION",
        "PROCEDURE",
        "PACKAGE",
        "PACKAGE BODY",
        "TYPE",
        "SYNONYM",
        "TRIGGER",
    ] {
        let mut design = Design::new(kind, Some("APP"), None);
        if kind == "EDIT COLUMN" {
            design.column = Some(Column {
                name: "TOTAL".into(),
                data_type: "NUMBER(11,2)".into(),
                nullable: false,
                primary_key: false,
                details: database::ColumnDetails {
                    type_name: "NUMBER".into(),
                    default_sql: Some("0".into()),
                    comment: "Total da venda".into(),
                    ..Default::default()
                },
            });
        }
        let mut form = OracleForm::new(&design);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Default::default(),
                egui::vec2(480., 440.),
            )),
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| {
            form.show(ui, &design, &catalog, "APP", "");
        });
        frame.drop_without_applying_deltas();
        if let Some(column) = &design.column {
            assert_eq!(form.source, "0");
            assert_eq!(form.new_name, "TOTAL");
            assert_eq!(form.note, "Total da venda");
            assert_eq!(
                form.fields[0].definition(&catalog).unwrap(),
                format!("{} NOT NULL", column.data_type)
            );
        }
    }
}

struct Live {
    db: Session,
    rx: mpsc::Receiver<()>,
    cleanup: Vec<String>,
}

impl Live {
    fn next(&self) -> Event {
        self.rx.recv_timeout(Duration::from_secs(60)).unwrap();
        self.db.try_recv().unwrap()
    }
    fn exec(&self, sql: &str) -> QueryResult {
        let command = if sql.starts_with("SELECT ") || sql.starts_with("WITH ") {
            Command::Execute(sql.to_owned())
        } else {
            Command::ApplyDdl(sql.to_owned())
        };
        self.db.send(command).unwrap();
        match self.next() {
            Event::Finished(result) => result,
            event => panic!("{event:?}\n{sql}"),
        }
    }
    fn catalog(&self) -> Catalog {
        self.db.send(Command::LoadCatalog).unwrap();
        match self.next() {
            Event::Catalog(catalog) => catalog,
            event => panic!("{event:?}"),
        }
    }
    fn inspect(&self, spec: &ObjectSpec) {
        assert!(!spec.sections.is_empty());
        for (page, sql) in &spec.sections {
            assert!(!sql.ends_with(';') && !sql.contains("pg_catalog"));
            let result = self.exec(sql);
            assert_eq!(result.sets.len(), 1, "{sql}");
            if *page == "DDL" {
                assert!(
                    result.sets[0].rows[0][0]
                        .as_ref()
                        .is_some_and(|text| !text.trim().is_empty()),
                    "{sql}"
                );
                if spec.replaceable_definition() {
                    let definition = result.sets[0].rows[0][0].as_deref().unwrap().trim();
                    assert!(definition.starts_with("CREATE OR REPLACE"), "{definition}");
                    let commands = database::oracle_statements(definition);
                    assert!(!commands.is_empty() && commands.len() <= 2);
                    for statement in commands {
                        self.exec(statement);
                    }
                }
            }
            if *page == "Erros" {
                assert!(result.sets[0].rows.is_empty(), "{result:?}");
            }
        }
        if spec.data.is_some() {
            let sql = spec.data_sql(Some((201, 0)));
            if spec.oracle_legacy() {
                assert!(sql.contains("ROWNUM <= 201"));
                let initial = self.exec(&sql);
                let next = self.exec(&spec.data_sql(Some((201, 200))));
                assert_eq!(initial.sets[0].columns, next.sets[0].columns);
                return;
            }
            assert!(sql.ends_with("OFFSET 0 ROWS FETCH NEXT 201 ROWS ONLY"));
            self.exec(&sql);
        }
    }
}

impl Drop for Live {
    fn drop(&mut self) {
        for sql in self.cleanup.iter().rev() {
            if self.db.send(Command::ApplyDdl(sql.clone())).is_ok()
                && self.rx.recv_timeout(Duration::from_secs(15)).is_ok()
                && !matches!(self.db.try_recv(), Some(Event::Finished(_)))
            {
                eprintln!("Falhou a limpeza de {sql}");
            }
        }
    }
}

#[test]
#[ignore = "Requires a disposable loopback Oracle service with ORACLE_ settings"]
fn oracle_ddl_inspectors_and_diagram() {
    let host = env::var("ORACLE_HOST").unwrap();
    assert_eq!(host, "127.0.0.1");
    let client = env::var("DBEAR_TEST_OCI").ok();
    let legacy = client.is_some();
    let profile = Profile {
        engine: Engine::Oracle,
        oracle_legacy: legacy,
        oracle_sid: env::var("ORACLE_SID").is_ok_and(|s| s == "1" || s == "true"),
        oracle_client_dir: client.unwrap_or_default(),
        host,
        port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
        database: env::var("ORACLE_SERVICE").unwrap(),
        user: env::var("ORACLE_USER").unwrap(),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel();
    let db = Session::connect(profile, env::var("ORACLE_PASSWORD").unwrap(), move || {
        let _ = tx.send(());
    });
    let mut live = Live {
        db,
        rx,
        cleanup: vec![],
    };
    assert!(matches!(live.next(), Event::Connected(_)));
    let catalog = live.catalog();
    let owner = &catalog.default_schema;
    assert_eq!(catalog.engine, Engine::Oracle);
    assert_eq!(catalog.oracle_legacy, catalog.server_version_num < 120000);
    live.inspect(&ObjectSpec::created(&catalog, "SCHEMA", "", owner).unwrap());
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros();
    let prefix = format!("DBR_{stamp}");
    let table_name = format!("{prefix}_T");
    let table_q = qualified(owner, &table_name).unwrap();
    let mut created = vec![];
    for (kind, suffix) in [
        ("TABLE", "T"),
        ("VIEW", "V"),
        ("SEQUENCE", "S"),
        ("FUNCTION", "F"),
        ("PROCEDURE", "P"),
        ("PACKAGE", "PK"),
        ("PACKAGE BODY", "PK"),
        ("TYPE", "TY"),
        ("SYNONYM", "SY"),
        ("MATERIALIZED VIEW", "MV"),
    ] {
        let name = format!("{prefix}_{suffix}");
        let catalog = if kind == "SYNONYM" {
            live.catalog()
        } else {
            catalog.clone()
        };
        let form = draft(kind, owner, &name, None, |form| match kind {
            "TABLE" => {
                form.fields[0].name = "ID".into();
                form.fields[0].pk = true;
                let mut other = Field::default();
                other.name = "PARENT_ID".into();
                form.fields.push(other);
            }
            "VIEW" | "MATERIALIZED VIEW" => form.source = format!("SELECT ID FROM {table_q}"),
            "SYNONYM" => form.other_table.clone_from(&table_name),
            _ => {}
        });
        let sql = form.sql(&catalog).unwrap();
        live.exec(&sql);
        if kind != "PACKAGE BODY" {
            live.cleanup.push(format!(
                "DROP {kind} {}{}",
                qualified(owner, &name).unwrap(),
                if kind == "TABLE" { " PURGE" } else { "" }
            ));
        }
        created.push((kind, name));
    }
    let catalog = live.catalog();
    let parent = table(&catalog, owner, &table_name, false).unwrap();
    for (kind, suffix) in [
        ("COLUMN", "C"),
        ("CONSTRAINT", "CK"),
        ("FOREIGN KEY", "FK"),
        ("INDEX", "IX"),
        ("TRIGGER", "TR"),
    ] {
        let name = format!("{prefix}_{suffix}");
        let form = draft(kind, owner, &name, Some(parent), |form| match kind {
            "CONSTRAINT" => {
                form.mode = "CHECK";
                form.source = "LENGTH(ID) > 0".into();
            }
            "FOREIGN KEY" => {
                form.selected.push("PARENT_ID".into());
                form.other_table.clone_from(&table_name);
                form.other_columns.push("ID".into());
            }
            "INDEX" => form.selected.push("PARENT_ID".into()),
            _ => {}
        });
        live.exec(&form.sql(&catalog).unwrap());
        if matches!(kind, "INDEX" | "TRIGGER") {
            created.push((kind, name));
        }
    }
    let form = draft("EDIT TABLE", owner, &table_name, Some(parent), |form| {
        form.note = "Teste d'água".into()
    });
    live.exec(&form.sql(&catalog).unwrap());
    let old_name = format!("{prefix}_C");
    let new_name = format!("{prefix}_EDIT");
    for mode in ["Tipo", "Padrão", "Definir NOT NULL", "Comentário", "Nome"] {
        let current = live.catalog();
        let spec = ObjectSpec::created(&current, "TABLE", owner, &table_name).unwrap();
        let edit = spec.edit_column(&current, Some(&old_name)).unwrap();
        let mut column = edit.column.clone().unwrap();
        let mut draft = Designer::new_for(edit, egui::Id::unique(mode), Engine::Oracle);
        let Form::Oracle(fields) = &mut draft.form else {
            panic!()
        };
        fields.mode = mode;
        match mode {
            "Tipo" => {
                column.data_type = "VARCHAR2(153 BYTE)".into();
                fields.fields[0] = Field::from_column(&column);
            }
            "Padrão" => fields.source = "'sem dados'".into(),
            "Comentário" => fields.note = "D'água".into(),
            "Nome" => fields.new_name.clone_from(&new_name),
            _ => {}
        }
        live.exec(&draft.sql(&current).unwrap());
    }
    let catalog = live.catalog();
    let edited = table(&catalog, owner, &table_name, false)
        .unwrap()
        .columns
        .iter()
        .find(|c| c.name == new_name)
        .unwrap();
    assert_eq!(edited.data_type, "VARCHAR2(153 BYTE)");
    assert_eq!(edited.details.comment, "D'água");
    assert_eq!(edited.details.default_sql.as_deref(), Some("'sem dados'"));
    assert!(!edited.nullable);
    for (kind, name) in created {
        let spec = ObjectSpec::created(&catalog, kind, owner, &name)
            .unwrap_or_else(|| panic!("{kind} {name}"));
        live.inspect(&spec);
        if kind == "TABLE" {
            let diagram = live.exec(&crate::diagram::query_for(&spec));
            let set = if spec.oracle_legacy() {
                &crate::diagram::legacy_rows(&diagram.sets[0], &catalog, spec.diagram.unwrap())
            } else {
                &diagram.sets[0]
            };
            assert!(
                set.rows
                    .iter()
                    .any(|row| row[9] == Some(format!("{prefix}_FK"))),
                "{diagram:?}"
            );
            for (page, child) in [
                ("Colunas", "ID".into()),
                ("Restrições", format!("{prefix}_CK")),
                ("Chaves estrangeiras", format!("{prefix}_FK")),
            ] {
                live.inspect(&spec.selected_item(&catalog, page, &child).unwrap());
            }
            let mut edit = spec.edit_column(&catalog, Some("ID")).unwrap();
            edit.column.as_mut().unwrap().details.comment = "stale".into();
            let stale = Designer::new_for(edit, egui::Id::unique("stale"), Engine::Oracle);
            assert!(stale.sql(&catalog).is_err());
        } else if kind == "PACKAGE" {
            live.inspect(
                &spec
                    .selected_item(&catalog, "Procedimentos", "EXECUTAR")
                    .unwrap(),
            );
        }
    }
}

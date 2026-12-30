use super::*;

#[derive(Default)]
struct Source {
    schema: String,
    table: String,
}

impl PartialEq for Source {
    fn eq(&self, other: &Self) -> bool {
        // Drawing the picker prefills its browsing schema only.
        self.table == other.table && (self.table.is_empty() || self.schema == other.schema)
    }
}

impl Source {
    fn show<'a>(
        &mut self,
        ui: &mut Ui,
        catalog: &'a Catalog,
        schema: &str,
        table_only: bool,
    ) -> Option<&'a database::DbObject> {
        if self.schema.is_empty() {
            self.schema = if schema.is_empty() {
                schemas(catalog).next().unwrap_or_default()
            } else {
                schema
            }
            .to_owned();
        }
        let previous = self.schema.clone();
        picker(
            ui,
            "Esquema de origem",
            &mut self.schema,
            "Escolher esquema",
            schemas(catalog),
        );
        if self.schema != previous {
            self.table.clear();
        }
        let objects = &catalog
            .schemas
            .iter()
            .find(|s| s.name == self.schema)?
            .objects;
        let allowed = |o: &&database::DbObject| {
            o.kind == ObjectKind::Table
                || (!table_only
                    && matches!(
                        o.kind,
                        ObjectKind::View | ObjectKind::MaterializedView | ObjectKind::ForeignTable
                    ))
        };
        let label = if table_only {
            "Tabela"
        } else {
            "Tabela ou view"
        };
        picker(
            ui,
            label,
            &mut self.table,
            "Escolher origem",
            objects.iter().filter(allowed).map(|o| o.name.as_str()),
        );
        let selected = objects
            .iter()
            .filter(allowed)
            .find(|o| o.name == self.table);
        if selected.is_none() {
            self.table.clear();
        }
        selected
    }
    fn sql(&self) -> Sql {
        if self.table.is_empty() {
            return Err("Escolha uma tabela de origem.".into());
        }
        qualified(&self.schema, &self.table)
    }
}

#[derive(Default, PartialEq)]
pub(super) struct View {
    source: Source,
    selected: Vec<String>,
    custom: bool,
    query: String,
    no_data: bool,
}

impl View {
    pub(super) fn show(&mut self, ui: &mut Ui, kind: &str, catalog: &Catalog, schema: &str) {
        form_section(ui, "Definição da consulta");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.custom, false, "Escolher colunas");
            ui.selectable_value(&mut self.custom, true, "Consulta personalizada");
        });
        if self.custom {
            ui.add(
                TextEdit::multiline(&mut self.query)
                    .font(theme::script_text_font(ui))
                    .desired_rows(6)
                    .desired_width(f32::INFINITY)
                    .hint_text("SELECT …"),
            );
        } else {
            let previous = (self.source.schema.clone(), self.source.table.clone());
            let object = self.source.show(ui, catalog, schema, false);
            if previous.0 != self.source.schema || previous.1 != self.source.table {
                self.selected.clear();
                if let Some(obj) = object {
                    self.selected
                        .extend(obj.columns.iter().map(|c| c.name.clone()));
                }
            }
            if let Some(obj) = object {
                ui.horizontal_wrapped(|ui| {
                    ui.strong(format!(
                        "Colunas ({}/{})",
                        self.selected.len(),
                        obj.columns.len()
                    ));
                    if ui.small_button("Todas").clicked() {
                        self.selected = obj.columns.iter().map(|c| c.name.clone()).collect();
                    }
                    if ui.small_button("Limpar").clicked() {
                        self.selected.clear();
                    }
                });
                egui::ScrollArea::vertical()
                    .id_salt("view-columns")
                    .max_height(180.)
                    .show(ui, |ui| {
                        for col in &obj.columns {
                            let mut selected = self.selected.contains(&col.name);
                            ui.horizontal_wrapped(|ui| {
                                if ui.checkbox(&mut selected, &col.name).changed() {
                                    if selected {
                                        self.selected.push(col.name.clone());
                                    } else {
                                        self.selected.retain(|name| name != &col.name);
                                    }
                                }
                                hint(ui, &col.data_type);
                            });
                        }
                    });
            }
        }
        if kind == "MATERIALIZED VIEW" {
            form_section(ui, "Carga inicial");
            ui.checkbox(&mut self.no_data, "Criar sem carregar os dados");
        }
    }
    pub(super) fn sql(&self, kind: &str, name: &str) -> Sql {
        let query = if self.custom {
            view_query(&self.query)?
        } else {
            let table = self.source.sql()?;
            if self.selected.is_empty() {
                return Err("Selecione ao menos uma coluna.".into());
            }
            let selected = self
                .selected
                .iter()
                .map(|c| ident(c))
                .collect::<Result<Vec<_>, _>>()?;
            format!("SELECT {}\nFROM {table}", selected.join(", "))
        };
        let (object, load) = if kind == "MATERIALIZED VIEW" {
            (
                "MATERIALIZED VIEW",
                if self.no_data {
                    "\nWITH NO DATA"
                } else {
                    "\nWITH DATA"
                },
            )
        } else {
            ("VIEW", "")
        };
        Ok(format!("CREATE {object} {name} AS\n{query}{load};"))
    }
}

#[derive(Default, PartialEq)]
pub(super) struct ForeignTable {
    server: String,
    remote_schema: String,
    remote_table: String,
    fields: Fields,
}

impl ForeignTable {
    pub(super) fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        form_section(ui, "Origem dos dados");
        picker(
            ui,
            "Servidor estrangeiro",
            &mut self.server,
            "Selecionar servidor",
            section(catalog, "Servidores estrangeiros"),
        );
        if section(catalog, "Servidores estrangeiros").next().is_none() {
            hint(
                ui,
                "Cadastre um servidor estrangeiro e atualize o catálogo para continuar.",
            );
        }
        ui.collapsing("Origem remota · postgres_fdw", |ui| {
            input(
                ui,
                "Esquema remoto",
                &mut self.remote_schema,
                "Mesmo esquema",
            );
            input(ui, "Tabela remota", &mut self.remote_table, "Mesmo nome");
        });
        form_section(ui, "Colunas locais");
        self.fields.show(ui, catalog, "Coluna", "Adicionar coluna");
    }
    pub(super) fn sql(&self, name: &str) -> Sql {
        if self.server.is_empty() {
            return Err("Escolha o servidor estrangeiro.".into());
        }
        if self.fields.0.is_empty() {
            return Err("Adicione as colunas da tabela estrangeira.".into());
        }
        let mut sql = format!(
            "CREATE FOREIGN TABLE {name} ({})\nSERVER {}",
            self.fields.sql()?,
            ident(&self.server)?
        );
        let mut options = Vec::new();
        for (key, value) in [
            ("schema_name", &self.remote_schema),
            ("table_name", &self.remote_table),
        ] {
            if !value.is_empty() {
                ident(value)?;
                options.push(format!("{key} {}", literal(value)));
            }
        }
        if !options.is_empty() {
            sql.push_str(&format!(" OPTIONS ({})", options.join(", ")));
        }
        Ok(format!("{sql};"))
    }
}

const OPERATIONS: [&str; 4] = ["INSERT", "UPDATE", "DELETE", "TRUNCATE"];

#[derive(PartialEq)]
pub(super) struct Publication {
    source: Source,
    scope: &'static str,
    events: [bool; 4],
}

impl Default for Publication {
    fn default() -> Self {
        Self {
            source: Source::default(),
            scope: "Uma tabela",
            events: [true; 4],
        }
    }
}
impl Publication {
    pub(super) fn show(&mut self, ui: &mut Ui, catalog: &Catalog, schema: &str, relation: &str) {
        if relation.is_empty() {
            form_section(ui, "Escopo da publicação");
            choice(
                ui,
                "Tabelas incluídas",
                &mut self.scope,
                &["Uma tabela", "Todas as tabelas", "Sem tabelas"],
            );
            if self.scope == "Uma tabela" {
                self.source.show(ui, catalog, schema, true);
            }
        }
        form_section(ui, "Operações publicadas");
        ui.horizontal_wrapped(|ui| {
            for (checked, op) in self.events.iter_mut().zip(OPERATIONS) {
                ui.checkbox(checked, op);
            }
        });
    }
    pub(super) fn sql(&self, name: &str, schema: &str, relation: &str) -> Sql {
        let scope = if !relation.is_empty() {
            format!(" FOR TABLE {}", qualified(schema, relation)?)
        } else {
            match self.scope {
                "Uma tabela" => format!(" FOR TABLE {}", self.source.sql()?),
                "Todas as tabelas" => " FOR ALL TABLES".into(),
                _ => String::new(),
            }
        };
        let ops: Vec<_> = OPERATIONS
            .iter()
            .zip(self.events)
            .filter_map(|(&op, on)| on.then_some(op))
            .collect();
        if ops.is_empty() {
            return Err("Escolha as operações a publicar.".into());
        }
        let options = if ops.len() == 4 {
            String::new()
        } else {
            format!(
                " WITH (publish = {})",
                literal(&ops.join(", ").to_lowercase())
            )
        };
        Ok(format!("CREATE PUBLICATION {name}{scope}{options};"))
    }
}

#[cfg(test)]
pub(super) fn verify_on_postgres(run: &dyn Fn(&str) -> database::QueryResult) {
    let schema = "designer_general";
    let view = View {
        source: Source {
            schema: schema.into(),
            table: "itens".into(),
        },
        selected: vec!["estado".into(), "id".into()],
        ..Default::default()
    };
    let form = GeneralForm(Object::View(view));
    run(&form.sql("VIEW", schema, "", "v_itens").unwrap());
    run(&form
        .sql("MATERIALIZED VIEW", schema, "", "mv_itens")
        .unwrap());
    for name in ["v_itens", "mv_itens"] {
        let result = run(&format!(
            "SELECT * FROM designer_general.{name} ORDER BY id"
        ));
        assert_eq!(result.sets[0].columns, ["estado", "id"]);
        assert_eq!(
            result.sets[0].rows[1],
            [Some("D'Água".into()), Some("6".into())]
        );
    }
    let publication = GeneralForm(Object::Publication(Publication {
        events: [true, false, true, false],
        ..Default::default()
    }));
    run(&publication
        .sql("PUBLICATION", schema, "itens", "designer_general_pub")
        .unwrap());
    let ops = run("SELECT pubinsert, pubupdate, pubdelete, pubtruncate
                   FROM pg_publication WHERE pubname = 'designer_general_pub'");
    assert_eq!(
        ops.sets[0].rows[0],
        ["t", "f", "t", "f"].map(|v| Some(v.into()))
    );

    // Local DDL only. Never query the foreign table or configure a remote host.
    let installed = run("SELECT 1 FROM pg_extension WHERE extname = 'postgres_fdw'");
    if installed.sets[0].rows.is_empty() {
        let extension = GeneralForm(Object::Extension(schema.into()));
        run(&extension
            .sql("EXTENSION", schema, "", "postgres_fdw")
            .unwrap());
    }
    run("CREATE SERVER designer_general_srv FOREIGN DATA WRAPPER postgres_fdw");
    let foreign = GeneralForm(Object::ForeignTable(ForeignTable {
        server: "designer_general_srv".into(),
        remote_schema: schema.into(),
        remote_table: "itens".into(),
        fields: Fields(vec![
            ("id".into(), TypeRef::plain("bigint")),
            (
                "estados".into(),
                TypeRef {
                    ty: DataType::Custom(schema.into(), "status".into()),
                    array: true,
                },
            ),
        ]),
    }));
    run(&foreign
        .sql("FOREIGN TABLE", schema, "", "externos")
        .unwrap());
    let result = run(
        "SELECT srvname FROM pg_foreign_table JOIN pg_foreign_server ON oid = ftserver
                  WHERE ftrelid = 'designer_general.externos'::regclass",
    );
    assert_eq!(
        result.sets[0].rows[0][0].as_deref(),
        Some("designer_general_srv")
    );
    let column = run(
        "SELECT atttypid = 'designer_general.status[]'::regtype FROM pg_attribute
        WHERE attrelid='designer_general.externos'::regclass AND attname='estados'",
    );
    assert_eq!(column.sets[0].rows[0][0].as_deref(), Some("t"));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn materialization_uses_qualified_source_and_only_selected_columns() {
        let mut view = View {
            source: Source {
                schema: "Loja".into(),
                table: "Itens".into(),
            },
            no_data: true,
            ..Default::default()
        };
        assert!(view.sql("VIEW", "itens").is_err());
        view.selected = vec!["id".into(), "nome completo".into()];
        assert_eq!(
            view.sql("MATERIALIZED VIEW", "itens").unwrap(),
            "CREATE MATERIALIZED VIEW itens AS\nSELECT \"id\", \"nome completo\"\nFROM \"Loja\".\"Itens\"\nWITH NO DATA;"
        );
    }
    #[test]
    fn publication_respects_clicked_table() {
        let publication = Publication::default();
        assert_eq!(
            publication.sql("p", "Estoque", "t").unwrap(),
            "CREATE PUBLICATION p FOR TABLE \"Estoque\".\"t\";"
        );
    }
}

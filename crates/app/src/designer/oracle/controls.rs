use super::*;

pub(super) fn choice(ui: &mut Ui, id: &str, current: &mut &'static str, options: &[&'static str]) {
    let label = |value: &'static str| if value.is_empty() { "Nenhuma" } else { value };
    ComboBox::from_id_salt(id)
        .selected_text(label(current))
        .width(154.)
        .show_ui(ui, |ui| {
            for &v in options {
                ui.selectable_value(current, v, label(v));
            }
        });
}

pub(super) fn picker<'a>(
    ui: &mut Ui,
    id: &str,
    current: &mut String,
    options: impl Iterator<Item = &'a str>,
) {
    ComboBox::from_id_salt(id)
        .selected_text(if current.is_empty() {
            id
        } else {
            current.as_str()
        })
        .width(180.)
        .truncate()
        .show_ui(ui, |ui| {
            for v in options {
                if ui.selectable_label(v == current, v).clicked() {
                    *current = v.to_owned();
                }
            }
        });
}

fn column_list(ui: &mut Ui, object: Option<&DbObject>, selected: &mut Vec<String>) {
    let Some(obj) = object else {
        ui.label("Escolha a tabela para listar as colunas.");
        return;
    };
    ui.horizontal_wrapped(|ui| {
        for col in &obj.columns {
            let pos = selected.iter().position(|c| *c == col.name);
            let label =
                pos.map_or_else(|| col.name.clone(), |i| format!("{} · {}", i + 1, col.name));
            if ui
                .selectable_label(pos.is_some(), label)
                .on_hover_text(&col.data_type)
                .clicked()
            {
                if let Some(i) = pos {
                    selected.remove(i);
                } else {
                    selected.push(col.name.clone());
                }
            }
        }
    });
}

impl OracleForm {
    fn target(&mut self, ui: &mut Ui, catalog: &Catalog, synonym: bool) {
        let before = (self.other_schema.clone(), self.other_table.clone());
        ui.horizontal_wrapped(|ui| {
            ui.label("Destino");
            picker(
                ui,
                "Esquema",
                &mut self.other_schema,
                catalog.schemas.iter().map(|s| s.name.as_str()),
            );
            if before.0 != self.other_schema {
                self.other_table.clear();
            }
            picker(
                ui,
                "Objeto",
                &mut self.other_table,
                objects(catalog, &self.other_schema)
                    .iter()
                    .filter(|o| {
                        if synonym {
                            synonym_target(o)
                        } else {
                            o.kind == ObjectKind::Table
                        }
                    })
                    .map(|o| o.name.as_str()),
            );
        });
        if !synonym {
            if before.0 != self.other_schema || before.1 != self.other_table {
                self.other_columns.clear();
            }
            column_list(
                ui,
                table(catalog, &self.other_schema, &self.other_table, false),
                &mut self.other_columns,
            );
            ui.horizontal(|ui| {
                ui.label("Ao excluir");
                choice(
                    ui,
                    "delete",
                    &mut self.mode,
                    &["NO ACTION", "CASCADE", "SET NULL"],
                );
            });
        }
    }

    pub(in crate::designer) fn show(
        &mut self,
        ui: &mut Ui,
        spec: &Design,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
    ) {
        let kind = spec.kind;
        ui.weak(if catalog.oracle_legacy {
            "Use nomes de até 30 bytes. Para acessá-los sem aspas, escreva em maiúsculas."
        } else {
            "Os nomes preservam maiúsculas e minúsculas. Use maiúsculas para acessá-los sem aspas."
        });
        match kind {
            "TABLE" | "COLUMN" => self.field_controls(ui, catalog, kind),
            "EDIT TABLE" | "EDIT COLUMN" => self.edit_controls(ui, catalog, spec),
            "INDEX" | "CONSTRAINT" | "FOREIGN KEY" => {
                if kind == "INDEX" {
                    ui.checkbox(&mut self.unique, "Índice único");
                } else if kind == "CONSTRAINT" {
                    ui.horizontal(|ui| {
                        ui.label("Tipo");
                        choice(
                            ui,
                            "constraint",
                            &mut self.mode,
                            &["UNIQUE", "PRIMARY KEY", "CHECK"],
                        );
                    });
                }
                if self.mode == "CHECK" {
                    ui.label("Condição");
                    ui.add(
                        TextEdit::singleline(&mut self.source)
                            .desired_width(f32::INFINITY)
                            .hint_text("VALOR >= 0"),
                    );
                } else {
                    ui.label("Selecione as colunas na ordem desejada");
                    column_list(
                        ui,
                        table(catalog, schema, relation, kind == "INDEX"),
                        &mut self.selected,
                    );
                }
                if kind == "FOREIGN KEY" {
                    ui.separator();
                    self.target(ui, catalog, false);
                }
            }
            "SEQUENCE" => {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Início");
                    ui.add(egui::DragValue::new(&mut self.start));
                    ui.label("Incremento");
                    ui.add(egui::DragValue::new(&mut self.increment));
                    ui.label("Cache");
                    ui.add(egui::DragValue::new(&mut self.cache))
                        .on_hover_text("Zero desativa o cache.");
                    ui.checkbox(&mut self.cycle, "Cíclica");
                });
            }
            "SYNONYM" => self.target(ui, catalog, true),
            "FUNCTION" | "PROCEDURE" | "PACKAGE" | "PACKAGE BODY" | "TYPE" | "VIEW"
            | "MATERIALIZED VIEW" | "TRIGGER" => {
                if kind == "TRIGGER" {
                    ui.horizontal_wrapped(|ui| {
                        choice(ui, "time", &mut self.trigger_time, &["BEFORE", "AFTER"]);
                        for (event, on) in ["INSERT", "UPDATE", "DELETE"]
                            .into_iter()
                            .zip(&mut self.trigger_events)
                        {
                            ui.checkbox(on, event);
                        }
                        ui.checkbox(&mut self.each_row, "Por linha");
                    });
                }
                ui.label(match kind {
                    "VIEW" | "MATERIALIZED VIEW" => "Consulta SELECT",
                    "TRIGGER" => "Bloco PL/SQL",
                    _ => "Definição após o nome do objeto, sem a barra de execução",
                });
                ui.add(
                    TextEdit::multiline(&mut self.source)
                        .code_editor()
                        .desired_rows(10)
                        .desired_width(f32::INFINITY)
                        .hint_text("SELECT * FROM MINHA_TABELA"),
                );
            }
            _ => {
                ui.label("Operação indisponível.");
            }
        }
        if matches!(
            kind,
            "VIEW"
                | "FUNCTION"
                | "PROCEDURE"
                | "PACKAGE"
                | "PACKAGE BODY"
                | "TYPE"
                | "TRIGGER"
                | "SYNONYM"
        ) {
            ui.checkbox(
                &mut self.replace,
                "Substituir definição existente (OR REPLACE)",
            );
            if self.replace {
                ui.colored_label(
                    ui::palette(ui).warning,
                    "Salvar substituirá a definição atual se este objeto já existir.",
                );
            }
        }
    }
}

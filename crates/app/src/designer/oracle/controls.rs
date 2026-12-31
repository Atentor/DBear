use super::*;
use crate::designer::window::{field, section};

pub(super) fn choice(ui: &mut Ui, id: &str, current: &mut &'static str, options: &[&'static str]) {
    let label = |value: &'static str| if value.is_empty() { "Nenhuma" } else { value };
    ComboBox::from_id_salt(id)
        .selected_text(label(current))
        .width(ui.available_width().min(154.))
        .truncate()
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
        .width(ui.available_width())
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
                .add(egui::Button::selectable(pos.is_some(), label).truncate())
                .on_hover_text(format!("{} · {}", col.name, col.data_type))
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
        section(
            ui,
            if synonym {
                "Objeto de destino"
            } else {
                "Tabela referenciada"
            },
        );
        ui.columns(2, |cols| {
            field(&mut cols[0], "Esquema", |ui| {
                picker(
                    ui,
                    "Selecionar esquema",
                    &mut self.other_schema,
                    catalog.schemas.iter().map(|s| s.name.as_str()),
                );
            });
            if before.0 != self.other_schema {
                self.other_table.clear();
            }
            field(
                &mut cols[1],
                if synonym { "Objeto" } else { "Tabela" },
                |ui| {
                    picker(
                        ui,
                        if synonym {
                            "Selecionar objeto"
                        } else {
                            "Selecionar tabela"
                        },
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
                },
            );
        });
        if !synonym {
            if before.0 != self.other_schema || before.1 != self.other_table {
                self.other_columns.clear();
            }
            ui.label("Colunas referenciadas, na ordem das colunas locais");
            column_list(
                ui,
                table(catalog, &self.other_schema, &self.other_table, false),
                &mut self.other_columns,
            );
            section(ui, "Ao excluir na tabela referenciada");
            choice(
                ui,
                "delete",
                &mut self.mode,
                &["NO ACTION", "CASCADE", "SET NULL"],
            );
            if self.mode == "CASCADE" {
                ui.colored_label(
                    ui::palette(ui).warning,
                    "Excluir um registro de destino também excluirá as linhas locais associadas.",
                );
            }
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
        ui.weak(if super::short_identifiers(catalog) {
            "Use nomes de até 30 bytes. Para acessá-los sem aspas, escreva em maiúsculas."
        } else if catalog.oracle_compatible.is_none() {
            "COMPATIBLE desconhecido. Para nomes acima de 30 bytes, confira COMPATIBLE ≥ 12.2 em V$PARAMETER."
        } else {
            "Os nomes preservam maiúsculas e minúsculas. Use maiúsculas para acessá-los sem aspas."
        });
        match kind {
            "TABLE" | "COLUMN" => self.field_controls(ui, catalog, kind),
            "EDIT TABLE" | "EDIT COLUMN" => self.edit_controls(ui, catalog, spec),
            "INDEX" | "CONSTRAINT" | "FOREIGN KEY" => {
                if kind == "INDEX" {
                    section(ui, "Tipo de índice");
                    ui.checkbox(&mut self.unique, "Índice único");
                } else if kind == "CONSTRAINT" {
                    section(ui, "Tipo de constraint");
                    choice(
                        ui,
                        "constraint",
                        &mut self.mode,
                        &["UNIQUE", "PRIMARY KEY", "CHECK"],
                    );
                }
                if self.mode == "CHECK" {
                    section(ui, "Condição de verificação");
                    ui.add(
                        TextEdit::singleline(&mut self.source)
                            .desired_width(f32::INFINITY)
                            .hint_text("VALOR >= 0"),
                    );
                } else {
                    section(
                        ui,
                        if kind == "FOREIGN KEY" {
                            "Colunas locais"
                        } else {
                            "Colunas"
                        },
                    );
                    ui.weak("Selecione as colunas na ordem desejada.");
                    column_list(
                        ui,
                        table(catalog, schema, relation, kind == "INDEX"),
                        &mut self.selected,
                    );
                }
                if kind == "FOREIGN KEY" {
                    self.target(ui, catalog, false);
                }
            }
            "SEQUENCE" => {
                section(ui, "Geração de valores");
                ui.columns(2, |cols| {
                    field(&mut cols[0], "Valor inicial", |ui| {
                        ui.add(egui::DragValue::new(&mut self.start));
                    });
                    field(&mut cols[1], "Incremento", |ui| {
                        ui.add(egui::DragValue::new(&mut self.increment));
                    });
                });
                field(ui, "Cache", |ui| {
                    ui.add(egui::DragValue::new(&mut self.cache))
                        .on_hover_text("Zero desativa o cache.");
                });
                ui.checkbox(
                    &mut self.cycle,
                    "Reiniciar a sequência ao atingir o limite (CYCLE)",
                );
            }
            "SYNONYM" => self.target(ui, catalog, true),
            "FUNCTION" | "PROCEDURE" | "PACKAGE" | "PACKAGE BODY" | "TYPE" | "VIEW"
            | "MATERIALIZED VIEW" | "TRIGGER" => {
                if kind == "TRIGGER" {
                    section(ui, "Disparo");
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Momento");
                        choice(ui, "time", &mut self.trigger_time, &["BEFORE", "AFTER"]);
                        ui.checkbox(&mut self.each_row, "Por linha");
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Eventos");
                        for (event, on) in ["INSERT", "UPDATE", "DELETE"]
                            .into_iter()
                            .zip(&mut self.trigger_events)
                        {
                            ui.checkbox(on, event);
                        }
                    });
                }
                section(
                    ui,
                    match kind {
                        "VIEW" | "MATERIALIZED VIEW" => "Consulta SELECT",
                        "TRIGGER" => "Bloco PL/SQL",
                        _ => "Definição PL/SQL",
                    },
                );
                let hint = match kind {
                    "VIEW" | "MATERIALIZED VIEW" => "SELECT * FROM MINHA_TABELA",
                    "TRIGGER" => "BEGIN\n  NULL;\nEND;",
                    _ => "Definição após o nome do objeto",
                };
                if !matches!(kind, "VIEW" | "MATERIALIZED VIEW" | "TRIGGER") {
                    ui.weak(
                        "Inclua o trecho após o nome do objeto e omita a barra de execução (/).",
                    );
                }
                let font =
                    theme::script_font_for(ui, egui::TextStyle::Monospace.resolve(ui.style()));
                ui.add(
                    TextEdit::multiline(&mut self.source)
                        .code_editor()
                        .font(font)
                        .desired_rows(10)
                        .desired_width(f32::INFINITY)
                        .hint_text(hint),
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
            section(ui, "Substituição");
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

use super::window::{field, section};
use super::{ident, literal, qualified};
use database::{Catalog, TableOptions};
use egui::{ComboBox, TextEdit, Ui};

pub(super) struct Properties {
    initial: TableOptions,
    draft: TableOptions,
}

impl Properties {
    pub fn new(options: &TableOptions) -> Self {
        Self {
            initial: options.clone(),
            draft: options.clone(),
        }
    }

    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.draft != self.initial
    }

    pub fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let d = &mut self.draft;
        let p = ui::palette(ui);
        section(ui, "Propriedade e armazenamento");
        for (label, catalog_section, empty, value, initial, warning) in [
            (
                "Proprietário",
                "Papéis",
                "Selecionar papel",
                &mut d.owner,
                &self.initial.owner,
                "Ao transferir a propriedade você pode perder privilégios sobre esta tabela.",
            ),
            (
                "Tablespace",
                "Espaços de tabelas",
                "Padrão do banco",
                &mut d.tablespace,
                &self.initial.tablespace,
                "Mover a tabela pode bloquear o acesso até concluir a cópia.",
            ),
        ] {
            field(ui, label, |ui| {
                ComboBox::from_id_salt(label)
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(if value.is_empty() {
                        empty
                    } else {
                        value.as_str()
                    })
                    .show_ui(ui, |ui| {
                        for item in catalog.sections.get(catalog_section).into_iter().flatten() {
                            if catalog_section == "Espaços de tabelas" && item == "pg_global" {
                                continue;
                            }
                            ui.selectable_value(value, item.clone(), item);
                        }
                    });
            });
            if *value != *initial {
                ui.colored_label(p.warning, warning);
            }
        }
        section(ui, "Segurança em nível de linha (RLS)");
        ui.checkbox(&mut d.row_security, "Ativar políticas de acesso");
        ui.add_enabled_ui(d.row_security, |ui| {
            ui.checkbox(&mut d.force_security, "Aplicar também ao proprietário")
        });
        if d.row_security != self.initial.row_security
            || d.force_security != self.initial.force_security
        {
            ui.colored_label(
                p.warning,
                if d.row_security {
                    "Confira as políticas de acesso antes de aplicar a segurança por linha."
                } else {
                    "Desativar RLS remove os filtros das políticas de acesso."
                },
            );
        }
        section(ui, "Comentário");
        ui.add(
            TextEdit::multiline(&mut d.comment)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text("Sem comentário"),
        );
    }
    pub fn sql(&self, schema: &str, name: &str, new_name: &str) -> Result<String, String> {
        let table = qualified(schema, name)?;
        let a = &self.initial;
        let b = &self.draft;
        let mut actions = Vec::new();
        if a.comment != b.comment {
            let value = if b.comment.is_empty() {
                "NULL".into()
            } else {
                literal(&b.comment)
            };
            actions.push(format!("COMMENT ON TABLE {table} IS {value};"));
        }
        if a.tablespace != b.tablespace {
            actions.push(format!(
                "ALTER TABLE {table} SET TABLESPACE {};",
                ident(&b.tablespace)?
            ));
        }
        for (old, new, on, off) in [
            (a.row_security, b.row_security, "ENABLE", "DISABLE"),
            (a.force_security, b.force_security, "FORCE", "NO FORCE"),
        ] {
            if old != new {
                let mode = if new { on } else { off };
                actions.push(format!("ALTER TABLE {table} {mode} ROW LEVEL SECURITY;"));
            }
        }
        if name != new_name {
            actions.push(format!(
                "ALTER TABLE {table} RENAME TO {};",
                ident(new_name)?
            ));
        }
        if a.owner != b.owner {
            let table = qualified(schema, new_name)?;
            actions.push(format!(
                "ALTER TABLE {table} OWNER TO {};",
                ident(&b.owner)?
            ));
        }
        if actions.is_empty() {
            return Err("Altere uma propriedade da tabela.".into());
        }
        Ok(actions.join("\n"))
    }
}

#[test]
#[ignore = "Requires a disposable loopback PostgreSQL instance"]
fn apply_table_properties_on_postgres() {
    crate::designer::test_db::run(|run| {
        run("CREATE SCHEMA designer_props; CREATE TABLE designer_props.items(id int)");
        let mut form = Properties::new(&TableOptions {
            owner: "dono".into(),
            comment: String::new(),
            tablespace: String::new(),
            row_security: false,
            force_security: false,
        });
        form.draft.comment = "Itens".into();
        form.draft.row_security = true;
        form.draft.force_security = true;
        run(&form.sql("designer_props", "items", "saved").unwrap());
        let q = run(
            "SELECT relrowsecurity AND relforcerowsecurity, obj_description(oid,'pg_class') FROM pg_class WHERE oid='designer_props.saved'::regclass",
        );
        assert_eq!(q.sets[0].rows[0], [Some("t".into()), Some("Itens".into())]);
    });
}

#[test]
fn changes_only_selected_properties() {
    let mut form = Properties::new(&TableOptions {
        owner: "dono".into(),
        comment: String::new(),
        tablespace: String::new(),
        row_security: false,
        force_security: false,
    });
    assert!(form.sql("public", "produto", "produto").is_err());
    form.draft.comment = "Caixa d'água".into();
    assert_eq!(
        form.sql("public", "produto", "produto").unwrap(),
        r#"COMMENT ON TABLE "public"."produto" IS E'Caixa d''água';"#
    );
}

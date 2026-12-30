//! Edits that PostgreSQL can apply to a table component without replacing it.
use super::window::{field, section};
use super::{expression, ident, literal, qualified};
use database::{Catalog, ObjectKind, ResultSet};
use egui::{ComboBox, TextEdit, Ui};
use explorer::{ObjectSpec, Target};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Component {
    Constraint,
    ForeignKey,
    Index,
    Trigger,
    Rule,
    Policy,
}

const EXECUTION: &[(&str, &str)] = &[
    ("Manter atual", ""),
    ("Origem", "ENABLE"),
    ("Desativado", "DISABLE"),
    ("Sempre", "ENABLE ALWAYS"),
    ("Réplica", "ENABLE REPLICA"),
];

const TIMING: &[(&str, &str)] = &[
    ("Manter atual", ""),
    (
        "Imediata, sem adiamento",
        "NOT DEFERRABLE INITIALLY IMMEDIATE",
    ),
    (
        "Adiável, inicialmente imediata",
        "DEFERRABLE INITIALLY IMMEDIATE",
    ),
    (
        "Adiável, inicialmente adiada",
        "DEFERRABLE INITIALLY DEFERRED",
    ),
];

#[derive(Default, Clone, PartialEq)]
struct Values {
    comment: String,
    execution: usize,
    predicates: [String; 2],
}

pub(crate) struct ComponentForm {
    kind: Component,
    schema: String,
    table: String,
    on_view: bool,
    original: String,
    name: String,
    initial: Values,
    draft: Values,
    comment_known: bool,
    remove_comment: bool,
    validate: bool,
    can_validate: bool,
    timing: usize,
    tablespace: String,
    command: String,
    roles: Vec<String>,
    definition: String,
}

impl ComponentForm {
    pub(super) fn has_unsaved_changes(&self) -> bool {
        self.name != self.original
            || self.draft != self.initial
            || self.remove_comment
            || self.validate
            || self.timing != 0
            || !self.tablespace.is_empty()
            || !self.roles.is_empty()
    }

    pub(crate) fn new(object: &ObjectSpec, catalog: &Catalog) -> Option<Self> {
        let form = match object.target(catalog)? {
            Target::Object(schema, obj) if obj.kind == ObjectKind::Index => {
                Self::build(Component::Index, schema, "", &obj.name, false)
            }
            Target::Item(group, name) => {
                let kind = match group.label {
                    "Restrições" => Component::Constraint,
                    "Chaves estrangeiras" => Component::ForeignKey,
                    "Índices" => Component::Index,
                    "Triggers" => Component::Trigger,
                    "Regras" => Component::Rule,
                    "Políticas" => Component::Policy,
                    _ => return None,
                };
                let parent = group.parent?;
                Self::build(
                    kind,
                    group.schema?,
                    &parent.name,
                    name,
                    parent.kind == ObjectKind::View,
                )
            }
            _ => return None,
        };
        Some(form)
    }

    fn build(kind: Component, schema: &str, table: &str, name: &str, on_view: bool) -> Self {
        Self {
            kind,
            schema: schema.into(),
            table: table.into(),
            on_view,
            original: name.into(),
            name: name.into(),
            initial: Values::default(),
            draft: Values::default(),
            comment_known: false,
            remove_comment: false,
            validate: false,
            can_validate: true,
            timing: 0,
            tablespace: String::new(),
            command: String::new(),
            roles: Vec::new(),
            definition: String::new(),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    // A row from the table's Properties grid carries more detail than the tree.
    // Never apply an unrelated row or infer identifiers from display paths.
    pub(crate) fn prefill(&mut self, set: &ResultSet, row: usize) {
        let field = |label: &str| {
            let i = set.columns.iter().position(|c| c == label)?;
            Some(set.rows.get(row)?.get(i)?.as_deref().unwrap_or_default())
        };
        if field("Nome") != Some(self.original.as_str()) {
            return;
        }
        if let Some(comment) = field("Comentário") {
            self.initial.comment = comment.into();
            self.comment_known = true;
        }
        self.initial.execution = EXECUTION
            .iter()
            .position(|(label, _)| Some(*label) == field("Execução"))
            .unwrap_or(0);
        self.can_validate = field("Validada") != Some("Sim")
            && (self.kind == Component::ForeignKey || field("Tipo").is_none_or(|ty| ty == "CHECK"));
        self.command = field("Comando").unwrap_or_default().into();
        self.initial.predicates =
            ["USING", "WITH CHECK"].map(|label| field(label).unwrap_or_default().into());
        self.draft = self.initial.clone();
        self.definition = field("Definição").unwrap_or_default().into();
    }

    pub(super) fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        field(ui, "Nome", |ui| {
            ui.add(
                TextEdit::singleline(&mut self.name)
                    .min_size(egui::vec2(0., ui.spacing().interact_size.y))
                    .desired_width(f32::INFINITY),
            );
        });
        if !self.definition.is_empty() {
            ui.collapsing("Definição atual", |ui| {
                ui.label(egui::RichText::new(&self.definition).font(theme::script_font()));
            });
        }
        let warning = ui::palette(ui).warning;
        match self.kind {
            Component::Constraint | Component::ForeignKey => {
                if self.kind == Component::ForeignKey || self.can_validate {
                    section(ui, "Validação da restrição");
                }
                if self.kind == Component::ForeignKey {
                    select(ui, "Verificação", &mut self.timing, TIMING, 0);
                    ui.weak("Para mudar as colunas ou as ações de atualização e exclusão é preciso recriar a chave.");
                }
                if self.can_validate {
                    ui.checkbox(&mut self.validate, "Validar registros existentes");
                }
            }
            Component::Trigger | Component::Rule if self.on_view => {}
            Component::Trigger | Component::Rule => {
                section(ui, "Comportamento");
                select(
                    ui,
                    "Execução",
                    &mut self.draft.execution,
                    EXECUTION,
                    usize::from(self.initial.execution != 0),
                );
                if self.draft.execution != self.initial.execution
                    && matches!(self.draft.execution, 2 | 4)
                {
                    ui.colored_label(
                        warning,
                        "Esta ação interrompe a execução em operações normais.",
                    );
                }
            }
            Component::Index => {
                section(ui, "Armazenamento");
                field(ui, "Tablespace", |ui| {
                    ComboBox::from_id_salt("tablespace")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(if self.tablespace.is_empty() {
                            "Manter atual"
                        } else {
                            &self.tablespace
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.tablespace,
                                String::new(),
                                "Manter atual",
                            );
                            for item in catalog
                                .sections
                                .get("Espaços de tabelas")
                                .into_iter()
                                .flatten()
                            {
                                if item != "pg_global" {
                                    ui.selectable_value(&mut self.tablespace, item.clone(), item);
                                }
                            }
                        });
                });
                if !self.tablespace.is_empty() {
                    ui.colored_label(
                        warning,
                        "Mover o índice pode bloquear gravações durante a cópia.",
                    );
                }
            }
            Component::Policy => self.policy_ui(ui, catalog),
        }
        section(ui, "Comentário");
        ui.add_enabled(
            !self.remove_comment,
            TextEdit::multiline(&mut self.draft.comment)
                .hint_text(if self.comment_known {
                    "Comentário opcional"
                } else {
                    "Em branco mantém o comentário atual"
                })
                .desired_width(f32::INFINITY)
                .desired_rows(3),
        );
        if !self.comment_known {
            ui.checkbox(&mut self.remove_comment, "Remover comentário atual");
        }
    }

    fn policy_ui(&mut self, ui: &mut Ui, catalog: &Catalog) {
        section(ui, "Controle de acesso");
        field(ui, "Papéis", |ui| {
            let text = if self.roles.is_empty() {
                "Manter atuais".into()
            } else {
                self.roles.join(", ")
            };
            ComboBox::from_id_salt("policy-roles")
                .width(ui.available_width())
                .truncate()
                .selected_text(text)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(self.roles.is_empty(), "Manter atuais")
                        .clicked()
                    {
                        self.roles.clear();
                    }
                    for role in catalog.sections.get("Papéis").into_iter().flatten() {
                        let mut checked = self.roles.contains(role);
                        if ui.checkbox(&mut checked, role).changed() {
                            if checked {
                                self.roles.push(role.clone());
                            } else {
                                self.roles.retain(|r| r != role);
                            }
                        }
                    }
                });
        });
        if !self.roles.is_empty() {
            ui.colored_label(
                ui::palette(ui).warning,
                "Os papéis selecionados substituirão a lista atual da política.",
            );
        }
        for (i, label) in ["USING", "WITH CHECK"].iter().enumerate() {
            if (i == 0 && self.command == "INSERT")
                || (i == 1 && matches!(self.command.as_str(), "SELECT" | "DELETE"))
            {
                continue;
            }
            field(ui, label, |ui| {
                ui.add(
                    TextEdit::singleline(&mut self.draft.predicates[i])
                        .font(theme::script_text_font(ui))
                        .min_size(egui::vec2(0., ui.spacing().interact_size.y))
                        .desired_width(f32::INFINITY)
                        .hint_text("Manter expressão atual"),
                );
            });
        }
    }

    pub(super) fn sql(&self) -> Result<String, String> {
        let old = ident(&self.original)?;
        let new = ident(&self.name)?;
        let mut steps = Vec::new();
        let (target, rename) = if self.kind == Component::Index {
            let idx = qualified(&self.schema, &self.original)?;
            if !self.tablespace.is_empty() {
                steps.push(format!(
                    "ALTER INDEX {idx} SET TABLESPACE {};",
                    ident(&self.tablespace)?
                ));
            }
            (
                format!("INDEX {idx}"),
                format!("ALTER INDEX {idx} RENAME TO {new};"),
            )
        } else {
            let table = qualified(&self.schema, &self.table)?;
            // PostgreSQL also requires ALTER TABLE to rename a foreign table's constraint.
            let alter = format!("ALTER TABLE {table}");
            match self.kind {
                Component::Constraint | Component::ForeignKey => {
                    if self.kind == Component::ForeignKey && self.timing != 0 {
                        steps.push(format!(
                            "{alter} ALTER CONSTRAINT {old} {};",
                            TIMING[self.timing].1
                        ));
                    }
                    if self.can_validate && self.validate {
                        steps.push(format!("{alter} VALIDATE CONSTRAINT {old};"));
                    }
                    (
                        format!("CONSTRAINT {old} ON {table}"),
                        format!("{alter} RENAME CONSTRAINT {old} TO {new};"),
                    )
                }
                Component::Rule | Component::Trigger => {
                    let kind = if self.kind == Component::Rule {
                        "RULE"
                    } else {
                        "TRIGGER"
                    };
                    if !self.on_view && self.draft.execution != self.initial.execution {
                        let mode = EXECUTION[self.draft.execution].1;
                        steps.push(format!("{alter} {mode} {kind} {old};"));
                    }
                    let target = format!("{kind} {old} ON {table}");
                    let rename = format!("ALTER {target} RENAME TO {new};");
                    (target, rename)
                }
                Component::Policy => {
                    let target = format!("POLICY {old} ON {table}");
                    let mut changes = Vec::new();
                    if !self.roles.is_empty() {
                        let roles = self
                            .roles
                            .iter()
                            .map(|r| ident(r))
                            .collect::<Result<Vec<_>, _>>()?;
                        changes.push(format!("TO {}", roles.join(", ")));
                    }
                    for (i, clause) in ["USING", "WITH CHECK"].iter().enumerate() {
                        let value = &self.draft.predicates[i];
                        if value != &self.initial.predicates[i] {
                            changes.push(format!("{clause} ({})", expression(value)?));
                        }
                    }
                    if !changes.is_empty() {
                        steps.push(format!("ALTER {target} {};", changes.join(" ")));
                    }
                    let rename = format!("ALTER {target} RENAME TO {new};");
                    (target, rename)
                }
                Component::Index => unreachable!(),
            }
        };
        if self.remove_comment || self.draft.comment != self.initial.comment {
            let comment = if self.remove_comment || self.draft.comment.is_empty() {
                "NULL".into()
            } else if self.draft.comment.contains('\0') {
                return Err("Remova o caractere nulo do comentário.".into());
            } else {
                literal(&self.draft.comment)
            };
            steps.push(format!("COMMENT ON {target} IS {comment};"));
        }
        if self.name != self.original {
            steps.push(rename);
        }
        if steps.is_empty() {
            return Err("Altere uma propriedade do objeto.".into());
        }
        Ok(steps.join("\n"))
    }
}

fn select(ui: &mut Ui, label: &str, value: &mut usize, items: &[(&str, &str)], start: usize) {
    field(ui, label, |ui| {
        ComboBox::from_id_salt(label)
            .width(ui.available_width())
            .truncate()
            .selected_text(items[*value].0)
            .show_ui(ui, |ui| {
                for (i, (text, _)) in items.iter().enumerate().skip(start) {
                    ui.selectable_value(value, i, *text);
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_quotes_each_identifier_and_preserves_unknown_properties() {
        let mut form = ComponentForm::build(Component::ForeignKey, "a.b", "ad\"min", "fk", false);
        assert!(form.sql().is_err());
        form.name = "f\"k".into();
        assert_eq!(
            form.sql().unwrap(),
            r#"ALTER TABLE "a.b"."ad""min" RENAME CONSTRAINT "fk" TO "f""k";"#
        );
        form.name = "x".repeat(64);
        assert!(form.sql().is_err());
    }

    #[test]
    fn trigger_prefill_updates_only_changed_properties() {
        let mut form = ComponentForm::build(Component::Trigger, "s", "t", "atualiza", false);
        let set = ResultSet {
            columns: ["Nome", "Execução", "Comentário"]
                .map(String::from)
                .to_vec(),
            rows: vec![
                vec![Some("outro".into()), Some("Sempre".into()), None],
                vec![
                    Some("atualiza".into()),
                    Some("Origem".into()),
                    Some("Original".into()),
                ],
            ],
            ..Default::default()
        };
        form.prefill(&set, 0);
        assert!(!form.comment_known);
        form.prefill(&set, 1);
        assert_eq!(form.draft.comment, "Original");
        assert_eq!(form.draft.execution, 1);
        assert!(form.sql().is_err());
        form.draft.comment.clear();
        assert_eq!(
            form.sql().unwrap(),
            r#"COMMENT ON TRIGGER "atualiza" ON "s"."t" IS NULL;"#
        );
    }

    #[test]
    fn policy_expression_must_be_a_single_expression() {
        let mut form = ComponentForm::build(Component::Policy, "s", "t", "p", false);
        form.draft.predicates[0] = "true); DROP TABLE t; --".into();
        assert!(form.sql().is_err());
        form.draft.predicates[0] = "ativo".into();
        form.roles = vec!["web".into(), "a\"b".into()];
        assert_eq!(
            form.sql().unwrap(),
            r#"ALTER POLICY "p" ON "s"."t" TO "web", "a""b" USING (ativo);"#
        );
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL instance"]
    fn alter_components_without_replacing_them() {
        crate::designer::test_db::run(|run| {
            run(r#"CREATE SCHEMA designer_items;
                CREATE TABLE designer_items.parent(id int PRIMARY KEY);
                CREATE TABLE designer_items.t(id int);
                ALTER TABLE designer_items.t ADD CONSTRAINT ck CHECK(id > 0) NOT VALID;
                ALTER TABLE designer_items.t ADD CONSTRAINT fk FOREIGN KEY(id) REFERENCES designer_items.parent(id) NOT VALID;
                CREATE INDEX idx ON designer_items.t(id);
                CREATE FUNCTION designer_items.f() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END';
                CREATE TRIGGER tr BEFORE INSERT ON designer_items.t FOR EACH ROW EXECUTE FUNCTION designer_items.f();
                CREATE RULE rl AS ON DELETE TO designer_items.t DO INSTEAD NOTHING;
                CREATE POLICY pol ON designer_items.t USING (true);"#);
            for (kind, name) in [
                (Component::Trigger, "tr"),
                (Component::Rule, "rl"),
                (Component::Index, "idx"),
                (Component::Constraint, "ck"),
                (Component::ForeignKey, "fk"),
                (Component::Policy, "pol"),
            ] {
                let mut form = ComponentForm::build(kind, "designer_items", "t", name, false);
                form.name.push_str("_novo");
                form.draft.comment = "d'água".into();
                match kind {
                    Component::Trigger | Component::Rule => form.draft.execution = 2,
                    Component::Constraint => form.validate = true,
                    Component::ForeignKey => {
                        form.timing = 3;
                        form.validate = true;
                    }
                    Component::Index => form.tablespace = "pg_default".into(),
                    Component::Policy => {
                        form.draft.predicates = ["id > 0".into(), "id < 100".into()]
                    }
                }
                let sql = form.sql().unwrap();
                assert!(!sql.contains("DROP"));
                run(&sql);
            }
            let q = run(r#"SELECT
                (SELECT convalidated AND condeferrable AND condeferred FROM pg_constraint
                   WHERE conrelid = 'designer_items.t'::regclass AND conname = 'fk_novo'),
                (SELECT tgenabled FROM pg_trigger WHERE tgrelid = 'designer_items.t'::regclass AND tgname = 'tr_novo'),
                obj_description('designer_items.idx_novo'::regclass, 'pg_class'),
                (SELECT polwithcheck IS NOT NULL FROM pg_policy WHERE polrelid = 'designer_items.t'::regclass AND polname = 'pol_novo')"#);
            assert_eq!(
                q.sets[0].rows[0],
                ["t", "D", "d'água", "t"].map(|s| Some(s.to_string()))
            );
        });
    }
}

//! Table-scoped object editors. Column order is always the order shown in the form.
use super::{
    expression, ident, literal, qualified,
    window::{field, section},
};
use database::{Catalog, DbObject, ObjectKind};
use egui::{ComboBox, TextEdit, Ui};
use theme::Icon;
use ui::{Kind, action, tool};

const ACTIONS: &[&str] = &[
    "NO ACTION",
    "RESTRICT",
    "CASCADE",
    "SET NULL",
    "SET DEFAULT",
];
const EVENTS: [&str; 4] = ["INSERT", "UPDATE", "DELETE", "TRUNCATE"];

fn choice(ui: &mut Ui, id: &str, width: f32, value: &mut &'static str, items: &[&'static str]) {
    ComboBox::from_id_salt(id)
        .width(width)
        .truncate()
        .selected_text(*value)
        .show_ui(ui, |ui| {
            for &item in items {
                ui.selectable_value(value, item, item);
            }
        });
}

fn pick<'a>(
    ui: &mut Ui,
    id: &str,
    width: f32,
    value: &mut String,
    items: impl Iterator<Item = &'a str>,
) -> bool {
    let mut changed = false;
    let filter_id = ui.make_persistent_id(("field-search", id));
    ComboBox::from_id_salt(id)
        .width(width)
        .truncate()
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .selected_text(if value.is_empty() {
            id.to_owned()
        } else {
            value.clone()
        })
        .show_ui(ui, |ui| {
            let items: Vec<_> = items.collect();
            let mut filter = String::new();
            if items.len() > 12 {
                filter = ui
                    .data(|d| d.get_temp::<String>(filter_id))
                    .unwrap_or_default();
                if ui
                    .add(
                        TextEdit::singleline(&mut filter)
                            .desired_width(width.max(145.))
                            .hint_text("Buscar…"),
                    )
                    .changed()
                {
                    ui.data_mut(|d| d.insert_temp(filter_id, filter.clone()));
                }
            }
            let query = filter.to_lowercase();
            let mut any = false;
            for item in items {
                if !query.is_empty() && !item.to_lowercase().contains(&query) {
                    continue;
                }
                any = true;
                if ui.selectable_label(item == value.as_str(), item).clicked() {
                    changed = *value != item;
                    *value = item.into();
                    ui.data_mut(|d| d.remove::<String>(filter_id));
                    ui.close();
                }
            }
            if !any {
                ui.weak("Nenhuma opção disponível");
            }
        });
    changed
}

fn hint(ui: &mut Ui, text: &str) {
    ui.colored_label(ui::palette(ui).muted, text);
}

fn check_local(column: &str, columns: &[String]) -> Result<(), String> {
    if column.is_empty() {
        Err("Escolha uma coluna.".into())
    } else if !columns.iter().any(|c| c == column) {
        Err(format!(
            "A coluna {column} não está na tabela. Confira a seleção."
        ))
    } else {
        Ok(())
    }
}

#[derive(Default, PartialEq)]
struct ColumnChoice {
    local: String,
    foreign: String,
    descending: bool,
}

#[derive(Default, PartialEq)]
struct Reference {
    schema: String,
    table: String,
    update: &'static str,
    delete: &'static str,
}

impl Reference {
    fn target<'a>(&self, catalog: &'a Catalog) -> Option<&'a DbObject> {
        catalog
            .schemas
            .iter()
            .find(|s| s.name == self.schema)?
            .objects
            .iter()
            .find(|o| o.kind == ObjectKind::Table && o.name == self.table)
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        schema: &str,
        fields: &mut Vec<ColumnChoice>,
        columns: &[String],
    ) {
        if self.schema.is_empty() {
            self.schema = schema.into();
        }
        section(ui, "Tabela referenciada");
        let changed = ui.columns(2, |cols| {
            if field(&mut cols[0], "Esquema", |ui| {
                let width = ui.available_width();
                pick(
                    ui,
                    "Selecionar esquema",
                    width,
                    &mut self.schema,
                    catalog.schemas.iter().map(|s| s.name.as_str()),
                )
            }) {
                self.table.clear();
                for pair in fields.iter_mut() {
                    pair.foreign.clear();
                }
            }
            let tables = catalog
                .schemas
                .iter()
                .filter(|s| s.name == self.schema)
                .flat_map(|s| s.objects.iter())
                .filter(|o| o.kind == ObjectKind::Table)
                .map(|o| o.name.as_str());
            field(&mut cols[1], "Tabela", |ui| {
                let width = ui.available_width();
                pick(ui, "Selecionar tabela", width, &mut self.table, tables)
            })
        });
        let Some(target) = self.target(catalog) else {
            return;
        };
        if changed {
            // Never assume that a composite key follows the same order as local columns.
            let previous = std::mem::take(fields);
            for (idx, col) in target.columns.iter().filter(|c| c.primary_key).enumerate() {
                let candidate = format!("{}_{}", self.table, col.name);
                let singular = self
                    .table
                    .strip_suffix('s')
                    .map(|t| format!("{t}_{}", col.name));
                let local = previous
                    .get(idx)
                    .map(|pair| &pair.local)
                    .filter(|name| columns.contains(name))
                    .or_else(|| columns.iter().find(|c| **c == candidate))
                    .or_else(|| columns.iter().find(|c| Some(*c) == singular.as_ref()))
                    .or_else(|| columns.iter().find(|c| **c == col.name && col.name != "id"))
                    .cloned()
                    .unwrap_or_default();
                fields.push(ColumnChoice {
                    local,
                    foreign: col.name.clone(),
                    ..Default::default()
                });
            }
            if fields.is_empty() {
                fields.push(ColumnChoice {
                    local: previous
                        .first()
                        .map(|f| f.local.clone())
                        .unwrap_or_default(),
                    ..Default::default()
                });
            }
        }
    }
}

#[derive(PartialEq)]
struct Condition {
    column: String,
    op: &'static str,
    value: String,
    custom: bool,
    sql: String,
}

impl Condition {
    fn new(op: &'static str) -> Self {
        Self {
            column: String::new(),
            op,
            value: String::new(),
            custom: false,
            sql: String::new(),
        }
    }

    fn show(&mut self, ui: &mut Ui, columns: &[String], label: &str) {
        ui.push_id(label, |ui| {
            section(ui, label);
            ui.checkbox(&mut self.custom, "Escrever expressão SQL");
            if self.custom {
                ui.add(
                    TextEdit::singleline(&mut self.sql)
                        .hint_text("Expressão booleana")
                        .desired_width(f32::INFINITY),
                );
                return;
            }
            ui.columns(2, |cols| {
                field(&mut cols[0], "Coluna", |ui| {
                    let width = ui.available_width();
                    pick(
                        ui,
                        "Selecionar coluna",
                        width,
                        &mut self.column,
                        columns.iter().map(String::as_str),
                    );
                });
                field(&mut cols[1], "Operador", |ui| {
                    let width = ui.available_width();
                    choice(
                        ui,
                        "op",
                        width,
                        &mut self.op,
                        &[
                            "=",
                            "<>",
                            ">",
                            ">=",
                            "<",
                            "<=",
                            "IS NULL",
                            "IS NOT NULL",
                            "= CURRENT_USER",
                        ],
                    );
                });
            });
            if !matches!(self.op, "IS NULL" | "IS NOT NULL" | "= CURRENT_USER") {
                field(ui, "Valor", |ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.value)
                            .desired_width(f32::INFINITY)
                            .hint_text("Valor sem aspas"),
                    );
                });
            }
        });
    }

    fn validate(&self, columns: &[String]) -> Result<(), String> {
        if self.custom {
            Ok(())
        } else {
            check_local(&self.column, columns)
        }
    }

    fn predicate(&self) -> Result<String, String> {
        if self.custom {
            return expression(&self.sql);
        }
        let col = ident(&self.column)?;
        if matches!(self.op, "IS NULL" | "IS NOT NULL" | "= CURRENT_USER") {
            Ok(format!("{col} {}", self.op))
        } else {
            if self.value.contains('\0') {
                return Err("O valor contém um caractere nulo.".into());
            }
            Ok(format!("{col} {} {}", self.op, literal(&self.value)))
        }
    }
}

#[derive(PartialEq)]
pub(super) struct RelationForm {
    pub(super) pk_block: Option<&'static str>,
    fields: Vec<ColumnChoice>,
    reference: Reference,
    constraint: &'static str,
    deferrable: bool,
    defer: bool,
    method: &'static str,
    unique: bool,
    partial: bool,
    condition: Condition,
    trigger: Trigger,
    role: Option<String>,
    restrictive: bool,
    event: &'static str,
    separate_check: bool,
    check: Condition,
    notify: bool,
    channel: String,
}

impl RelationForm {
    pub(super) fn has_unsaved_changes(&self, kind: &str, column: Option<&str>) -> bool {
        let mut initial = Self::new(kind);
        if let Some(column) = column {
            initial.preselect(column);
        }
        // These are populated by the catalog while simply drawing the draft.
        initial.pk_block = self.pk_block;
        initial.reference.schema.clone_from(&self.reference.schema);
        self != &initial
    }

    pub(super) fn primary(&self) -> bool {
        self.constraint == "PRIMARY KEY"
    }

    pub(super) fn validate_virtual(
        &self,
        kind: &str,
        is_virtual: impl Fn(&str) -> bool,
    ) -> Result<(), String> {
        if (matches!(kind, "INDEX" | "FOREIGN KEY")
            || (kind == "CONSTRAINT" && self.constraint != "CHECK"))
            && let Some(pair) = self.fields.iter().find(|p| is_virtual(&p.local))
        {
            return Err(format!(
                "A coluna virtual {} não aceita índice, unicidade ou chave.",
                pair.local
            ));
        }
        Ok(())
    }
    pub(super) fn new(kind: &str) -> Self {
        Self {
            fields: vec![ColumnChoice::default()],
            reference: Reference {
                update: "NO ACTION",
                delete: "NO ACTION",
                ..Default::default()
            },
            constraint: "UNIQUE",
            pk_block: None,
            deferrable: false,
            defer: false,
            method: "btree",
            unique: false,
            partial: false,
            condition: Condition::new(if kind == "POLICY" {
                "= CURRENT_USER"
            } else {
                ">="
            }),
            trigger: Trigger::default(),
            role: None,
            restrictive: false,
            event: if kind == "POLICY" { "SELECT" } else { "INSERT" },
            separate_check: false,
            check: Condition::new("= CURRENT_USER"),
            notify: true,
            channel: String::new(),
        }
    }

    pub(super) fn preselect(&mut self, column: &str) {
        self.fields[0].local = column.into();
        self.condition.column = column.into();
    }

    /// Preserve structured references in the unsaved table. Remote columns
    /// and user-written SQL expressions must never be rewritten here.
    pub(super) fn rename_local(&mut self, from: &str, to: &str) {
        for name in self.fields.iter_mut().map(|item| &mut item.local).chain([
            &mut self.condition.column,
            &mut self.check.column,
            &mut self.trigger.date_column,
        ]) {
            if name == from {
                name.replace_range(.., to);
            }
        }
    }

    pub(super) fn suggest(&self, kind: &str, table: &str) -> String {
        let suffix = match kind {
            "CONSTRAINT" if self.constraint == "PRIMARY KEY" => "pkey",
            "CONSTRAINT" if self.constraint == "CHECK" => "check",
            "CONSTRAINT" => "key",
            "FOREIGN KEY" => "fkey",
            "INDEX" => "idx",
            "TRIGGER" => "trg",
            "POLICY" => "policy",
            _ => "rule",
        };
        let mut parts = vec![table];
        if matches!(suffix, "key" | "fkey" | "idx") {
            parts.extend(
                self.fields
                    .iter()
                    .map(|f| f.local.as_str())
                    .filter(|s| !s.is_empty()),
            );
        } else if suffix == "check" && !self.condition.custom && !self.condition.column.is_empty() {
            parts.push(&self.condition.column);
        } else if kind == "TRIGGER" && self.trigger.stamp && !self.trigger.date_column.is_empty() {
            parts.push(&self.trigger.date_column);
        }
        let mut name = parts.join("_");
        name.truncate(name.floor_char_boundary(62 - suffix.len()));
        format!("{name}_{suffix}")
    }

    fn extra_check(&self) -> bool {
        self.separate_check && matches!(self.event, "ALL" | "UPDATE")
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        kind: &str,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
        columns: &[String],
    ) {
        match kind {
            "TRIGGER" => return self.trigger.show(ui, catalog, schema, relation, columns),
            "POLICY" => return self.policy_ui(ui, catalog, columns),
            "RULE" => {
                section(ui, "Evento e ação");
                ui.horizontal_wrapped(|ui| {
                    ui.label("Evento");
                    choice(
                        ui,
                        "evento",
                        106.,
                        &mut self.event,
                        &["INSERT", "UPDATE", "DELETE"],
                    );
                });
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.notify, true, "Notificar canal");
                    ui.selectable_value(&mut self.notify, false, "Ignorar operação");
                });
                if self.notify {
                    field(ui, "Canal de notificação", |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.channel)
                                .desired_width(f32::INFINITY)
                                .hint_text("Nome do canal"),
                        );
                    });
                } else {
                    ui.colored_label(
                        ui::palette(ui).warning,
                        "A regra substituirá a operação inteira por INSTEAD NOTHING.",
                    );
                }
                return;
            }
            "CONSTRAINT" => {
                section(ui, "Tipo de constraint");
                ui.horizontal_wrapped(|ui| {
                    for (k, title) in [
                        ("PRIMARY KEY", "Chave primária"),
                        ("UNIQUE", "Unicidade"),
                        ("CHECK", "Verificação"),
                    ] {
                        ui.add_enabled_ui(k != "PRIMARY KEY" || self.pk_block.is_none(), |ui| {
                            ui.selectable_value(&mut self.constraint, k, title)
                        })
                        .inner
                        .on_disabled_hover_text(self.pk_block.unwrap_or_default());
                    }
                });
                if let Some(reason) = self.pk_block {
                    hint(ui, reason);
                }
                if self.constraint == "CHECK" {
                    self.condition.show(ui, columns, "Condição de verificação");
                    return;
                }
            }
            "FOREIGN KEY" => self
                .reference
                .show(ui, catalog, schema, &mut self.fields, columns),
            "INDEX" => {
                section(ui, "Tipo de índice");
                ui.horizontal_wrapped(|ui| {
                    ui.label("Método");
                    choice(
                        ui,
                        "método",
                        110.,
                        &mut self.method,
                        &["btree", "hash", "gin", "gist", "brin", "spgist"],
                    );
                    if self.method == "btree" {
                        ui.checkbox(&mut self.unique, "Único");
                    }
                    ui.checkbox(&mut self.partial, "Índice parcial");
                });
            }
            _ => return,
        }
        self.fields_ui(ui, kind, catalog, columns);
        if kind == "INDEX" {
            if self.partial {
                self.condition.show(ui, columns, "Incluir apenas quando");
            }
            return;
        }
        if kind == "FOREIGN KEY" {
            section(ui, "Ações na tabela referenciada");
            ui.columns(2, |cols| {
                field(&mut cols[0], "Ao atualizar", |ui| {
                    let width = ui.available_width();
                    choice(ui, "update", width, &mut self.reference.update, ACTIONS);
                });
                field(&mut cols[1], "Ao excluir", |ui| {
                    let width = ui.available_width();
                    choice(ui, "delete", width, &mut self.reference.delete, ACTIONS);
                });
            });
            if self.reference.delete == "CASCADE" {
                ui.colored_label(
                    ui::palette(ui).warning,
                    "Excluir um registro de destino também excluirá as linhas locais associadas.",
                );
            }
        }
        section(ui, "Validação na transação");
        ui.checkbox(&mut self.deferrable, "Permitir adiar a validação");
        if self.deferrable {
            ui.checkbox(&mut self.defer, "Validar no fim da transação por padrão");
        }
    }

    fn fields_ui(&mut self, ui: &mut Ui, kind: &str, catalog: &Catalog, columns: &[String]) {
        let fk = kind == "FOREIGN KEY";
        let target = self.reference.target(catalog);
        let ordered = kind == "INDEX" && self.method == "btree";
        let mut remove = None;
        let mut up = None;
        section(
            ui,
            if fk {
                "Mapeamento de colunas"
            } else if kind == "INDEX" {
                "Colunas do índice"
            } else {
                "Colunas na ordem da chave"
            },
        );
        if fk {
            hint(
                ui,
                "Associe as colunas locais a uma chave primária ou única da tabela referenciada.",
            );
        }
        for (i, pair) in self.fields.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("{}.", i + 1));
                    let gap = ui.spacing().item_spacing.x;
                    let controls = 2. * (ui::ACTION_HEIGHT + gap);
                    let w = if fk {
                        (ui.available_width() - controls - 14. - 2. * gap) / 2.
                    } else if ordered {
                        ui.available_width() - controls - 56. - gap
                    } else {
                        ui.available_width() - controls
                    }
                    .max(44.);
                    let size = egui::vec2(w, ui.spacing().interact_size.y);
                    ui.allocate_ui(size, |ui| {
                        pick(
                            ui,
                            if fk {
                                "Coluna local"
                            } else {
                                "Selecionar coluna"
                            },
                            w,
                            &mut pair.local,
                            columns.iter().map(String::as_str),
                        );
                    });
                    if fk {
                        ui.label(theme::icon(Icon::ArrowRight, 14., ui::palette(ui).muted));
                        let selected = if pair.foreign.is_empty() {
                            "Coluna referenciada".into()
                        } else {
                            pair.foreign.clone()
                        };
                        ui.allocate_ui(size, |ui| {
                            ComboBox::from_id_salt("destino")
                                .width(w)
                                .truncate()
                                .selected_text(selected)
                                .show_ui(ui, |ui| {
                                    if let Some(t) = target {
                                        for col in &t.columns {
                                            let pk = if col.primary_key { "PK · " } else { "" };
                                            if ui
                                                .selectable_label(
                                                    pair.foreign == col.name,
                                                    format!(
                                                        "{pk}{}  ·  {}",
                                                        col.name, col.data_type
                                                    ),
                                                )
                                                .clicked()
                                            {
                                                pair.foreign.clone_from(&col.name);
                                            }
                                        }
                                    } else {
                                        ui.label("Escolha a tabela de destino.");
                                    }
                                });
                        });
                    }
                    if ordered
                        && ui
                            .add_sized(
                                [56., ui.spacing().interact_size.y],
                                egui::Button::new(if pair.descending { "DESC" } else { "ASC" }),
                            )
                            .on_hover_text("Alternar ordem crescente e decrescente")
                            .clicked()
                    {
                        pair.descending = !pair.descending;
                    }
                    if ui
                        .add_enabled_ui(i > 0, |ui| tool(ui, Icon::ArrowUp, "Mover para cima"))
                        .inner
                    {
                        up = Some(i);
                    }
                    if tool(ui, Icon::Trash2, "Remover coluna") {
                        remove = Some(i);
                    }
                })
            });
        }
        if let Some(i) = up {
            self.fields.swap(i, i - 1);
        }
        if let Some(i) = remove {
            self.fields.remove(i);
        }
        if self.fields.len() < columns.len()
            && action(
                ui,
                Icon::Plus,
                if fk {
                    "Adicionar par"
                } else {
                    "Adicionar coluna"
                },
                Kind::Plain,
            )
            .clicked()
        {
            self.fields.push(ColumnChoice::default());
        }
    }

    fn policy_ui(&mut self, ui: &mut Ui, catalog: &Catalog, columns: &[String]) {
        section(ui, "Aplicação da política");
        ui.columns(2, |cols| {
            field(&mut cols[0], "Comando", |ui| {
                let width = ui.available_width();
                choice(
                    ui,
                    "comando",
                    width,
                    &mut self.event,
                    &["ALL", "SELECT", "INSERT", "UPDATE", "DELETE"],
                );
            });
            field(&mut cols[1], "Papel", |ui| {
                ComboBox::from_id_salt("papel")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(self.role.as_deref().unwrap_or("PUBLIC (todos)").to_owned())
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.role, None, "PUBLIC (todos)");
                        for role in catalog.sections.get("Papéis").into_iter().flatten() {
                            if ui
                                .selectable_label(self.role.as_ref() == Some(role), role.as_str())
                                .clicked()
                            {
                                self.role = Some(role.clone());
                            }
                        }
                    });
            });
        });
        ui.checkbox(
            &mut self.restrictive,
            "Política restritiva (AS RESTRICTIVE)",
        );
        self.condition.show(
            ui,
            columns,
            if self.event == "INSERT" {
                "Permitir novos dados quando"
            } else {
                "Permitir acesso à linha quando"
            },
        );
        if matches!(self.event, "ALL" | "UPDATE") {
            ui.checkbox(
                &mut self.separate_check,
                "Usar condição diferente para os novos valores",
            );
            if self.extra_check() {
                self.check.show(ui, columns, "Validar novos valores");
            }
        }
        hint(
            ui,
            "A política só tem efeito quando a segurança por linha (RLS) está ativa.",
        );
    }

    pub(super) fn validate(
        &self,
        kind: &str,
        catalog: &Catalog,
        columns: &[String],
    ) -> Result<(), String> {
        match kind {
            "POLICY" => {
                if let Some(role) = &self.role
                    && !catalog
                        .sections
                        .get("Papéis")
                        .is_some_and(|r| r.contains(role))
                {
                    return Err("O papel selecionado não existe no catálogo.".into());
                }
                if self.extra_check() {
                    self.check.validate(columns)?;
                }
                return self.condition.validate(columns);
            }
            "RULE" => return Ok(()),
            "TRIGGER" => return self.trigger.validate(catalog, columns),
            "CONSTRAINT" if self.constraint == "CHECK" => return self.condition.validate(columns),
            "INDEX" if self.partial => self.condition.validate(columns)?,
            "FOREIGN KEY" => {
                let target = self
                    .reference
                    .target(catalog)
                    .ok_or("Escolha a tabela de destino.")?;
                for pair in &self.fields {
                    if !target
                        .columns
                        .iter()
                        .any(|c| c.name == pair.foreign && c.details.generated != "v")
                    {
                        return Err("Escolha uma coluna de destino válida para cada par.".into());
                    }
                }
            }
            _ => {}
        }
        for pair in &self.fields {
            check_local(&pair.local, columns)?;
        }
        Ok(())
    }

    fn list(&self, foreign: bool, order: bool) -> Result<String, String> {
        if self.fields.is_empty() {
            return Err("Adicione pelo menos uma coluna.".into());
        }
        let mut names = std::collections::HashSet::new();
        let mut result = Vec::new();
        for col in &self.fields {
            let name = if foreign { &col.foreign } else { &col.local };
            if name.is_empty() {
                return Err("Escolha todas as colunas.".into());
            }
            if !names.insert(name) {
                return Err(format!("A coluna {name} está repetida."));
            }
            let mut q = ident(name)?;
            if order && col.descending {
                q.push_str(" DESC");
            }
            result.push(q);
        }
        Ok(result.join(", "))
    }

    pub(super) fn sql(
        &self,
        kind: &str,
        schema: &str,
        relation: &str,
        name: &str,
    ) -> Result<String, String> {
        let table = qualified(schema, relation)?;
        let quoted = ident(name)?;
        match kind {
            "TRIGGER" => self.trigger.sql(schema, &table, name),
            "RULE" => {
                let action = if self.notify {
                    format!("ALSO NOTIFY {}", ident(&self.channel)?)
                } else {
                    "INSTEAD NOTHING".into()
                };
                Ok(format!(
                    "CREATE RULE {quoted} AS ON {} TO {table}\n    DO {action};",
                    self.event
                ))
            }
            "POLICY" => {
                let role = self
                    .role
                    .as_deref()
                    .map(ident)
                    .transpose()?
                    .unwrap_or_else(|| "PUBLIC".into());
                let mode = if self.restrictive {
                    "RESTRICTIVE"
                } else {
                    "PERMISSIVE"
                };
                let test = self.condition.predicate()?;
                let clause = if self.event == "INSERT" {
                    "WITH CHECK"
                } else {
                    "USING"
                };
                let mut sql = format!(
                    "CREATE POLICY {quoted} ON {table}\n    AS {mode} FOR {} TO {role}\n    {clause} ({test})",
                    self.event
                );
                if self.extra_check() {
                    sql.push_str(&format!("\n    WITH CHECK ({})", self.check.predicate()?));
                }
                Ok(sql + ";")
            }
            "INDEX" => {
                let unique = if self.unique && self.method == "btree" {
                    "UNIQUE "
                } else {
                    ""
                };
                let cols = self.list(false, self.method == "btree")?;
                let mut sql = format!(
                    "CREATE {unique}INDEX {quoted} ON {table} USING {} ({cols})",
                    self.method
                );
                if self.partial {
                    sql.push_str(&format!("\n    WHERE {}", self.condition.predicate()?));
                }
                Ok(sql + ";")
            }
            "CONSTRAINT" | "FOREIGN KEY" => {
                let check = kind == "CONSTRAINT" && self.constraint == "CHECK";
                let clause = if check {
                    format!("CHECK ({})", self.condition.predicate()?)
                } else if kind == "FOREIGN KEY" {
                    let reference = &self.reference;
                    let target = qualified(&reference.schema, &reference.table)?;
                    let local = self.list(false, false)?;
                    let remote = self.list(true, false)?;
                    format!(
                        "FOREIGN KEY ({local})\n    REFERENCES {target} ({remote})\n    ON UPDATE {} ON DELETE {}",
                        reference.update, reference.delete
                    )
                } else {
                    format!("{} ({})", self.constraint, self.list(false, false)?)
                };
                let timing = if !self.deferrable || check {
                    ""
                } else if self.defer {
                    " DEFERRABLE INITIALLY DEFERRED"
                } else {
                    " DEFERRABLE INITIALLY IMMEDIATE"
                };
                Ok(format!(
                    "ALTER TABLE {table}\n    ADD CONSTRAINT {quoted} {clause}{timing};"
                ))
            }
            _ => Err("Tipo de objeto desconhecido.".into()),
        }
    }
}

#[derive(PartialEq)]
struct Trigger {
    stamp: bool,
    date_column: String,
    before: bool,
    statement: bool,
    events: [bool; 4],
    function_schema: String,
    function: String,
    arguments: String,
    condition: String,
}

impl Default for Trigger {
    fn default() -> Self {
        Self {
            stamp: false,
            date_column: String::new(),
            before: true,
            statement: false,
            events: [false, true, false, false],
            function_schema: String::new(),
            function: String::new(),
            arguments: String::new(),
            condition: String::new(),
        }
    }
}

fn trigger_functions(catalog: &Catalog) -> impl Iterator<Item = (&str, &str)> {
    catalog.schemas.iter().flat_map(|s| {
        s.objects.iter().filter_map(move |obj| {
            if obj.kind == ObjectKind::Function
                && obj.return_type.as_deref() == Some("trigger")
                && obj.routine_args.as_deref() == Some("")
            {
                Some((s.name.as_str(), obj.routine_name.as_deref()?))
            } else {
                None
            }
        })
    })
}

impl Trigger {
    fn show(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        schema: &str,
        relation: &str,
        columns: &[String],
    ) {
        section(ui, "Modo do trigger");
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.stamp, false, "Usar função existente");
            ui.selectable_value(&mut self.stamp, true, "Atualizar data e hora");
        });
        section(ui, "Disparo");
        if !self.stamp {
            ui.horizontal_wrapped(|ui| {
                ui.label("Momento");
                ui.selectable_value(&mut self.before, true, "Antes");
                ui.selectable_value(&mut self.before, false, "Depois");
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Frequência");
                ui.selectable_value(&mut self.statement, false, "Por linha");
                ui.selectable_value(&mut self.statement, true, "Por comando");
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Eventos");
            for (i, label) in EVENTS.iter().enumerate() {
                if (self.stamp && i >= 2) || (i == 3 && !self.statement) {
                    continue;
                }
                ui.checkbox(&mut self.events[i], *label);
            }
        });
        if self.stamp {
            section(ui, "Coluna de data e hora");
            let table = catalog
                .schemas
                .iter()
                .find(|s| s.name == schema)
                .and_then(|s| {
                    s.objects
                        .iter()
                        .find(|o| o.kind == ObjectKind::Table && o.name == relation)
                });
            let dates = columns.iter().filter(|name| {
                table.is_none_or(|t| {
                    t.columns.iter().any(|c| {
                        c.name == **name
                            && (c.data_type == "date" || c.data_type.starts_with("timestamp"))
                    })
                })
            });
            let width = ui.available_width();
            pick(
                ui,
                "Coluna de data",
                width,
                &mut self.date_column,
                dates.map(String::as_str),
            );
            hint(
                ui,
                "Cria uma função PL/pgSQL com o nome do trigger e define a data antes de gravar cada linha.",
            );
            return;
        }
        section(ui, "Função do trigger");
        let selected = if self.function.is_empty() {
            "Escolher função".into()
        } else {
            format!("{}.{}()", self.function_schema, self.function)
        };
        ComboBox::from_id_salt("trigger-fn")
            .width(ui.available_width())
            .truncate()
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (s, f) in trigger_functions(catalog) {
                    if ui
                        .selectable_label(
                            self.function_schema == s && self.function == f,
                            format!("{s}.{f}()"),
                        )
                        .clicked()
                    {
                        self.function_schema = s.into();
                        self.function = f.into();
                    }
                }
            });
        if trigger_functions(catalog).next().is_none() {
            hint(
                ui,
                "Crie uma função sem parâmetros que retorne trigger ou escolha Atualizar data e hora.",
            );
        }
        ui.collapsing("Argumentos e condição", |ui| {
            ui.label("Argumentos de texto · um por linha");
            ui.add(
                TextEdit::multiline(&mut self.arguments)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2),
            );
            ui.label("Condição WHEN opcional");
            ui.add(
                TextEdit::singleline(&mut self.condition)
                    .desired_width(f32::INFINITY)
                    .hint_text("Expressão booleana"),
            );
        });
    }

    fn validate(&self, catalog: &Catalog, columns: &[String]) -> Result<(), String> {
        if self.stamp {
            return check_local(&self.date_column, columns);
        }
        if !trigger_functions(catalog).any(|(s, f)| s == self.function_schema && f == self.function)
        {
            return Err("Escolha uma função sem parâmetros que retorne trigger.".into());
        }
        Ok(())
    }

    fn sql(&self, schema: &str, table: &str, name: &str) -> Result<String, String> {
        let statement = self.statement && !self.stamp;
        let events = EVENTS
            .iter()
            .enumerate()
            .filter(|(i, _)| self.events[*i] && (!self.stamp || *i < 2) && (*i != 3 || statement))
            .map(|(_, e)| *e)
            .collect::<Vec<_>>();
        if events.is_empty() {
            return Err("Escolha pelo menos um evento do trigger.".into());
        }
        let events = events.join(" OR ");
        let mut sql = String::new();
        let mut args = String::new();
        let mut condition = String::new();
        let function = if self.stamp {
            let f = qualified(schema, name)?;
            let body = format!(
                "BEGIN\n    NEW.{} := CURRENT_TIMESTAMP;\n    RETURN NEW;\nEND;",
                ident(&self.date_column)?
            );
            sql.push_str(&format!(
                "CREATE FUNCTION {f}() RETURNS trigger\n    LANGUAGE plpgsql AS {};\n\n",
                literal(&body)
            ));
            f
        } else {
            if self.arguments.contains('\0') {
                return Err("Argumento inválido.".into());
            }
            args = self
                .arguments
                .lines()
                .map(literal)
                .collect::<Vec<_>>()
                .join(", ");
            if !self.condition.trim().is_empty() {
                condition = format!("\n    WHEN ({})", expression(&self.condition)?);
            }
            qualified(&self.function_schema, &self.function)?
        };
        let when = if self.before || self.stamp {
            "BEFORE"
        } else {
            "AFTER"
        };
        let level = if statement { "STATEMENT" } else { "ROW" };
        sql.push_str(&format!("CREATE TRIGGER {}\n    {when} {events} ON {table}\n    FOR EACH {level}{condition}\n    EXECUTE FUNCTION {function}({args});",ident(name)?));
        Ok(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_draft_cannot_add_a_second_primary_key_from_constraints() {
        use crate::designer::{Child, Designer};
        let mut draft = Designer::new(
            explorer::Design::new("TABLE", Some("public"), None),
            egui::Id::unique("two-pks"),
        );
        draft.name = "clientes".into();
        let mut form = RelationForm::new("CONSTRAINT");
        form.preselect("nome");
        form.constraint = "PRIMARY KEY";
        draft.children.push(Child {
            kind: "CONSTRAINT",
            name: "pk_clientes".into(),
            form,
        });
        assert_eq!(
            draft.sql(&Catalog::default()).unwrap_err(),
            crate::designer::DRAFT_PK
        );
        draft.children[0].form.constraint = "UNIQUE";
        let sql = draft.sql(&Catalog::default()).unwrap();
        assert_eq!(sql.matches("PRIMARY KEY").count(), 1);
        assert!(sql.contains("UNIQUE"));
        let restriction = &mut draft.children[0].form;
        assert!(
            restriction
                .validate_virtual("CONSTRAINT", |name| name == "nome")
                .is_err()
        );
        assert!(restriction.validate_virtual("INDEX", |_| true).is_err());
        assert!(
            restriction
                .validate_virtual("FOREIGN KEY", |_| true)
                .is_err()
        );
        restriction.constraint = "CHECK";
        restriction
            .validate_virtual("CONSTRAINT", |_| true)
            .unwrap();
    }

    #[test]
    fn draft_rename_updates_local_references_only() {
        let mut fk = RelationForm::new("FOREIGN KEY");
        fk.preselect("id");
        fk.fields[0].foreign = "id".into();
        fk.condition.sql = "id > 0".into();
        fk.rename_local("id", "cliente_id");
        assert_eq!(fk.fields[0].local, "cliente_id");
        assert_eq!(fk.condition.column, "cliente_id");
        assert_eq!(fk.fields[0].foreign, "id");
        assert_eq!(fk.condition.sql, "id > 0");
    }

    #[test]
    #[ignore = "Requer uma instância local descartável do PostgreSQL"]
    fn relation_forms_apply_constraints_keys_and_automation() {
        super::super::test_db::run(|run| {
            let schema = "designer_relationships";
            run("CREATE SCHEMA designer_relationships;
                 CREATE TABLE designer_relationships.clientes (
                     empresa integer, id integer, PRIMARY KEY (empresa, id));
                 CREATE TABLE designer_relationships.pedidos (
                     id integer, loja integer, cliente integer, codigo text,
                     valor numeric, criador text DEFAULT CURRENT_USER, atualizado timestamptz);");
            let apply = |form: &RelationForm, kind: &str, name: &str| {
                run(&form.sql(kind, schema, "pedidos", name).unwrap());
            };

            let mut c = RelationForm::new("CONSTRAINT");
            c.constraint = "PRIMARY KEY";
            c.preselect("id");
            apply(&c, "CONSTRAINT", "pedidos_pk");
            c.constraint = "UNIQUE";
            c.preselect("codigo");
            apply(&c, "CONSTRAINT", "codigo_unico");
            c.constraint = "CHECK";
            c.condition.column = "valor".into();
            c.condition.value = "0".into();
            apply(&c, "CONSTRAINT", "valor_valido");

            let mut fk = RelationForm::new("FOREIGN KEY");
            fk.reference = Reference {
                schema: schema.into(),
                table: "clientes".into(),
                update: "CASCADE",
                delete: "SET NULL",
            };
            fk.fields = [("loja", "empresa"), ("cliente", "id")]
                .map(|(local, foreign)| ColumnChoice {
                    local: local.into(),
                    foreign: foreign.into(),
                    descending: false,
                })
                .into();
            apply(&fk, "FOREIGN KEY", "cliente_fk");

            let mut index = RelationForm::new("INDEX");
            index.preselect("valor");
            index.fields[0].descending = true;
            index.partial = true;
            index.condition.column = "cliente".into();
            index.condition.op = "IS NOT NULL";
            apply(&index, "INDEX", "pedido_por_valor");
            let mut stamp = RelationForm::new("TRIGGER");
            stamp.trigger.stamp = true;
            stamp.trigger.date_column = "atualizado".into();
            apply(&stamp, "TRIGGER", "registrar_data");
            let mut policy = RelationForm::new("POLICY");
            policy.condition.column = "criador".into();
            apply(&policy, "POLICY", "meus_pedidos");
            let mut rule = RelationForm::new("RULE");
            rule.event = "DELETE";
            rule.notify = false;
            apply(&rule, "RULE", "preservar_pedidos");

            run("INSERT INTO designer_relationships.clientes VALUES (1, 42);
                 INSERT INTO designer_relationships.pedidos (id, loja, cliente, codigo, valor)
                     VALUES (3, 1, 42, 'A', 50);
                 UPDATE designer_relationships.clientes SET empresa=2;");
            let result = run("SELECT loja, cliente, atualizado IS NOT NULL
                              FROM designer_relationships.pedidos;");
            assert_eq!(
                result.sets[0].rows[0],
                [Some("2".into()), Some("42".into()), Some("t".into())]
            );
            run("DELETE FROM designer_relationships.clientes;
                 DELETE FROM designer_relationships.pedidos;");
            let result = run("SELECT loja, cliente FROM designer_relationships.pedidos;");
            assert_eq!(result.sets[0].rows, [vec![None, None]]);
            let objects = run("SELECT
                (SELECT count(*) FROM pg_catalog.pg_constraint
                 WHERE conrelid='designer_relationships.pedidos'::regclass AND contype IN ('p','u','c','f')),
                (SELECT count(*) FROM pg_catalog.pg_indexes
                 WHERE schemaname='designer_relationships' AND indexname='pedido_por_valor'),
                (SELECT count(*) FROM pg_catalog.pg_policies
                 WHERE schemaname='designer_relationships' AND policyname='meus_pedidos')");
            assert_eq!(
                objects.sets[0].rows[0],
                [Some("4".into()), Some("1".into()), Some("1".into())]
            );
        });
    }

    #[test]
    fn fk_pairs_keep_order_and_actions_across_schemas() {
        let mut f = RelationForm::new("FOREIGN KEY");
        f.reference = Reference {
            schema: "Loja.Matriz".into(),
            table: "clientes".into(),
            update: "CASCADE",
            delete: "SET NULL",
        };
        f.fields = [("empresa", "empresa_id"), ("id cliente", "id")]
            .map(|(local, foreign)| ColumnChoice {
                local: local.into(),
                foreign: foreign.into(),
                descending: false,
            })
            .into();
        f.deferrable = true;
        f.defer = true;
        let sql = f
            .sql("FOREIGN KEY", "public", "vendas", "fk_cliente")
            .unwrap();
        assert!(sql.contains(r#"FOREIGN KEY ("empresa", "id cliente")"#));
        assert!(sql.contains(r#"REFERENCES "Loja.Matriz"."clientes" ("empresa_id", "id")"#));
        assert!(
            sql.ends_with("ON UPDATE CASCADE ON DELETE SET NULL DEFERRABLE INITIALLY DEFERRED;")
        );
        assert!(
            f.validate(
                "FOREIGN KEY",
                &Catalog::default(),
                &["empresa".into(), "id cliente".into()]
            )
            .is_err()
        );
        f.fields[1].foreign = "empresa_id".into();
        assert!(
            f.sql("FOREIGN KEY", "public", "vendas", "fk_cliente")
                .is_err()
        );
    }

    #[test]
    fn constraints_indexes_and_stale_columns() {
        let mut f = RelationForm::new("INDEX");
        f.preselect("nome");
        assert!(
            f.validate("INDEX", &Catalog::default(), &["id".into()])
                .is_err()
        );
        f.fields[0].descending = true;
        f.unique = true;
        f.partial = true;
        f.condition.column = "ativo".into();
        f.condition.op = "=";
        f.condition.value = "true".into();
        let sql = f.sql("INDEX", "public", "clientes", "por nome").unwrap();
        assert!(sql.contains(
            r#"CREATE UNIQUE INDEX "por nome" ON "public"."clientes" USING btree ("nome" DESC)"#
        ));
        assert!(sql.contains(r#"WHERE "ativo" = E'true'"#));
        f.constraint = "PRIMARY KEY";
        assert!(
            f.sql("CONSTRAINT", "public", "clientes", "pk")
                .unwrap()
                .ends_with(r#"PRIMARY KEY ("nome");"#)
        );
        f.constraint = "CHECK";
        f.condition.custom = true;
        f.condition.sql = "true); DROP TABLE clientes; --".into();
        assert!(f.sql("CONSTRAINT", "public", "clientes", "ck").is_err());
    }

    #[test]
    fn trigger_events_arguments_and_generated_date_function() {
        let mut f = RelationForm::new("TRIGGER");
        f.trigger.events = [false; 4];
        assert!(f.sql("TRIGGER", "public", "clientes", "audit").is_err());
        f.trigger.events = [true, true, false, true];
        f.trigger.function = "gravar".into();
        f.trigger.function_schema = "audit".into();
        f.trigger.arguments = "d'água\nabc".into();
        let sql = f.sql("TRIGGER", "public", "clientes", "audit").unwrap();
        assert!(sql.contains("BEFORE INSERT OR UPDATE ON"));
        assert!(sql.ends_with(r#"EXECUTE FUNCTION "audit"."gravar"(E'd''água', E'abc');"#));
        f.trigger.statement = true;
        f.trigger.stamp = true;
        f.trigger.date_column = "data".into();
        let sql = f.sql("TRIGGER", "public", "clientes", "atualizar").unwrap();
        assert!(sql.contains(r#"NEW."data" := CURRENT_TIMESTAMP;"#));
        assert!(sql.contains("FOR EACH ROW"));
        assert!(!sql.contains("TRUNCATE"));
        assert!(sql.ends_with(r#"EXECUTE FUNCTION "public"."atualizar"();"#));
    }

    #[test]
    fn insert_policy_and_notification_rule() {
        let mut f = RelationForm::new("POLICY");
        f.event = "INSERT";
        f.condition.column = "criador".into();
        let sql = f.sql("POLICY", "public", "clientes", "autoria").unwrap();
        assert!(sql.ends_with(r#"WITH CHECK ("criador" = CURRENT_USER);"#));
        assert!(!sql.contains("USING"));
        let mut rule = RelationForm::new("RULE");
        rule.channel = "novos clientes".into();
        assert!(
            rule.sql("RULE", "public", "clientes", "avisar")
                .unwrap()
                .ends_with(r#"DO ALSO NOTIFY "novos clientes";"#)
        );
    }
}

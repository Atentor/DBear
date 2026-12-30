//! Formulários compartilhados pela tabela nova e pela coluna da tabela existente.
use super::new_table::{count_text, create_button};
use super::types::DataType;
use super::window::{field, section};
use super::{expression, ident, literal, qualified};
use database::{Catalog, Column};
use egui::{Align, ComboBox, DragValue, Layout, RichText, ScrollArea, TextEdit, Ui, vec2};
use std::collections::HashSet;
use theme::{Icon, bold};
use ui::{bar, palette, tool};

const INTERVALS: &[&str] = &[
    "",
    "year",
    "month",
    "day",
    "hour",
    "minute",
    "second",
    "year to month",
    "day to hour",
    "day to minute",
    "day to second",
    "hour to minute",
    "hour to second",
    "minute to second",
];

const VIRTUAL_KEY: &str = "Uma coluna virtual não aceita chave primária ou restrição de unicidade.";

fn form_field(ui: &mut Ui, label: &str, compact: bool, control: impl FnOnce(&mut Ui)) {
    if compact {
        control(ui);
    } else {
        field(ui, label, control);
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Value {
    #[default]
    None,
    Keep,
    Literal,
    Expression,
    Stored,
    Virtual,
    Identity,
    ByDefault,
    Uuid,
    Uuid7,
    Now,
    Today,
    Time,
    EmptyArray,
    JsonArray,
    JsonObject,
    True,
    False,
}

impl Value {
    fn label(self, editing: bool) -> &'static str {
        match self {
            Self::None if editing => "Remover padrão",
            Self::None => "Sem padrão",
            Self::Keep => "Manter padrão",
            Self::Literal => "Valor fixo",
            Self::Expression => "Expressão SQL",
            Self::Stored => "Gerada · armazenada",
            Self::Virtual => "Gerada · virtual",
            Self::Identity => "Identidade · sempre",
            Self::ByDefault => "Identidade · se omitido",
            Self::Uuid => "UUID v4",
            Self::Uuid7 => "UUID v7 · PostgreSQL 18",
            Self::Now => "Data e hora atuais",
            Self::Today => "Data atual",
            Self::Time => "Hora atual",
            Self::EmptyArray => "Array vazio",
            Self::JsonArray => "Lista vazia · []",
            Self::JsonObject => "Objeto vazio · {}",
            Self::True => "Verdadeiro",
            Self::False => "Falso",
        }
    }

    fn identity(self) -> bool {
        matches!(self, Self::Identity | Self::ByDefault)
    }

    fn generated(self) -> bool {
        matches!(self, Self::Stored | Self::Virtual)
    }
}

#[derive(Clone, PartialEq)]
struct Field {
    name: String,
    rename_from: Option<String>,
    ty: DataType,
    array: bool,
    length: u32,
    precision: u32,
    scale: i32,
    time_precision: i8,
    interval: &'static str,
    required: bool,
    primary: bool,
    unique: bool,
    default: Value,
    input: String,
    comment: String,
}

impl Default for Field {
    fn default() -> Self {
        Self {
            name: String::new(),
            rename_from: None,
            ty: DataType::Builtin("text"),
            array: false,
            length: 255,
            precision: 0,
            scale: 0,
            time_precision: -1,
            interval: "",
            required: false,
            primary: false,
            unique: false,
            default: Value::None,
            input: String::new(),
            comment: String::new(),
        }
    }
}

impl Field {
    // The catalog identifies domains and array elements without parsing quoted names.
    // Only supported modifiers from format_type are ever rendered as SQL.
    fn existing(col: &Column) -> Self {
        let d = &col.details;
        let rendered = col.data_type.as_str();
        let base = rendered.strip_suffix("[]").unwrap_or(rendered);
        let (name, args) = if let Some((prefix, tail)) = base.split_once('(')
            && let Some((args, suffix)) = tail.split_once(')')
        {
            (format!("{prefix}{suffix}"), args)
        } else {
            (base.to_string(), "")
        };
        let ty = if d.type_name.is_empty() {
            DataType::from_formatted(&name)
        } else {
            DataType::from_catalog(&d.type_schema, &d.type_name)
        };
        let mut field = Self {
            ty,
            array: if d.type_name.is_empty() {
                base != rendered
            } else {
                d.is_array
            },
            primary: col.primary_key,
            required: !col.nullable,
            default: Value::Keep,
            comment: d.comment.clone(),
            ..Self::default()
        };
        match field.ty.builtin() {
            "varchar" | "varbit" | "char" | "bit" => {
                field.length = args.parse().unwrap_or(0);
            }
            "numeric" => {
                let (precision, scale) = args.split_once(',').unwrap_or((args, "0"));
                field.precision = precision.parse().unwrap_or(0);
                field.scale = scale.parse().unwrap_or(0);
            }
            "timestamp" | "timestamptz" | "time" | "timetz" | "interval" => {
                field.time_precision = args.parse().unwrap_or(-1);
                if let Some(range) = name.strip_prefix("interval ") {
                    field.interval = INTERVALS
                        .iter()
                        .copied()
                        .find(|s| *s == range)
                        .unwrap_or("");
                }
            }
            _ if field.is_vector() => field.length = args.parse().unwrap_or(0),
            _ => {}
        }
        field
    }

    fn is_vector(&self) -> bool {
        matches!(&self.ty,DataType::Custom(_, name) if matches!(name.as_str(),"vector"|"halfvec"|"sparsevec"))
    }

    fn type_picker(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        width: f32,
        editing: bool,
        foreign: bool,
    ) -> bool {
        let before = self.ty.clone();
        let clicked = self.ty.picker(ui, catalog, width, !editing && !foreign);
        if self.ty != before {
            self.length = match self.ty.builtin() {
                "char" | "bit" => 1,
                "varchar" => 255,
                _ => 0,
            };
            self.time_precision = -1;
            self.interval = "";
            if !self.ty.supports_array(catalog) {
                self.array = false;
            }
            self.reset_preset(editing);
            if self.ty.serial() {
                self.default = Value::None;
            }
        }
        clicked
    }

    fn reset_preset(&mut self, editing: bool) {
        if !matches!(
            self.default,
            Value::Literal | Value::Expression | Value::Keep | Value::None
        ) {
            self.default = if editing { Value::Keep } else { Value::None };
        }
    }

    fn type_options(&mut self, ui: &mut Ui, catalog: &Catalog, editing: bool, compact: bool) {
        match self.ty.builtin() {
            "char" | "varchar" | "bit" | "varbit" => {
                let bit = matches!(self.ty.builtin(), "bit" | "varbit");
                let fixed = matches!(self.ty.builtin(), "bit" | "char");
                ui.label(if bit { "Bits" } else { "Tamanho" });
                let max = if bit { 83_886_080 } else { 10_485_760 };
                ui.add(DragValue::new(&mut self.length).range(u32::from(fixed)..=max))
                    .on_hover_text(if fixed {
                        "Comprimento fixo"
                    } else {
                        "Zero deixa o tamanho sem limite explícito."
                    });
            }
            "numeric" => {
                ui.label("Precisão");
                ui.add(DragValue::new(&mut self.precision).range(0..=1000))
                    .on_hover_text("Use zero para não limitar a precisão.");
                if self.precision != 0 {
                    ui.label("Escala");
                    ui.add(DragValue::new(&mut self.scale).range(-1000..=1000));
                }
            }
            "timestamp" | "timestamptz" | "time" | "timetz" | "interval" => {
                let interval = self.ty.builtin() == "interval";
                if interval {
                    ComboBox::from_id_salt("range")
                        .width(146.)
                        .selected_text(if self.interval.is_empty() {
                            "Todos os campos"
                        } else {
                            self.interval
                        })
                        .show_ui(ui, |ui| {
                            for &range in INTERVALS {
                                ui.selectable_value(
                                    &mut self.interval,
                                    range,
                                    if range.is_empty() {
                                        "Todos os campos"
                                    } else {
                                        range
                                    },
                                );
                            }
                        });
                }
                if !interval || self.interval.is_empty() || self.interval.ends_with("second") {
                    ui.label("Precisão");
                    ComboBox::from_id_salt("fractions")
                        .width(82.)
                        .selected_text(if self.time_precision < 0 {
                            "Padrão".into()
                        } else {
                            self.time_precision.to_string()
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.time_precision, -1, "Padrão");
                            for digits in 0..=6 {
                                ui.selectable_value(
                                    &mut self.time_precision,
                                    digits,
                                    digits.to_string(),
                                );
                            }
                        })
                        .response
                        .on_hover_text("Casas decimais dos segundos");
                }
            }
            _ if self.is_vector() => {
                ui.label("Dimensões");
                ui.add(DragValue::new(&mut self.length).range(0..=i32::MAX as u32))
                    .on_hover_text("Zero deixa as dimensões sem limite explícito.");
            }
            _ => {}
        }
        let array = if compact {
            "Array"
        } else {
            "Array (lista de valores)"
        };
        if self.ty.supports_array(catalog) && ui.checkbox(&mut self.array, array).changed() {
            self.reset_preset(editing);
        }
    }

    fn constraints(
        &mut self,
        ui: &mut Ui,
        editing: bool,
        compact: bool,
        pk_block: Option<&str>,
        foreign: bool,
        identity: bool,
    ) -> bool {
        let flag = |ui: &mut Ui, value: &mut bool, label: &str| {
            if compact {
                ui.add_sized([28., 22.], egui::Checkbox::without_text(value))
            } else {
                ui.checkbox(value, label)
            }
        };
        let mut clicked = false;
        let virtual_column = self.default == Value::Virtual;
        let pk_block = pk_block.or(virtual_column.then_some(VIRTUAL_KEY));
        if !editing && !foreign {
            clicked |= ui
                .add_enabled_ui(pk_block.is_none() || self.primary, |ui| {
                    flag(ui, &mut self.primary, "Chave primária")
                })
                .inner
                .on_disabled_hover_text(pk_block.unwrap_or_default())
                .on_hover_text("Chave primária")
                .clicked();
        }
        let locked = self.primary || self.default.identity() || self.ty.serial() || identity;
        let mut nn = locked || self.required;
        if ui
            .add_enabled_ui(!locked, |ui| flag(ui, &mut nn, "Obrigatória (NOT NULL)"))
            .inner
            .on_hover_text("Obrigatória · NOT NULL")
            .changed()
        {
            self.required = nn;
            clicked = true;
        }
        if !editing && !foreign {
            if !compact {
                ui.end_row();
            }
            clicked |= ui
                .add_enabled_ui(!virtual_column || self.unique, |ui| {
                    flag(ui, &mut self.unique, "Valor único (UNIQUE)")
                })
                .inner
                .on_disabled_hover_text(VIRTUAL_KEY)
                .on_hover_text("Valor único nesta coluna · UNIQUE")
                .clicked();
        }
        clicked
    }

    fn default_picker(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        original: Option<&Column>,
        foreign: bool,
        compact: bool,
    ) {
        let editing = original.is_some();
        let live = original.map(|c| &c.details);
        let identity = live.is_some_and(|d| !d.identity.is_empty());
        if let Some(d) = live {
            if !d.generated.is_empty() {
                let mode = if d.generated == "v" {
                    Value::Virtual
                } else {
                    Value::Stored
                };
                ui.label(mode.label(false));
                ui.label(
                    egui::RichText::new(d.default_sql.as_deref().unwrap_or_default())
                        .font(theme::script_font()),
                );
                return;
            }
            if identity {
                ui.label(if d.identity == "a" {
                    "Identidade atual · sempre"
                } else {
                    "Identidade atual · se omitido"
                });
            } else if let Some(default) = &d.default_sql {
                ui.add(egui::Label::new(format!("Padrão atual · {default}")).truncate())
                    .on_hover_text(default);
            }
        }
        if self.ty.serial() {
            ui.colored_label(
                palette(ui).muted,
                "Sequência automática · o PostgreSQL gera um número quando a coluna é omitida.",
            );
            return;
        }
        let ty = self.ty.builtin().to_owned();
        let enums = self
            .ty
            .metadata(catalog)
            .map(|m| m.enum_labels.as_slice())
            .unwrap_or_default();
        let is_enum = !self.array && !enums.is_empty();
        let mut controls = |ui: &mut Ui| {
            if compact {
                ui.label("Padrão");
            }
            let label = if identity {
                "Geração"
            } else {
                "Valor padrão"
            };
            form_field(ui, label, compact, |ui| {
                ComboBox::from_id_salt("default")
                    .width(if compact { 190. } else { ui.available_width() })
                    .truncate()
                    .selected_text(self.default.label(editing))
                    .show_ui(ui, |ui| {
                        let mut option = |v: Value| {
                            ui.selectable_value(&mut self.default, v, v.label(editing));
                        };
                        if editing {
                            option(Value::Keep);
                        }
                        if identity {
                            option(Value::Identity);
                            option(Value::ByDefault);
                            return;
                        }
                        option(Value::None);
                        if self.array {
                            option(Value::EmptyArray);
                        } else {
                            match ty.as_str() {
                                "smallint" | "integer" | "bigint" if !editing && !foreign => {
                                    option(Value::Identity);
                                    option(Value::ByDefault);
                                }
                                "uuid" => {
                                    if catalog.server_version_num >= 130000 {
                                        option(Value::Uuid);
                                    }
                                    if catalog.server_version_num >= 180000 {
                                        option(Value::Uuid7);
                                    }
                                }
                                "boolean" => {
                                    option(Value::True);
                                    option(Value::False);
                                }
                                "date" => option(Value::Today),
                                "timestamp" | "timestamptz" => option(Value::Now),
                                "time" | "timetz" => option(Value::Time),
                                "json" | "jsonb" => {
                                    option(Value::JsonObject);
                                    option(Value::JsonArray);
                                }
                                _ => {}
                            }
                        }
                        option(Value::Literal);
                        option(Value::Expression);
                        if !editing && !foreign && catalog.server_version_num >= 120000 {
                            option(Value::Stored);
                            if catalog.server_version_num >= 180000
                                && self.ty.is_native()
                                && !self.primary
                                && !self.unique
                            {
                                option(Value::Virtual);
                            }
                        }
                    });
            });
            if self.default == Value::Literal && is_enum {
                form_field(ui, "Valor", compact, |ui| {
                    ComboBox::from_id_salt("enum-value")
                        .width(if compact {
                            ui.available_width().max(160.)
                        } else {
                            ui.available_width()
                        })
                        .truncate()
                        .selected_text(if self.input.is_empty() && enums.contains(&self.input) {
                            "Texto vazio"
                        } else if self.input.is_empty() {
                            "Escolher valor"
                        } else {
                            self.input.as_str()
                        })
                        .show_ui(ui, |ui| {
                            for label in enums {
                                ui.selectable_value(
                                    &mut self.input,
                                    label.clone(),
                                    if label.is_empty() {
                                        "Texto vazio"
                                    } else {
                                        label
                                    },
                                );
                            }
                        });
                });
            } else if matches!(self.default, Value::Literal | Value::Expression)
                || self.default.generated()
            {
                let hint = if self.default.generated() {
                    "Ex. quantidade * preco"
                } else if self.default == Value::Expression {
                    "Ex. lower(current_user)"
                } else if self.array {
                    "Ex. {1,2,3}"
                } else {
                    match ty.as_str() {
                        "smallint" | "integer" | "bigint" => "Número inteiro, ex. 0",
                        "numeric" | "real" | "double precision" => "Ex. 10.50",
                        "json" | "jsonb" => r#"Ex. {"ativo":true}"#,
                        "uuid" => "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx",
                        "date" => "AAAA-MM-DD",
                        "bit" | "varbit" => "Ex. 1010",
                        _ => "Valor sem aspas",
                    }
                };
                let label = if self.default == Value::Literal {
                    "Valor"
                } else {
                    "Expressão SQL"
                };
                form_field(ui, label, compact, |ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.input)
                            .desired_width(if compact {
                                ui.available_width().max(175.)
                            } else {
                                f32::INFINITY
                            })
                            .hint_text(hint),
                    );
                });
            }
        };
        if compact {
            ui.horizontal_wrapped(controls);
        } else {
            controls(ui);
        }
        let p = palette(ui);
        if let Err(e) = self.check_enum(catalog).and_then(|()| self.default_sql()) {
            ui.colored_label(p.warning, e);
        } else if self.default == Value::Literal
            && self.input.is_empty()
            && matches!(ty.as_str(), "varchar" | "char" | "text")
        {
            ui.colored_label(p.muted, "O padrão será um texto vazio ('').");
        } else if self.default.generated() {
            ui.colored_label(
                p.muted,
                if self.default == Value::Stored {
                    "Calculada na gravação. Use colunas da mesma linha e funções imutáveis."
                } else {
                    "Calculada na leitura. Use apenas tipos nativos e funções nativas imutáveis."
                },
            );
        } else if self.default.identity() {
            ui.colored_label(
                p.muted,
                if self.default == Value::Identity {
                    "O banco gera o número em cada inclusão."
                } else {
                    "O banco gera o número quando o campo é omitido."
                },
            );
        }
    }

    fn check_enum(&self, catalog: &Catalog) -> Result<(), String> {
        if !self.array
            && self.default == Value::Literal
            && let Some(meta) = self.ty.metadata(catalog)
            && !meta.enum_labels.is_empty()
            && !meta.enum_labels.contains(&self.input)
        {
            return Err("Selecione um dos valores do tipo enumerado.".into());
        }
        Ok(())
    }

    fn data_type(&self) -> Result<String, String> {
        let mut sql = self.ty.sql()?;
        match self.ty.builtin() {
            "varchar" | "char" | "bit" | "varbit" if self.length > 0 => {
                sql.push_str(&format!("({})", self.length))
            }
            "numeric" if self.precision > 0 => {
                sql.push_str(&format!("({},{})", self.precision, self.scale))
            }
            "timestamp" | "timestamptz" | "time" | "timetz" | "interval" => {
                if self.ty.builtin() == "interval" && !self.interval.is_empty() {
                    sql.push(' ');
                    sql.push_str(self.interval);
                }
                if self.time_precision >= 0
                    && (self.ty.builtin() != "interval"
                        || self.interval.is_empty()
                        || self.interval.ends_with("second"))
                {
                    sql.push_str(&format!("({})", self.time_precision));
                }
            }
            _ if self.is_vector() && self.length > 0 => sql.push_str(&format!("({})", self.length)),
            _ => {}
        }
        if self.array {
            if self.ty.serial() {
                return Err("Uma coluna serial não aceita Array.".into());
            }
            sql.push_str("[]");
        }
        Ok(sql)
    }

    fn default_sql(&self) -> Result<String, String> {
        if self.ty.serial() && !matches!(self.default, Value::None | Value::Keep) {
            return Err("O tipo serial já cria a própria sequência.".into());
        }
        if self.default.identity()
            && (self.array || !matches!(self.ty.builtin(), "smallint" | "integer" | "bigint"))
        {
            return Err("Identidade exige um inteiro sem Array.".into());
        }
        Ok(match self.default {
            Value::None | Value::Keep => String::new(),
            Value::Identity => "GENERATED ALWAYS AS IDENTITY".into(),
            Value::ByDefault => "GENERATED BY DEFAULT AS IDENTITY".into(),
            Value::Uuid => "DEFAULT pg_catalog.gen_random_uuid()".into(),
            Value::Uuid7 => "DEFAULT pg_catalog.uuidv7()".into(),
            Value::Now => "DEFAULT CURRENT_TIMESTAMP".into(),
            Value::Time => "DEFAULT CURRENT_TIME".into(),
            Value::Today => "DEFAULT CURRENT_DATE".into(),
            Value::True => "DEFAULT TRUE".into(),
            Value::False => "DEFAULT FALSE".into(),
            Value::EmptyArray | Value::JsonObject => "DEFAULT '{}'".into(),
            Value::JsonArray => "DEFAULT '[]'".into(),
            Value::Literal => {
                super::fixed_value::validate(self.ty.builtin(), self.array, &self.input)?;
                if !self.array
                    && self.length > 0
                    && matches!(self.ty.builtin(), "varchar" | "char")
                    && self.input.trim_end_matches(' ').chars().count() > self.length as usize
                {
                    return Err(format!("O padrão excede {} caracteres.", self.length));
                }
                if !self.array && self.length > 0 && matches!(self.ty.builtin(), "bit" | "varbit") {
                    let bits = if self.input.starts_with(['x', 'X']) {
                        (self.input.len() - 1) * 4
                    } else {
                        self.input.trim_start_matches(['b', 'B']).len()
                    };
                    if bits > self.length as usize
                        || self.ty.builtin() == "bit" && bits != self.length as usize
                    {
                        return Err(format!(
                            "Confira o tamanho do padrão de {} bits.",
                            self.length
                        ));
                    }
                }
                format!("DEFAULT {}", literal(&self.input))
            }
            Value::Expression => format!("DEFAULT ({})", expression(&self.input)?),
            Value::Stored | Value::Virtual => {
                let mode = if self.default == Value::Stored {
                    "STORED"
                } else {
                    "VIRTUAL"
                };
                if self.input.trim().is_empty() {
                    return Err(
                        "Informe o cálculo da coluna, por exemplo quantidade * preco.".into(),
                    );
                }
                format!("GENERATED ALWAYS AS ({}) {mode}", expression(&self.input)?)
            }
        })
    }

    fn definition(&self, name: &str, inline_pk: bool) -> Result<String, String> {
        if self.default == Value::Virtual && (self.primary || self.unique) {
            return Err(VIRTUAL_KEY.into());
        }
        let mut sql = format!("{} {}", ident(name)?, self.data_type()?);
        let default = self.default_sql()?;
        if !default.is_empty() {
            sql.push(' ');
            sql.push_str(&default);
        }
        if self.primary && inline_pk {
            sql.push_str(" PRIMARY KEY");
        } else if self.required && !self.primary && !self.default.identity() && !self.ty.serial() {
            sql.push_str(" NOT NULL");
        }
        if self.unique {
            sql.push_str(" UNIQUE");
        }
        Ok(sql)
    }
}

pub(super) struct TableForm {
    pub(super) section: usize,
    fields: Vec<Field>,
    active: usize,
    focus_new: bool,
    table: bool,
    original: Option<Column>,
    change_type: bool,
    using: String,
    pub(super) pk_block: Option<&'static str>,
    pub(super) foreign: bool,
    change_comment: bool,
    table_comment: String,
    tablespace: String,
    row_security: bool,
}

impl TableForm {
    pub(super) fn has_unsaved_changes(&self, kind: &str, column: Option<&Column>) -> bool {
        let initial = Self::new(kind, column);
        self.fields != initial.fields
            || self.change_type
            || !self.using.is_empty()
            || self.change_comment
            || !self.table_comment.is_empty()
            || !self.tablespace.is_empty()
            || self.row_security
    }

    pub(super) fn new(kind: &str, column: Option<&Column>) -> Self {
        let table = kind == "TABLE";
        let original = column.filter(|_| kind == "EDIT COLUMN").cloned();
        let fields = if table {
            vec![
                Field {
                    name: "id".into(),
                    ty: DataType::Builtin("bigint"),
                    default: Value::Identity,
                    primary: true,
                    ..Field::default()
                },
                Field {
                    name: "nome".into(),
                    required: true,
                    ..Field::default()
                },
            ]
        } else if let Some(col) = &original {
            vec![Field::existing(col)]
        } else {
            vec![Field::default()]
        };
        Self {
            section: 0,
            fields,
            active: 0,
            focus_new: false,
            table,
            original,
            change_type: false,
            using: String::new(),
            pk_block: None,
            foreign: false,
            change_comment: false,
            table_comment: String::new(),
            tablespace: String::new(),
            row_security: false,
        }
    }

    pub(super) fn has_primary(&self) -> bool {
        self.fields.iter().any(|f| f.primary)
    }

    pub(super) fn is_virtual(&self, name: &str) -> bool {
        self.fields
            .iter()
            .any(|f| f.name == name && f.default == Value::Virtual)
    }

    pub(super) fn shows_inline(&self, catalog: &Catalog, err: &str) -> bool {
        if self.table {
            return false;
        }
        let field = &self.fields[self.active];
        field
            .check_enum(catalog)
            .and_then(|()| field.default_sql())
            .is_err_and(|e| e == err)
    }

    pub(super) fn validate(
        &self,
        catalog: &Catalog,
        parent: Option<&database::DbObject>,
    ) -> Result<(), String> {
        let foreign = parent.is_some_and(|obj| obj.kind == database::ObjectKind::ForeignTable);
        for field in &self.fields {
            if field.default == Value::Virtual
                && (catalog.server_version_num < 180000 || !field.ty.is_native())
            {
                return Err(
                    "Uma coluna virtual requer PostgreSQL 18 ou posterior e um tipo nativo.".into(),
                );
            }
            if field.default == Value::Stored && catalog.server_version_num < 120000 {
                return Err(
                    "Uma coluna gerada armazenada requer PostgreSQL 12 ou posterior.".into(),
                );
            }
            if !self.table && self.original.is_none() {
                if field.primary
                    && let Some(reason) = super::primary_block(parent)
                {
                    return Err(reason.into());
                }
                if foreign
                    && (field.primary
                        || field.unique
                        || field.default.generated()
                        || field.default.identity()
                        || field.ty.serial())
                {
                    return Err(
                        "Uma tabela estrangeira não permite essa geração ou restrição de coluna."
                            .into(),
                    );
                }
            }
            if field.array && field.ty.metadata(catalog).is_some_and(|meta| !meta.array) {
                return Err("O tipo selecionado não possui Array.".into());
            }
            field.check_enum(catalog)?;
        }
        Ok(())
    }

    pub(super) fn names(&self) -> Vec<String> {
        self.fields
            .iter()
            .filter(|f| !f.name.trim().is_empty())
            .map(|f| f.name.clone())
            .collect()
    }

    pub(super) fn header(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        schema: &mut String,
        name: &mut String,
        first: bool,
    ) {
        let spaces = catalog.sections.get("Espaços de tabelas");
        egui::Frame::new()
            .fill(palette(ui).surface)
            .inner_margin(egui::Margin::symmetric(14, 8))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = vec2(12., 6.);
                let wide = ui.available_width() >= 700.;
                let mut tablespace = |ui: &mut Ui, spaces: &[String]| {
                    field(ui, "Tablespace", |ui| {
                        ComboBox::from_id_salt("tablespace")
                            .width(ui.available_width())
                            .truncate()
                            .selected_text(if self.tablespace.is_empty() {
                                "Padrão do banco"
                            } else {
                                &self.tablespace
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.tablespace,
                                    String::new(),
                                    "Padrão do banco",
                                );
                                for space in spaces.iter().filter(|s| s.as_str() != "pg_global") {
                                    ui.selectable_value(&mut self.tablespace, space.clone(), space);
                                }
                            });
                    });
                };
                let wide_spaces = spaces.filter(|_| wide);
                ui.columns(2 + usize::from(wide_spaces.is_some()), |cols| {
                    field(&mut cols[0], "Nome da tabela", |ui| {
                        let input = ui.add(
                            TextEdit::singleline(name)
                                .id_salt("object-name")
                                .desired_width(f32::INFINITY)
                                .hint_text("Ex. pedidos"),
                        );
                        if first {
                            input.request_focus();
                        }
                    });
                    field(&mut cols[1], "Esquema", |ui| {
                        ComboBox::from_id_salt("schema")
                            .width(ui.available_width())
                            .truncate()
                            .selected_text(schema.as_str())
                            .show_ui(ui, |ui| {
                                for item in &catalog.schemas {
                                    ui.selectable_value(schema, item.name.clone(), &item.name);
                                }
                            });
                    });
                    if let Some(spaces) = wide_spaces {
                        tablespace(&mut cols[2], spaces);
                    }
                });

                let mut comment = |ui: &mut Ui| {
                    field(ui, "Comentário (opcional)", |ui| {
                        ui.add(
                            TextEdit::singleline(&mut self.table_comment)
                                .desired_width(f32::INFINITY)
                                .hint_text("Descreva o conteúdo da tabela"),
                        );
                    });
                };
                let mut security = |ui: &mut Ui| {
                    ui.checkbox(&mut self.row_security, "Segurança por linha (RLS)")
                        .on_hover_text("Configure os acessos na seção Políticas.");
                };
                if wide {
                    ui.horizontal_top(|ui| {
                        let comment_width = (ui.available_width() * 0.67).min(650.);
                        ui.vertical(|ui| {
                            ui.set_width(comment_width);
                            comment(ui);
                        });
                        ui.vertical(|ui| {
                            ui.add_space(19.);
                            security(ui);
                        });
                    });
                } else {
                    if let Some(spaces) = spaces {
                        ui.columns(2, |cols| {
                            tablespace(&mut cols[0], spaces);
                            comment(&mut cols[1]);
                        });
                    } else {
                        comment(ui);
                    }
                    security(ui);
                }
            });
    }

    pub(super) fn structure(&mut self, ui: &mut Ui, catalog: &Catalog) -> Option<(String, String)> {
        let p = palette(ui);
        let n = self.fields.len();
        bar(ui, 32., 9., p.subtle, |ui| {
            ui.label(RichText::new("Colunas").font(bold(13.)));
            ui.colored_label(p.muted, count_text(n));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let add = create_button(ui, "Coluna");
                let remove = ui
                    .add_enabled_ui(n > 1, |ui| tool(ui, Icon::Trash2, "Excluir coluna"))
                    .inner;
                let duplicate = tool(ui, Icon::CopyPlus, "Duplicar coluna");
                let down = ui
                    .add_enabled_ui(self.active + 1 < n, |ui| {
                        tool(ui, Icon::ArrowDown, "Mover para baixo")
                    })
                    .inner;
                let up = ui
                    .add_enabled_ui(self.active > 0, |ui| {
                        tool(ui, Icon::ArrowUp, "Mover para cima")
                    })
                    .inner;
                if add {
                    self.active = n;
                    self.fields.push(Field::default());
                    self.focus_new = true;
                } else if duplicate {
                    let mut copy = self.fields[self.active].clone();
                    copy.name.clear();
                    copy.rename_from = None;
                    copy.primary = false;
                    self.active += 1;
                    self.fields.insert(self.active, copy);
                    self.focus_new = true;
                } else if up {
                    self.fields.swap(self.active, self.active - 1);
                    self.active -= 1;
                    self.focus_new = true;
                } else if down {
                    self.fields.swap(self.active, self.active + 1);
                    self.active += 1;
                    self.focus_new = true;
                } else if remove {
                    self.fields.remove(self.active);
                    self.active = self.active.min(n - 2);
                }
            });
        });

        let width = ui.available_width();
        let default_width = if width >= 630. { 176. } else { 0. };
        let space = width - 170. - default_width;
        let ty_width = (space * 0.45).min(236.);
        let name_width = (space - ty_width).min(348.);
        let comment = space - name_width - ty_width > 100.;
        bar(ui, 25., 4., p.bg, |ui| {
            for (width, label) in [
                (34., "#"),
                (name_width, "Nome"),
                (ty_width, "Tipo"),
                (28., "PK"),
                (28., "NN"),
                (28., "UQ"),
                (default_width, "Padrão"),
            ] {
                if width != 0. {
                    ui.add_sized(
                        [width, 22.],
                        egui::Label::new(RichText::new(label).font(bold(13.))),
                    );
                }
            }
            if comment {
                ui.strong("Comentário");
            }
        });
        let mut changed = None;
        ScrollArea::vertical()
            .id_salt("columns")
            .max_height((ui.available_height() - 118.).max(90.))
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (i, field) in self.fields.iter_mut().enumerate() {
                    let active = i == self.active;
                    let fill = if active {
                        p.tint
                    } else if i % 2 == 0 {
                        p.subtle
                    } else {
                        p.surface
                    };
                    ui.push_id(i, |ui| {
                        bar(ui, 28., 4., fill, |ui| {
                            let mut clicked = ui
                                .add_sized(
                                    [34., 22.],
                                    egui::Button::selectable(active, (i + 1).to_string()),
                                )
                                .on_hover_text("Opções da coluna")
                                .clicked();
                            let before = field.name.clone();
                            let name = ui.add_sized(
                                [name_width, 22.],
                                TextEdit::singleline(&mut field.name).hint_text("Nome da coluna"),
                            );
                            if name.changed() {
                                if !before.is_empty() {
                                    field.rename_from.get_or_insert(before);
                                }
                                changed = Some(i);
                            }
                            if active && self.focus_new {
                                name.request_focus();
                                name.scroll_to_me(None);
                                self.focus_new = false;
                            }
                            clicked |= name.clicked() || name.has_focus();
                            clicked |= field.type_picker(ui, catalog, ty_width, false, false);
                            clicked |=
                                field.constraints(ui, false, true, self.pk_block, false, false);
                            if default_width > 0. {
                                let text = match field.default {
                                    Value::Expression | Value::Literal => &field.input,
                                    Value::None if field.ty.serial() => "Sequência automática",
                                    Value::None => "—",
                                    v => v.label(false),
                                };
                                clicked |= ui
                                    .add_sized(
                                        [default_width, 22.],
                                        egui::Label::new(text)
                                            .truncate()
                                            .sense(egui::Sense::click()),
                                    )
                                    .clicked();
                            }
                            if comment {
                                clicked |= ui
                                    .add(
                                        egui::Label::new(if field.comment.is_empty() {
                                            "—"
                                        } else {
                                            &field.comment
                                        })
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                    )
                                    .clicked();
                            }
                            if clicked {
                                self.active = i;
                            }
                        });
                    });
                }
            });
        egui::Frame::NONE.inner_margin(9).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(5., 5.);
            ui.set_max_width(ui.available_width().min(830.));
            self.table_column_options(ui, catalog);
        });
        let index = changed?;
        let name = &self.fields[index].name;
        if name.trim().is_empty() || self.fields.iter().filter(|f| &f.name == name).count() > 1 {
            return None;
        }
        let field = &mut self.fields[index];
        Some((field.rename_from.take()?, field.name.clone()))
    }

    fn table_column_options(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let p = palette(ui);
        let field = &mut self.fields[self.active];
        ui.push_id(("options", self.active), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::icon(Icon::Settings2, 14., p.accent));
                ui.label(RichText::new(format!("Coluna {}", self.active + 1)).font(bold(13.)));
                field.type_options(ui, catalog, false, true);
            });
            field.default_picker(ui, catalog, None, false, true);
            ui.add(
                TextEdit::singleline(&mut field.comment)
                    .desired_width(f32::INFINITY)
                    .hint_text("Comentário da coluna (opcional)"),
            );
        });
    }

    pub(super) fn show(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let p = palette(ui);
        let column = &mut self.fields[self.active];
        let original = self.original.as_ref();
        let editing = original.is_some();
        let identity = original.is_some_and(|o| !o.details.identity.is_empty());

        ui.push_id(("options", self.active), |ui| {
            section(ui, "Tipo de dados");
            if let Some(col) = original {
                ui.weak(format!("Tipo atual · {}", col.data_type));
                if ui.checkbox(&mut self.change_type, "Alterar tipo").changed() && !self.change_type {
                    *column = Field {
                        required: column.required,
                        comment: std::mem::take(&mut column.comment),
                        ..Field::existing(col)
                    };
                    self.using.clear();
                }
            }
            if !editing || self.change_type {
                column.type_picker(ui, catalog, ui.available_width(), editing, self.foreign);
                ui.horizontal_wrapped(|ui| column.type_options(ui, catalog, editing, false));
            }

            if self.change_type && original.is_some_and(|col| col.details.generated.is_empty()) {
                field(ui, "Expressão de conversão (opcional)", |ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.using)
                            .desired_width(f32::INFINITY)
                            .hint_text("Ex. codigo::integer"),
                    );
                });
            }

            section(ui, "Restrições");
            ui.horizontal_wrapped(|ui| {
                column.constraints(ui, editing, false, self.pk_block, self.foreign, identity);
            });
            if let Some(msg) = self.pk_block && !editing && !self.foreign {
                ui.weak(msg);
            }

            section(ui, "Preenchimento");
            column.default_picker(ui, catalog, original, self.foreign, false);
            if !editing && !self.foreign {
                if column.default == Value::None && !column.ty.serial() && (column.required || column.primary) {
                    ui.colored_label(p.warning,
                        "Se já houver linhas, defina um padrão ou preencha a coluna antes de exigir um valor.");
                }
                if (column.primary || column.unique) && matches!(column.default,
                    Value::Literal | Value::True | Value::False | Value::Today | Value::Now |
                    Value::Time | Value::EmptyArray | Value::JsonObject | Value::JsonArray) {
                    ui.colored_label(p.warning, "O mesmo padrão para várias linhas pode violar a unicidade.");
                }
            }

            section(ui, if editing { "Comentário" } else { "Comentário (opcional)" });
            if editing {
                ui.checkbox(&mut self.change_comment, "Alterar comentário");
            }
            if !editing || self.change_comment {
                let hint = if editing {
                    "Em branco remove o comentário"
                } else {
                    "Descreva o que esta coluna armazena"
                };
                ui.add(
                    TextEdit::multiline(&mut column.comment)
                        .desired_width(f32::INFINITY)
                        .desired_rows(2)
                        .hint_text(hint),
                );
            } else if let Some(col) = original && !col.details.comment.is_empty() {
                ui.weak(&col.details.comment);
            }
        });
    }

    pub(super) fn sql(
        &self,
        kind: &str,
        schema: &str,
        relation: &str,
        name: &str,
    ) -> Result<String, String> {
        if self.table_comment.contains('\0') || self.fields.iter().any(|f| f.comment.contains('\0'))
        {
            return Err("O comentário contém um caractere nulo.".into());
        }
        let field = &self.fields[0];
        let mut sql = String::new();
        match kind {
            "TABLE" => {
                let table = qualified(schema, name)?;
                let mut seen = HashSet::new();
                let mut pk = Vec::new();
                let mut parts = Vec::new();
                for (i, f) in self.fields.iter().enumerate() {
                    let id = ident(&f.name).map_err(|e| format!("Coluna {} · {e}", i + 1))?;
                    if !seen.insert(id.clone()) {
                        return Err(format!("Nome de coluna repetido · {id}"));
                    }
                    if f.primary {
                        pk.push(id);
                    }
                    parts.push(
                        f.definition(&f.name, false)
                            .map_err(|e| format!("Coluna {} · {e}", i + 1))?,
                    );
                }
                if !pk.is_empty() {
                    parts.push(format!("PRIMARY KEY ({})", pk.join(", ")));
                }
                sql = format!("CREATE TABLE {table} (\n    {}\n)", parts.join(",\n    "));
                if !self.tablespace.is_empty() {
                    sql.push_str(&format!(" TABLESPACE {}", ident(&self.tablespace)?));
                }
                sql.push(';');
                if self.row_security {
                    sql.push_str(&format!("\nALTER TABLE {table} ENABLE ROW LEVEL SECURITY;"));
                }
                if !self.table_comment.is_empty() {
                    sql.push_str(&format!(
                        "\nCOMMENT ON TABLE {table} IS {};",
                        literal(&self.table_comment)
                    ));
                }
                for f in &self.fields {
                    if !f.comment.is_empty() {
                        sql.push_str(&format!(
                            "\nCOMMENT ON COLUMN {table}.{} IS {};",
                            ident(&f.name)?,
                            literal(&f.comment)
                        ));
                    }
                }
            }
            "COLUMN" | "EDIT COLUMN" => {
                let table = qualified(schema, relation)?;
                let old = self.original.as_ref().map_or(name, |c| c.name.as_str());
                let id = ident(old)?;
                let editing = kind == "EDIT COLUMN";
                if editing {
                    let original = self
                        .original
                        .as_ref()
                        .ok_or("Selecione uma coluna existente.")?;
                    let mut actions = Vec::new();
                    let identity = !original.details.identity.is_empty();
                    if !original.details.generated.is_empty() && field.default != Value::Keep {
                        return Err("Colunas geradas não recebem um valor padrão.".into());
                    }
                    if identity
                        && (!field.required
                            || !matches!(
                                field.default,
                                Value::Keep | Value::Identity | Value::ByDefault
                            )
                            || self.change_type
                                && (field.array
                                    || !matches!(
                                        field.ty.builtin(),
                                        "smallint" | "integer" | "bigint"
                                    )))
                    {
                        return Err(
                            "A identidade exige um inteiro obrigatório sem outro padrão.".into(),
                        );
                    }
                    // USING only converts stored values, not the old default. Drop a
                    // replaced default before changing type, in the same ALTER TABLE.
                    let replacing = self.change_type
                        && original.details.default_sql.is_some()
                        && field.default != Value::Keep
                        && !identity;
                    if field.default == Value::None || replacing {
                        actions.push(format!("ALTER COLUMN {id} DROP DEFAULT"));
                    }
                    if self.change_type {
                        if field.ty.serial() {
                            return Err("Serial só está disponível na criação da coluna.".into());
                        }
                        let mut clause = format!("ALTER COLUMN {id} TYPE {}", field.data_type()?);
                        if !self.using.trim().is_empty() {
                            if !original.details.generated.is_empty() {
                                return Err(
                                    "Colunas geradas não aceitam conversão com USING.".into()
                                );
                            }
                            clause.push_str(&format!(" USING ({})", expression(&self.using)?));
                        }
                        actions.push(clause);
                    }
                    if field.required == original.nullable {
                        if original.primary_key && !field.required {
                            return Err("A chave primária deve ser obrigatória.".into());
                        }
                        let op = if field.required { "SET" } else { "DROP" };
                        actions.push(format!("ALTER COLUMN {id} {op} NOT NULL"));
                    }
                    if field.default.identity() {
                        if !identity {
                            return Err("A coluna atual não é de identidade.".into());
                        }
                        let mode = if field.default == Value::Identity {
                            "ALWAYS"
                        } else {
                            "BY DEFAULT"
                        };
                        actions.push(format!("ALTER COLUMN {id} SET GENERATED {mode}"));
                    } else if !matches!(field.default, Value::None | Value::Keep) {
                        actions.push(format!("ALTER COLUMN {id} SET {}", field.default_sql()?));
                    }
                    if !actions.is_empty() {
                        sql = format!("ALTER TABLE {table}\n    {};", actions.join(",\n    "));
                    }
                } else {
                    sql = format!(
                        "ALTER TABLE {table} ADD COLUMN {};",
                        field.definition(name, true)?
                    );
                }
                if (editing && self.change_comment) || (!editing && !field.comment.is_empty()) {
                    if !sql.is_empty() {
                        sql.push('\n');
                    }
                    let comment = if field.comment.is_empty() {
                        "NULL".into()
                    } else {
                        literal(&field.comment)
                    };
                    sql.push_str(&format!("COMMENT ON COLUMN {table}.{id} IS {comment};"));
                }
                if editing && old != name {
                    if !sql.is_empty() {
                        sql.push('\n');
                    }
                    sql.push_str(&format!(
                        "ALTER TABLE {table} RENAME COLUMN {id} TO {};",
                        ident(name)?
                    ));
                }
                if sql.is_empty() {
                    return Err("Altere uma propriedade da coluna.".into());
                }
            }
            _ => return Err("Operação de tabela desconhecida.".into()),
        }
        Ok(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_values_distinguish_an_empty_string_from_no_default() {
        let mut f = Field {
            default: Value::Literal,
            ..Field::default()
        };
        assert_eq!(f.default_sql().unwrap(), "DEFAULT E''");
        f.ty = DataType::Builtin("bigint");
        assert!(
            f.definition("teste_id", true)
                .unwrap_err()
                .contains("inteiro")
        );
        f.input = "9223372036854775808".into();
        assert!(f.definition("teste_id", true).is_err());
        f.input = "-10".into();
        assert_eq!(f.default_sql().unwrap(), "DEFAULT E'-10'");
        f.default = Value::None;
        assert_eq!(f.default_sql().unwrap(), "");
        f.ty = DataType::Builtin("serial");
        f.required = true;
        assert_eq!(f.definition("codigo", true).unwrap(), r#""codigo" serial"#);
        f.array = true;
        assert!(f.definition("codigo", true).is_err());
        f.array = false;
        f.default = Value::Identity;
        assert!(f.definition("codigo", true).is_err());
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL instance"]
    fn populated_table_rejects_empty_bigint_and_second_pk_then_generates_ids() {
        use crate::designer::{Designer, Form};
        crate::designer::test_db::run_with_catalog("designer_ids", |exec, load| {
            exec(
                "                  CREATE TABLE designer_ids.videos (id uuid DEFAULT gen_random_uuid() PRIMARY KEY);
                  INSERT INTO designer_ids.videos DEFAULT VALUES",
            );
            let catalog = load();
            let table = catalog
                .schemas
                .iter()
                .find(|s| s.name == "designer_ids")
                .unwrap()
                .objects
                .iter()
                .find(|o| o.name == "videos")
                .unwrap();
            let mut draft = Designer::new(
                explorer::Design::new("COLUMN", Some("designer_ids"), Some(table)),
                egui::Id::unique("new"),
            );
            draft.name = "teste_id".into();
            let field = |draft: &mut Designer, primary, default, input: &str| {
                let Form::Table(t) = &mut draft.form else {
                    unreachable!()
                };
                t.fields[0] = Field {
                    ty: DataType::Builtin("bigint"),
                    primary,
                    default,
                    input: input.into(),
                    ..Field::default()
                };
            };
            field(&mut draft, false, Value::Literal, "");
            assert!(draft.sql(&catalog).unwrap_err().contains("inteiro"));
            field(&mut draft, true, Value::Literal, "1");
            assert!(
                draft
                    .sql(&catalog)
                    .unwrap_err()
                    .contains("já tem chave primária")
            );
            field(&mut draft, false, Value::ByDefault, "");
            exec(&draft.sql(&catalog).unwrap());
            exec("INSERT INTO designer_ids.videos DEFAULT VALUES");
            let result =
                exec("SELECT array_agg(teste_id ORDER BY teste_id) FROM designer_ids.videos");
            assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("{1,2}"));
            let updated = load();
            let col = &draft.parent(&updated).unwrap().columns[1];
            assert_eq!(col.details.identity, "d");
            let mut edit = TableForm::new("EDIT COLUMN", Some(col));
            edit.fields[0].default = Value::Literal;
            assert!(
                edit.sql("EDIT COLUMN", "designer_ids", "videos", "teste_id")
                    .is_err()
            );
            edit.fields[0].default = Value::Identity;
            exec(
                &edit
                    .sql("EDIT COLUMN", "designer_ids", "videos", "teste_id")
                    .unwrap(),
            );
            assert_eq!(
                draft.parent(&load()).unwrap().columns[1].details.identity,
                "a"
            );
        });
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL instance"]
    fn generated_columns_and_presets_follow_the_server() {
        crate::designer::test_db::run_with_catalog("generated_fields", |exec, load| {
            let catalog = load();
            assert!(catalog.server_version_num >= 120000);
            let mut form = TableForm::new("TABLE", None);
            let field = |name: &str, ty, default, input: &str| Field {
                name: name.into(),
                ty: DataType::Builtin(ty),
                default,
                input: input.into(),
                ..Field::default()
            };
            form.fields = vec![
                field("id", "serial", Value::None, ""),
                field("quantidade", "integer", Value::Literal, "3"),
                field("preco", "numeric", Value::Literal, "2.50"),
                field("subtotal", "numeric", Value::Stored, "quantidade * preco"),
                field("payload", "jsonb", Value::JsonObject, ""),
                field("opcoes", "json", Value::JsonArray, ""),
                Field {
                    array: true,
                    ..field("tags", "text", Value::EmptyArray, "")
                },
                field("hora", "time", Value::Time, ""),
            ];
            form.fields[0].primary = true;
            form.fields
                .push(field("dobro", "integer", Value::Virtual, "quantidade * 2"));
            let older = Catalog {
                server_version_num: 170000,
                ..Default::default()
            };
            assert!(form.validate(&older, None).is_err());
            if catalog.server_version_num >= 180000 {
                form.fields.push(field("codigo", "uuid", Value::Uuid7, ""));
            } else {
                form.fields.pop();
            }
            form.validate(&catalog, None).unwrap();
            exec(&form.sql("TABLE", "generated_fields", "", "item").unwrap());
            exec("INSERT INTO generated_fields.item DEFAULT VALUES");
            let result = exec(
                "UPDATE generated_fields.item SET quantidade = 5 RETURNING id,subtotal,payload,opcoes,tags,hora IS NOT NULL",
            );
            for (value, expected) in result.sets[0].rows[0]
                .iter()
                .zip(["1", "12.50", "{}", "[]", "{}", "t"])
            {
                assert_eq!(value.as_deref(), Some(expected));
            }
            if catalog.server_version_num >= 180000 {
                let result =
                    exec("SELECT dobro, uuid_extract_version(codigo) FROM generated_fields.item");
                assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("10"));
                assert_eq!(result.sets[0].rows[0][1].as_deref(), Some("7"));
            }
        });
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL instance"]
    fn edit_preserves_modifiers_and_converts_existing_values() {
        crate::designer::test_db::run_with_catalog("designer_mod", |exec, load| {
            exec(
                "                CREATE TYPE designer_mod.cor AS ENUM ('azul', 'verde');
                CREATE TABLE designer_mod.items(codigo text, a timestamp(4) with time zone[],
                    b bit varying(9), c varchar DEFAULT '24', d numeric(2,-3), e numeric(3,5),
                    f interval day to second(2), g time(0) with time zone, h bit(2),
                    i int GENERATED ALWAYS AS (length(codigo)) STORED);
                INSERT INTO designer_mod.items (codigo) VALUES ('24')",
            );
            let catalog = load();
            let table = catalog
                .schemas
                .iter()
                .find(|s| s.name == "designer_mod")
                .unwrap()
                .objects
                .iter()
                .find(|o| o.name == "items")
                .unwrap();
            for (col, expected) in table.columns.iter().zip([
                "text",
                "timestamptz(4)[]",
                "varbit(9)",
                "varchar",
                "numeric(2,-3)",
                "numeric(3,5)",
                "interval day to second(2)",
                "timetz(0)",
                "bit(2)",
                "integer",
            ]) {
                assert_eq!(Field::existing(col).data_type().unwrap(), expected);
            }
            let mut generated = TableForm::new("EDIT COLUMN", Some(&table.columns[9]));
            generated.fields[0].default = Value::Literal;
            assert!(
                generated
                    .sql("EDIT COLUMN", "designer_mod", "items", "i")
                    .unwrap_err()
                    .contains("geradas")
            );
            let mut add = TableForm::new("COLUMN", None);
            add.fields[0].ty = DataType::Custom("designer_mod".into(), "cor".into());
            add.fields[0].default = Value::Literal;
            assert!(add.validate(&catalog, Some(table)).is_err());
            add.fields[0].input = "azul".into();
            add.validate(&catalog, Some(table)).unwrap();
            exec(&add.sql("COLUMN", "designer_mod", "items", "cor").unwrap());
            let mut change = TableForm::new("EDIT COLUMN", Some(&table.columns[3]));
            change.change_type = true;
            change.fields[0].ty = DataType::Builtin("integer");
            change.using = "c::integer".into();
            assert!(
                !change
                    .sql("EDIT COLUMN", "designer_mod", "items", "c")
                    .unwrap()
                    .contains("DROP DEFAULT")
            );
            change.fields[0].default = Value::Literal;
            change.fields[0].input = "2".into();
            exec(
                &change
                    .sql("EDIT COLUMN", "designer_mod", "items", "c")
                    .unwrap(),
            );
            let result = exec("SELECT c, cor FROM designer_mod.items");
            assert_eq!(
                result.sets[0].rows[0],
                vec![Some("24".to_owned()), Some("azul".to_owned())]
            );
            let next = exec("INSERT INTO designer_mod.items DEFAULT VALUES RETURNING c");
            assert_eq!(next.sets[0].rows[0][0].as_deref(), Some("2"));
        });
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL instance"]
    fn apply_column_changes_on_postgres() {
        crate::designer::test_db::run(|run| {
            run("CREATE SCHEMA designer_col; CREATE TABLE designer_col.items(id int)");
            let col = Column {
                name: "preco".into(),
                details: Default::default(),
                data_type: "text".into(),
                nullable: true,
                primary_key: false,
            };
            run(&TableForm::new("COLUMN", None)
                .sql("COLUMN", "designer_col", "items", &col.name)
                .unwrap());
            let mut f = TableForm::new("EDIT COLUMN", Some(&col));
            f.change_type = true;
            f.fields[0].ty = DataType::Builtin("varchar");
            f.fields[0].length = 24;
            f.fields[0].required = true;
            f.fields[0].default = Value::Literal;
            f.fields[0].input = "pendente".into();
            run(&f
                .sql("EDIT COLUMN", "designer_col", "items", "valor unitário")
                .unwrap());
            let q =
                run(r#"INSERT INTO designer_col.items DEFAULT VALUES RETURNING "valor unitário""#);
            assert_eq!(q.sets[0].rows[0][0].as_deref(), Some("pendente"));
        });
    }

    #[test]
    fn composite_pk_and_comments_follow_column_order() {
        let mut form = TableForm::new("TABLE", None);
        form.fields.insert(
            0,
            Field {
                name: "unidade".into(),
                primary: true,
                ty: DataType::Builtin("uuid"),
                comment: "D'água".into(),
                ..Field::default()
            },
        );
        form.table_comment = "Loja".into();
        form.tablespace = "Dados locais".into();
        let sql = form.sql("TABLE", "minha.loja", "", "itens").unwrap();
        assert_eq!(form.names(), ["unidade", "id", "nome"]);
        assert_eq!(
            sql,
            r#"CREATE TABLE "minha.loja"."itens" (
    "unidade" uuid,
    "id" bigint GENERATED ALWAYS AS IDENTITY,
    "nome" text NOT NULL,
    PRIMARY KEY ("unidade", "id")
) TABLESPACE "Dados locais";
COMMENT ON TABLE "minha.loja"."itens" IS E'Loja';
COMMENT ON COLUMN "minha.loja"."itens"."unidade" IS E'D''água';"#
        );
        form.fields[0].name = "id".into();
        assert!(form.sql("TABLE", "public", "", "itens").is_err());
        form.fields[0].name.clear();
        assert!(form.sql("TABLE", "public", "", "itens").is_err());
    }

    #[test]
    fn column_values_cannot_escape_the_definition() {
        let mut form = TableForm::new("COLUMN", None);
        form.fields[0].default = Value::Literal;
        form.fields[0].input = "x'; DROP TABLE y; --".into();
        let sql = form.sql("COLUMN", "loja", "x; y", "cor\"da").unwrap();
        assert_eq!(
            sql,
            r#"ALTER TABLE "loja"."x; y" ADD COLUMN "cor""da" text DEFAULT E'x''; DROP TABLE y; --';"#
        );
        form.fields[0].default = Value::Expression;
        form.fields[0].input = "1); DROP TABLE y; --".into();
        assert!(form.sql("COLUMN", "loja", "x", "y").is_err());
        form.fields[0].input = "lower(current_user)".into();
        assert!(
            form.sql("COLUMN", "loja", "x", "y")
                .unwrap()
                .ends_with("DEFAULT (lower(current_user));")
        );
    }

    #[test]
    fn column_edit_only_changes_requested_properties() {
        let col = Column {
            name: "preco".into(),
            details: Default::default(),
            data_type: "numeric(8,2)".into(),
            nullable: true,
            primary_key: false,
        };
        let mut form = TableForm::new("EDIT COLUMN", Some(&col));
        assert_eq!(form.fields[0].data_type().unwrap(), "numeric(8,2)");
        let sql = |f: &TableForm| f.sql("EDIT COLUMN", "loja", "vendas", "preco");
        assert!(sql(&form).is_err());
        form.fields[0].required = true;
        assert_eq!(
            sql(&form).unwrap(),
            "ALTER TABLE \"loja\".\"vendas\"\n    ALTER COLUMN \"preco\" SET NOT NULL;"
        );
        form.change_type = true;
        let field = &mut form.fields[0];
        field.precision = 12;
        field.default = Value::Literal;
        field.input = "0".into();
        form.change_comment = true;
        assert_eq!(
            sql(&form).unwrap(),
            r#"ALTER TABLE "loja"."vendas"
    ALTER COLUMN "preco" TYPE numeric(12,2),
    ALTER COLUMN "preco" SET NOT NULL,
    ALTER COLUMN "preco" SET DEFAULT E'0';
COMMENT ON COLUMN "loja"."vendas"."preco" IS NULL;"#
        );
    }

    #[test]
    fn custom_types_arrays_and_generation_are_quoted_and_independent() {
        let mut field = Field {
            ty: DataType::Custom("meu.esquema".into(), "cor\"".into()),
            array: true,
            ..Field::default()
        };
        assert_eq!(field.data_type().unwrap(), r#""meu.esquema"."cor"""[]"#);
        field.ty = DataType::Builtin("integer");
        field.array = false;
        field.primary = true;
        field.default = Value::ByDefault;
        assert_eq!(
            field.definition("id", true).unwrap(),
            r#""id" integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY"#
        );
    }
}

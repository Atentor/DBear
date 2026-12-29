//! The filter only selects a known SQL type. Catalog identifiers are quoted
//! individually, including extensions installed outside the search path.
use super::qualified;
use database::{Catalog, FieldType};
use egui::{ComboBox, Key, PopupCloseBehavior, ScrollArea, TextEdit, Ui};

// SQL spelling, PostgreSQL pg_type name and additional search aliases.
const COMMON: &[(&str, &str, &[&str])] = &[
    ("text", "text", &["texto"]),
    ("varchar", "varchar", &["character varying"]),
    ("char", "bpchar", &["character"]),
    ("smallint", "int2", &[]),
    ("integer", "int4", &["int", "inteiro"]),
    ("bigint", "int8", &[]),
    ("numeric", "numeric", &["decimal", "dec"]),
    ("real", "float4", &[]),
    ("double precision", "float8", &["float"]),
    ("boolean", "bool", &["booleano"]),
    ("uuid", "uuid", &[]),
    ("date", "date", &["data"]),
    ("time", "time", &["time without time zone"]),
    ("timetz", "timetz", &["time with time zone"]),
    ("timestamp", "timestamp", &["timestamp without time zone"]),
    ("timestamptz", "timestamptz", &["timestamp with time zone"]),
    ("interval", "interval", &[]),
    ("jsonb", "jsonb", &[]),
    ("json", "json", &[]),
    ("bytea", "bytea", &["binário"]),
    ("money", "money", &[]),
    ("bit", "bit", &[]),
    ("varbit", "varbit", &["bit varying"]),
    ("inet", "inet", &[]),
    ("cidr", "cidr", &[]),
    ("macaddr", "macaddr", &[]),
    ("macaddr8", "macaddr8", &[]),
    ("xml", "xml", &[]),
    ("jsonpath", "jsonpath", &[]),
    ("tsvector", "tsvector", &[]),
    ("tsquery", "tsquery", &[]),
    ("point", "point", &[]),
    ("line", "line", &[]),
    ("lseg", "lseg", &[]),
    ("box", "box", &[]),
    ("path", "path", &[]),
    ("polygon", "polygon", &[]),
    ("circle", "circle", &[]),
    ("int4range", "int4range", &[]),
    ("int8range", "int8range", &[]),
    ("numrange", "numrange", &[]),
    ("daterange", "daterange", &[]),
    ("tsrange", "tsrange", &[]),
    ("tstzrange", "tstzrange", &[]),
    ("int4multirange", "int4multirange", &[]),
    ("int8multirange", "int8multirange", &[]),
    ("nummultirange", "nummultirange", &[]),
    ("datemultirange", "datemultirange", &[]),
    ("tsmultirange", "tsmultirange", &[]),
    ("tstzmultirange", "tstzmultirange", &[]),
    ("oid", "oid", &[]),
];
const SERIAL: &[&str] = &["smallserial", "serial", "bigserial"];

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DataType {
    Choose,
    Builtin(&'static str),
    Custom(String, String),
}

impl DataType {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Choose => "Escolha o tipo".into(),
            Self::Builtin(ty) => ty.to_string(),
            Self::Custom(schema, ty) => format!("{schema}.{ty}"),
        }
    }

    pub(crate) fn builtin(&self) -> &str {
        match self {
            Self::Builtin(ty) => ty,
            Self::Custom(..) | Self::Choose => "",
        }
    }

    pub(crate) fn serial(&self) -> bool {
        SERIAL.contains(&self.builtin())
    }
    pub(super) fn is_native(&self) -> bool {
        matches!(self, Self::Builtin(_))
            || matches!(self,Self::Custom(schema,_) if schema=="pg_catalog")
    }
    pub(crate) fn sql(&self) -> Result<String, String> {
        match self {
            Self::Choose => Err("Escolha o tipo da coluna ou parâmetro.".into()),
            Self::Builtin(name) => Ok((*name).into()),
            Self::Custom(schema, name) => qualified(schema, name),
        }
    }

    pub(super) fn from_catalog(schema: &str, name: &str) -> Self {
        if schema == "pg_catalog"
            && let Some((sql, _, _)) = COMMON.iter().find(|(_, pg, _)| *pg == name)
        {
            return Self::Builtin(sql);
        }
        Self::Custom(schema.into(), name.into())
    }

    pub(super) fn from_formatted(name: &str) -> Self {
        COMMON
            .iter()
            .find(|(sql, pg, aliases)| *sql == name || *pg == name || aliases.contains(&name))
            .map_or(Self::Choose, |(sql, _, _)| Self::Builtin(sql))
    }

    pub(super) fn metadata<'a>(&self, catalog: &'a Catalog) -> Option<&'a FieldType> {
        let Self::Custom(schema, name) = self else {
            return None;
        };
        catalog
            .field_types
            .iter()
            .find(|t| t.schema == *schema && t.name == *name)
    }

    pub(crate) fn supports_array(&self, catalog: &Catalog) -> bool {
        match self {
            Self::Choose => false,
            Self::Builtin(name) => COMMON.iter().any(|(sql, _, _)| sql == name),
            Self::Custom(..) => self.metadata(catalog).is_some_and(|t| t.array),
        }
    }

    fn aliases(&self) -> Vec<&'static str> {
        match self {
            Self::Builtin("serial") => vec!["serial4"],
            Self::Builtin("bigserial") => vec!["serial8"],
            Self::Builtin("smallserial") => vec!["serial2"],
            Self::Builtin(name) => COMMON.iter().find(|(n, _, _)| n == name).map_or_else(
                Vec::new,
                |(sql, pg, aliases)| {
                    let mut list = aliases.to_vec();
                    if sql != pg {
                        list.push(*pg);
                    }
                    list
                },
            ),
            _ => vec![],
        }
    }

    fn options(
        catalog: &Catalog,
        serial: bool,
        extras: &[&'static str],
        filter: &str,
    ) -> Vec<Self> {
        let mut result = extras
            .iter()
            .copied()
            .map(Self::Builtin)
            .collect::<Vec<_>>();
        for &(sql, pg, _) in COMMON {
            if catalog.field_types.is_empty()
                || catalog
                    .field_types
                    .iter()
                    .any(|t| t.schema == "pg_catalog" && t.name == pg)
            {
                result.push(Self::Builtin(sql));
            }
            if serial && sql == "bigint" {
                result.extend(SERIAL.iter().copied().map(Self::Builtin));
            }
        }
        for t in &catalog.field_types {
            let ty = Self::from_catalog(&t.schema, &t.name);
            if matches!(ty, Self::Custom(..)) {
                result.push(ty);
            }
        }
        let term = filter.trim().to_lowercase();
        if !term.is_empty() {
            let rank = |ty: &Self| {
                let name = ty.label().to_lowercase();
                let aliases = ty.aliases();
                if name == term || aliases.contains(&term.as_str()) {
                    0
                } else if name.starts_with(&term)
                    || matches!(ty,Self::Custom(_,n) if n.to_lowercase().starts_with(&term))
                {
                    1
                } else if name.contains(&term) || aliases.iter().any(|a| a.contains(&term)) {
                    2
                } else {
                    3
                }
            };
            result.retain(|ty| rank(ty) < 3);
            result.sort_by_cached_key(rank);
        }
        result
    }

    pub(crate) fn picker(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        width: f32,
        allow_serial: bool,
    ) -> bool {
        self.select(ui, catalog, width, allow_serial, &[])
    }

    pub(crate) fn picker_extra(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        width: f32,
        extras: &[&'static str],
    ) -> bool {
        self.select(ui, catalog, width, false, extras)
    }

    fn select(
        &mut self,
        ui: &mut Ui,
        catalog: &Catalog,
        width: f32,
        serial: bool,
        extras: &[&'static str],
    ) -> bool {
        let key = ui.make_persistent_id("type-filter");
        let label = self.label();
        let response = ComboBox::from_id_salt("type")
            .width(width)
            .height(320.)
            .truncate()
            .selected_text(&label)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show_ui(ui, |ui| {
                // The combo box supplies the trigger width. Widen only compact grid cells.
                ui.set_min_width(246.);
                ui.spacing_mut().item_spacing.y = 3.;
                let previous = ui.data(|d| d.get_temp::<String>(key));
                let first = previous.is_none();
                let mut search = previous.unwrap_or_default();
                let input = ui.add(
                    TextEdit::singleline(&mut search)
                        .hint_text("Buscar tipo ou apelido…")
                        .desired_width(f32::INFINITY),
                );
                if first {
                    input.request_focus();
                }
                let enter = ui.input(|i| i.key_pressed(Key::Enter));
                let choices = Self::options(catalog, serial, extras, &search);
                ui.data_mut(|d| d.insert_temp(key, search));
                if choices.is_empty() {
                    ui.weak("Nenhum tipo encontrado");
                    return false;
                }
                let mut chosen = false;
                let mut list = ScrollArea::vertical()
                    .max_height(257.)
                    .auto_shrink([false, true]);
                if input.changed() || first {
                    list = list.vertical_scroll_offset(0.);
                }
                list.show(ui, |ui| {
                    for (i, ty) in choices.into_iter().enumerate() {
                        let label = ty.label();
                        let aliases = ty.aliases();
                        let text = if aliases.is_empty() {
                            label.clone()
                        } else {
                            format!("{}  ·  {}", label, aliases[0])
                        };
                        let item = ui.add(
                            egui::Button::selectable(*self == ty, &text)
                                .truncate()
                                .min_size(egui::vec2(ui.available_width(), 22.)),
                        );
                        if item.clicked() || (enter && i == 0) {
                            *self = ty;
                            chosen = true;
                            ui.close();
                            break;
                        }
                        if item.hovered()
                            && (aliases.len() > 1 || label_overflows(ui, &item, &text, 0.))
                        {
                            item.on_hover_text(if aliases.is_empty() {
                                label
                            } else {
                                format!("{}  ·  {}", label, aliases.join(", "))
                            });
                        }
                    }
                });
                chosen
            });
        if response.inner.is_none() || response.inner == Some(true) {
            ui.data_mut(|d| d.remove::<String>(key));
        }
        let button = response.response;
        let opened = button.clicked();
        if response.inner.is_none()
            && button.hovered()
            && label_overflows(
                ui,
                &button,
                &label,
                ui.spacing().icon_width + ui.spacing().item_spacing.x,
            )
        {
            button.on_hover_text(label);
        }
        opened || response.inner == Some(true)
    }
}

fn label_overflows(ui: &Ui, response: &egui::Response, text: &str, reserved_width: f32) -> bool {
    let width = ui
        .painter()
        .layout_no_wrap(
            text.to_owned(),
            egui::TextStyle::Button.resolve(ui.style()),
            egui::Color32::PLACEHOLDER,
        )
        .size()
        .x;
    width + reserved_width + 2. * ui.spacing().button_padding.x > response.rect.width()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_options_use_the_popup_width() {
        use egui::{Context, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

        for width in [160., 440.] {
            let ctx = Context::default();
            theme::install(&ctx);
            let catalog = Catalog::default();
            let mut selected = DataType::Builtin("text");
            let mut render = |events| {
                ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(650., 550.))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        selected.picker(ui, &catalog, width, true);
                    },
                )
            };

            let output = render(vec![]);
            let label = output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "text" => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                _ => None,
            });
            output.drop_without_applying_deltas();
            let label = label.expect("type picker trigger");
            let pos = label.center();
            let mut click = vec![Event::PointerMoved(pos)];
            click.extend([true, false].map(|pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }));
            render(click).drop_without_applying_deltas();

            let output = render(vec![]);
            let option_clip = output.shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "text  ·  texto" => {
                    Some(shape.clip_rect)
                }
                _ => None,
            });
            output.drop_without_applying_deltas();

            let right = option_clip.expect("first visible type").right();
            assert!(
                right > label.left() + width.max(246.) - 30.,
                "type list stops at {right} for a trigger of width {width} with its label at {label:?}"
            );
        }
    }

    #[test]
    #[ignore = "Requires a disposable loopback PostgreSQL instance"]
    fn all_selectable_types_and_supported_arrays_can_be_created() {
        crate::designer::test_db::run_with_catalog(|exec, load| {
            exec(
                r#"CREATE SCHEMA type_picker;
                CREATE TYPE type_picker."Situação" AS ENUM ('Ativo', 'Em espera');
                CREATE DOMAIN type_picker.codigo AS int CHECK (VALUE > 0);
                CREATE TYPE type_picker.ponto AS (x int, y int);
                CREATE TYPE type_picker.periodo AS RANGE (subtype = date)"#,
            );
            let catalog = load();
            let types = DataType::options(&catalog, true, &[], "");
            assert!(types.len() >= 50);
            assert_eq!(
                DataType::options(&catalog, false, &[], "type_picker.").len(),
                if catalog.server_version_num >= 140000 {
                    5
                } else {
                    4
                }
            );
            let mut columns = vec![];
            for (i, ty) in types.iter().enumerate() {
                let sql = ty.sql().unwrap();
                columns.push(format!("c{i} {sql}"));
                if ty.supports_array(&catalog) {
                    columns.push(format!("a{i} {sql}[]"));
                }
            }
            exec(&format!(
                "CREATE TABLE type_picker.all_types({})",
                columns.join(", ")
            ));
            let q = exec(
                "SELECT count(*) FROM pg_catalog.pg_attribute WHERE attrelid='type_picker.all_types'::regclass AND attnum>0",
            );
            assert_eq!(q.sets[0].rows[0][0], Some(columns.len().to_string()));
        });
    }

    #[test]
    fn lookup_prioritizes_exact_sql_aliases_and_separates_serial_from_stored_types() {
        let catalog = Catalog::default();
        for (filter, sql) in [
            ("INT8", "bigint"),
            ("int", "integer"),
            ("timestamp with time zone", "timestamptz"),
            ("decimal", "numeric"),
            ("bool", "boolean"),
            ("serial8", "bigserial"),
            ("bit varying", "varbit"),
        ] {
            assert_eq!(
                DataType::options(&catalog, true, &[], filter)[0].builtin(),
                sql
            );
        }
        assert!(DataType::options(&catalog, false, &[], "serial").is_empty());
        assert_eq!(
            DataType::from_catalog("pg_catalog", "char").sql().unwrap(),
            r#""pg_catalog"."char""#
        );
        assert_eq!(
            DataType::from_catalog("pg_catalog", "bpchar").builtin(),
            "char"
        );
        assert_eq!(
            DataType::from_catalog("s", "foo.bar").sql().unwrap(),
            r#""s"."foo.bar""#
        );
    }
}

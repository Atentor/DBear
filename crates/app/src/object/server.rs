//! Only the inspector's own projection can be filtered. SQL editor text is never rewritten.
use super::{ObjectSpec, ObjectState, Page, ResultSet, Task, Ui};
use crate::model::admin::{ident, literal};
use database::Engine;
use egui::ComboBox;
use theme::Icon;
use ui::{Kind, action};

const OPS: [&str; 9] = [
    "=",
    "<>",
    "<",
    "<=",
    ">",
    ">=",
    "LIKE",
    "IS NULL",
    "IS NOT NULL",
];
#[derive(Default, Clone)]
struct Criteria {
    filters: Vec<(String, usize, String)>,
    order: Vec<(String, bool)>,
}
#[derive(Default)]
pub(super) struct Server {
    draft: Criteria,
    applied: Criteria,
    // An anchor is valid only for the immediately following page of the same projection.
    anchor: Option<(usize, Vec<(String, String)>)>,
    column: usize,
    operation: usize,
    input: String,
    full: bool,
    expanded: bool,
}
impl ObjectState {
    pub(crate) fn data_sql(&self, page: Option<(usize, usize)>) -> String {
        self.server.sql(&self.spec, page)
    }
}

fn number(ty: &str) -> bool {
    matches!(
        ty.split('(')
            .next()
            .unwrap_or("")
            .to_ascii_uppercase()
            .as_str(),
        "NUMBER"
            | "SMALLINT"
            | "INTEGER"
            | "INT"
            | "BIGINT"
            | "INT2"
            | "INT4"
            | "INT8"
            | "NUMERIC"
            | "DECIMAL"
            | "OID"
    )
}
fn quoted(engine: Engine, name: &str) -> String {
    if engine == Engine::SqlServer {
        database::mssql_sql::quote_ident(name)
    } else if engine == Engine::MySql {
        database::mysql_sql::quote_ident(name)
    } else {
        ident(name)
    }
}

fn value_sql(engine: Engine, value: &str) -> String {
    if engine == Engine::SqlServer {
        database::mssql_sql::literal(value)
    } else if engine == Engine::MySql {
        database::mysql_sql::literal(value)
    } else {
        literal(value, engine == Engine::PostgreSql)
    }
}

fn numeric_value(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    !s.is_empty()
        && s.split('.').count() <= 2
        && s.split('.')
            .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl Server {
    pub(super) fn invalidate_anchor(&mut self) {
        self.anchor = None;
    }
    pub(super) fn active(&self) -> bool {
        !self.applied.filters.is_empty() || !self.applied.order.is_empty() || self.anchor.is_some()
    }
    pub(super) fn capture(&mut self, spec: &ObjectSpec, set: &ResultSet, offset: usize) {
        self.anchor = None;
        if !self.applied.order.is_empty() {
            return;
        }
        if spec.data_keys.is_empty() || spec.data_keys.len() > 8 {
            return;
        }
        let Some(last) = set.rows.last() else { return };
        let mut cursor = Vec::new();
        for key in &spec.data_keys {
            let Some(i) = set.columns.iter().position(|name| name == key) else {
                return;
            };
            let Some(value) = last.get(i).and_then(Option::as_deref) else {
                return;
            };
            let Some(ty) = set.column_types.get(i) else {
                return;
            };
            if value.len() > 256 || value.contains('\0') {
                return;
            }
            let sql = if number(ty) && numeric_value(value) {
                value.to_owned()
            } else if matches!(
                ty.split('(')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_uppercase()
                    .as_str(),
                "UUID"
                    | "VARCHAR"
                    | "NVARCHAR"
                    | "UNIQUEIDENTIFIER"
                    | "VARCHAR2"
                    | "TEXT"
                    | "CHARACTER VARYING"
            ) {
                value_sql(spec.engine(), value)
            } else {
                return;
            };
            cursor.push((key.clone(), sql));
        }
        self.anchor = Some((offset, cursor));
    }
    fn sql(&self, spec: &ObjectSpec, page: Option<(usize, usize)>) -> String {
        if !self.active() {
            return spec.data_sql(page);
        }
        let pg = spec.engine() == Engine::PostgreSql;
        let ident = |name: &str| quoted(spec.engine(), name);
        let keys = spec.data_keys.iter().map(|k| ident(k)).collect::<Vec<_>>();
        let base = spec.data.as_deref().expect("inspector data");
        let mut sql = if spec.engine() == Engine::SqlServer && keys.is_empty() {
            base.strip_suffix("\nORDER BY (SELECT NULL)")
                .unwrap_or(base)
                .to_owned()
        } else if keys.is_empty() {
            base.to_owned()
        } else {
            base.strip_suffix(&format!("\nORDER BY {}", keys.join(", ")))
                .expect("generated relation order")
                .to_owned()
        };
        let mut predicates = self
            .applied
            .filters
            .iter()
            .map(|(col, op, val)| {
                let name = ident(col);
                let op = OPS[*op];
                if op.starts_with("IS ") {
                    format!("{name} {op}")
                } else {
                    format!("{name} {op} {}", value_sql(spec.engine(), val))
                }
            })
            .collect::<Vec<_>>();
        let mut window = page;
        if let Some((limit, start)) = page
            && start > 0
            && let Some((next, columns)) = &self.anchor
            && *next == start
            && columns
                .iter()
                .map(|(name, _)| name)
                .eq(spec.data_keys.iter())
            && self.applied.order.is_empty()
        {
            // A lexicographic predicate works on both engines, including Oracle 11g.
            let mut equal = Vec::new();
            let mut alternatives = Vec::new();
            for (key, value) in columns {
                let name = ident(key);
                let mut branch = equal.clone();
                branch.push(format!("{name} > {value}"));
                alternatives.push(branch.join(" AND "));
                equal.push(format!("{name} = {value}"));
            }
            predicates.push(if alternatives.len() == 1 {
                alternatives.pop().unwrap()
            } else {
                format!("({})", alternatives.join(" OR "))
            });
            window = Some((limit, 0));
        }
        if !predicates.is_empty() {
            sql.push_str(&format!("\nWHERE {}", predicates.join(" AND ")))
        }
        let mut order = self
            .applied
            .order
            .iter()
            .map(|(k, desc)| format!("{} {}", ident(k), if *desc { "DESC" } else { "ASC" }))
            .collect::<Vec<_>>();
        for key in &spec.data_keys {
            if !self.applied.order.iter().any(|(c, _)| c == key) {
                order.push(ident(key))
            }
        }
        if !order.is_empty() {
            sql.push_str(&format!("\nORDER BY {}", order.join(", ")))
        } else if spec.engine() == Engine::SqlServer {
            sql.push_str("\nORDER BY (SELECT NULL)")
        }
        match window {
            Some((limit, offset)) => {
                spec.engine()
                    .page_sql_for(&sql, limit, offset, spec.oracle_legacy())
            }
            None if pg => format!("{sql};"),
            None => sql,
        }
    }
    fn analysis_source(&self, spec: &ObjectSpec) -> String {
        let mut sql = self.sql(spec, (!self.full).then_some((1000, 0)));
        // SQL Server requires OFFSET when a derived table includes ORDER BY.
        if self.full && spec.engine() == Engine::SqlServer {
            sql.push_str("\nOFFSET 0 ROWS");
        }
        sql
    }
    fn profile(&self, spec: &ObjectSpec, column: &str, data_type: &str, group: bool) -> String {
        let mut col = quoted(spec.engine(), column);
        let mut count = "COUNT";
        if spec.engine() == Engine::SqlServer {
            count = "COUNT_BIG";
            // SQL Server cannot aggregate a bit with MIN/MAX and does not
            // support GROUP BY or DISTINCT over XML and legacy LOB types.
            let ty = match data_type.to_ascii_lowercase().as_str() {
                "bit" | "bitn" => Some("tinyint"),
                "text" | "ntext" | "xml" | "json" => Some("nvarchar(max)"),
                "image" => Some("varbinary(max)"),
                _ => None,
            };
            if let Some(ty) = ty {
                col = format!("CONVERT({ty},{col})");
            }
        }
        let base = self.analysis_source(spec);
        let base = base.trim_end_matches(';');
        if group {
            format!(
                "SELECT {col}, {count}(*) AS occurrences\nFROM (\n{base}\n) src\nGROUP BY {col}\nORDER BY {count}(*) DESC"
            )
        } else {
            format!(
                "SELECT {count}(*) AS total, {count}(*) - {count}({col}) AS nulls_count,\n       {count}(DISTINCT {col}) AS distinct_count,\n       {count}({col}) - {count}(DISTINCT {col}) AS repeated_count,\n       MIN({col}) AS min_value, MAX({col}) AS max_value\nFROM (\n{base}\n) src"
            )
        }
    }
    pub(super) fn toggle(&mut self, ui: &mut Ui, narrow: bool) {
        let label = "Servidor · filtro e análise";
        let response = action(
            ui,
            Icon::ListFilter,
            if narrow { "" } else { label },
            if self.expanded {
                Kind::Selected
            } else {
                Kind::Plain
            },
        );
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, self.expanded, label)
        });
        if response.on_hover_text(label).clicked() {
            self.expanded = !self.expanded;
        }
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut Ui,
        spec: &ObjectSpec,
        set: &ResultSet,
        enabled: bool,
    ) -> Option<Task> {
        if set.columns.is_empty() {
            return None;
        }
        let p = ui::palette(ui);
        let has_applied = !self.applied.filters.is_empty() || !self.applied.order.is_empty();
        let applied = has_applied.then(|| {
            format!(
                "Aplicado · Filtros ({}) · Ordenações ({})",
                self.applied.filters.len(),
                self.applied.order.len()
            )
        });
        if !self.expanded {
            if let Some(applied) = applied {
                egui::Frame::NONE
                    .inner_margin(egui::Margin::symmetric(12, 4))
                    .show(ui, |ui| ui.colored_label(p.accent, applied));
            }
            return None;
        }
        self.column = self.column.min(set.columns.len() - 1);
        let panel = egui::Frame::NONE
            .fill(p.surface)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = egui::vec2(8., 5.);
                ui.spacing_mut().interact_size.y = 26.;

                let query_task = self.query_controls(ui, set, enabled, applied.as_deref());
                ui.separator();
                let analysis_task = self.analysis_controls(ui, spec, set);
                analysis_task.or(query_task)
            });
        ui::hline(ui, panel.response.rect);
        panel.inner
    }

    fn query_controls(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        enabled: bool,
        applied: Option<&str>,
    ) -> Option<Task> {
        let mut task = None;
        let width = ui.available_width();
        let wide = width >= 1080.;
        let compact = width < 800.;
        let fits_filter_row = width >= 485.;
        let (column_width, value_width) = if !fits_filter_row {
            (94., 76.)
        } else if compact {
            (112., 110.)
        } else {
            (146., 156.)
        };
        ui.horizontal_wrapped(|ui| {
            section_label(ui, "Filtro");
            ComboBox::from_id_salt("server-col")
                .width(column_width)
                .truncate()
                .selected_text(&set.columns[self.column])
                .show_ui(ui, |ui| {
                    for (i, c) in set.columns.iter().enumerate() {
                        ui.selectable_value(&mut self.column, i, c);
                    }
                })
                .response
                .on_hover_text(&set.columns[self.column]);
            let col = &set.columns[self.column];
            let ty = set.column_types.get(self.column).map_or("", String::as_str);
            ComboBox::from_id_salt("server-op")
                .width(88.)
                .selected_text(OPS[self.operation])
                .show_ui(ui, |ui| {
                    for (i, op) in OPS.iter().enumerate() {
                        ui.selectable_value(&mut self.operation, i, *op);
                    }
                })
                .response
                .on_hover_text("Operador do filtro");
            let needs_value = self.operation < 7;
            let mut empty = "";
            let value: &mut dyn egui::TextBuffer = if needs_value {
                &mut self.input
            } else {
                &mut empty
            };
            ui.add_enabled(
                needs_value,
                egui::TextEdit::singleline(value)
                    .desired_width(value_width)
                    .hint_text(if needs_value { "Valor" } else { "Sem valor" })
                    .align(egui::Align2::LEFT_CENTER),
            )
            .on_hover_text(ty);
            let valid = !needs_value
                || (!self.input.contains('\0') && (!number(ty) || numeric_value(&self.input)));
            if !fits_filter_row {
                ui.end_row();
            }
            if ui
                .add_enabled_ui(valid, |ui| action(ui, Icon::Plus, "Adicionar", Kind::Plain))
                .inner
                .on_hover_text("Adicionar filtro")
                .on_disabled_hover_text("Informe um número com ponto decimal.")
                .clicked()
            {
                self.draft.filters.push((
                    col.clone(),
                    self.operation,
                    std::mem::take(&mut self.input),
                ));
            }
            if compact && fits_filter_row {
                ui.end_row();
            }
            ui.horizontal(|ui| {
                if !compact || !fits_filter_row {
                    ui::spacer(ui);
                }
                ui.weak("Ordenar");
                for (icon, label, desc) in [
                    (Icon::ArrowUp, "ASC", false),
                    (Icon::ArrowDown, "DESC", true),
                ] {
                    if action(ui, icon, label, Kind::Plain).clicked() {
                        self.draft.order.retain(|(k, _)| k != col);
                        self.draft.order.push((col.clone(), desc));
                    }
                }
            });
            if wide || (compact && fits_filter_row) {
                ui::spacer(ui);
            } else {
                ui.end_row();
            }
            if ui
                .add_enabled_ui(enabled, |ui| {
                    action(ui, Icon::Check, "Aplicar no servidor", Kind::Primary)
                })
                .inner
                .clicked()
            {
                self.applied = self.draft.clone();
                self.anchor = None;
                task = Some(Task::Load(Page::Data(0)));
            }
            if ui
                .add_enabled_ui(enabled, |ui| {
                    action(ui, Icon::RotateCcw, "Limpar", Kind::Plain)
                })
                .inner
                .clicked()
            {
                *self = Self::default();
                task = Some(Task::Load(Page::Data(0)));
            }
        });
        if applied.is_some() || !self.draft.filters.is_empty() || !self.draft.order.is_empty() {
            self.criteria(ui, applied);
        }
        task
    }

    fn criteria(&mut self, ui: &mut Ui, applied: Option<&str>) {
        let has_draft = !self.draft.filters.is_empty() || !self.draft.order.is_empty();
        let compact = ui.available_width() < 440.;
        ui.horizontal_wrapped(|ui| {
            if has_draft {
                ui.weak("Critérios");
            }
            let mut idx = 0;
            self.draft.filters.retain(|(col, op, v)| {
                idx += 1;
                ui.push_id(("filter", idx), |ui| {
                    let label = if *op >= 7 {
                        format!("{col} {}", OPS[*op])
                    } else {
                        format!("{col} {} {v}", OPS[*op])
                    };
                    criterion(ui, &label)
                })
                .inner
            });
            self.draft.order.retain(|(col, desc)| {
                criterion(ui, &format!("{col} {}", if *desc { "DESC" } else { "ASC" }))
            });
            if let Some(applied) = applied {
                if compact && has_draft {
                    ui.end_row();
                }
                ui.colored_label(ui::palette(ui).muted, applied);
            }
        });
    }

    fn analysis_controls(
        &mut self,
        ui: &mut Ui,
        spec: &ObjectSpec,
        set: &ResultSet,
    ) -> Option<Task> {
        let mut task = None;
        let col = &set.columns[self.column];
        let p = ui::palette(ui);
        let width = ui.available_width();
        ui.horizontal_wrapped(|ui| {
            section_label(ui, "Análise")
                .on_hover_text("Gera SQL para a coluna selecionada sobre o filtro aplicado.");
            for (icon, label, group) in [
                (Icon::Table2, "Perfil", false),
                (Icon::ChartColumn, "Distribuição", true),
            ] {
                if action(ui, icon, label, Kind::Plain).clicked() {
                    let ty=set.column_types.get(self.column).map_or("",String::as_str);
                    task = Some(Task::SectionQuery(self.profile(spec, col,ty, group)));
                }
            }
            if let Some(key) = set.column_keys.get(self.column) {
                for fk in &key.references {
                    if ui.add(egui::Button::new(format!("Órfãos · {}", fk.table)).truncate())
                        .on_hover_text("Verifica esta coluna isoladamente. Para uma FK composta inclua as demais colunas.")
                        .clicked()
                    {
                        let base = self.analysis_source(spec);
                        let ident=|name:&str|quoted(spec.engine(),name);
                        let name = ident(col);
                        task = Some(Task::SectionQuery(format!(
                            "SELECT s.* FROM (\n{}\n) s\nWHERE s.{name} IS NOT NULL AND NOT EXISTS (\n SELECT 1 FROM {}.{} p WHERE p.{} = s.{name}\n)",
                            base.trim_end_matches(';'), ident(&fk.schema), ident(&fk.table), ident(&fk.column)
                        )));
                    }
                }
            }
            if width >= 410. {
                ui::spacer(ui);
            } else {
                ui.end_row();
            }
            ui.checkbox(&mut self.full, "Leitura completa").on_hover_text(
                "Desmarcado usa as primeiras 1.000 linhas. A ordenação ainda pode varrer a tabela.",
            );
            if width < 720. || (self.full && width < 930.) {
                ui.end_row();
            } else {
                ui::spacer(ui);
            }
            if self.full {
                ui.colored_label(p.warning, "Pode ler e ordenar toda a tabela.");
                if width < 505. {
                    ui.end_row();
                }
            }
            ui.weak(if spec.data_keys.is_empty() {
                "Sem chave primária · ordem instável"
            } else if self.anchor.is_some() {
                "Avanço por chave primária"
            } else {
                "Paginação por posição · desempate pela chave"
            });
        });
        task
    }
}

fn criterion(ui: &mut Ui, label: &str) -> bool {
    let p = ui::palette(ui);
    let text = egui::RichText::new(format!("{label}  ×")).color(p.accent);
    !ui.add(egui::Button::new(text).fill(p.tint).truncate())
        .on_hover_text(format!("Remover {label}"))
        .clicked()
}

fn section_label(ui: &mut Ui, label: &str) -> egui::Response {
    ui.allocate_ui_with_layout(
        egui::vec2(52., 26.),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(52.);
            ui.strong(label)
        },
    )
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sql_server_profile_uses_aggregate_types_and_one_offset() {
        let mut catalog = super::super::tests::tables();
        catalog.engine = Engine::SqlServer;
        let spec = ObjectSpec::relation(&catalog, 10).unwrap();
        let mut server = Server::default();
        let sql = server.profile(&spec, "is]active", "bit", false);
        assert!(sql.contains("COUNT_BIG(DISTINCT CONVERT(tinyint,[is]]active]))"));
        assert!(sql.contains("MIN(CONVERT(tinyint,[is]]active]))"));
        assert_eq!(sql.matches("OFFSET").count(), 1);
        server.full = true;
        let sql = server.profile(&spec, "xml", "xml", true);
        assert!(sql.contains("GROUP BY CONVERT(nvarchar(max),[xml])"));
        assert!(sql.contains("ORDER BY (SELECT NULL)\nOFFSET 0 ROWS\n) src"));
    }
    #[test]
    fn composite_anchor_keeps_text_keys_escaped() {
        let mut spec = ObjectSpec::relation(&super::super::tests::tables(), 10).unwrap();
        spec.data_keys = vec!["id".into(), "code".into()];
        spec.data
            .as_mut()
            .unwrap()
            .push_str("\nORDER BY \"id\", \"code\"");
        let set = ResultSet {
            columns: spec.data_keys.clone(),
            column_types: vec!["int4".into(), "text".into()],
            rows: vec![vec![Some("99".into()), Some("d'água".into())]],
            ..Default::default()
        };
        let mut s = Server::default();
        s.capture(&spec, &set, 200);
        assert!(
            s.sql(&spec, Some((201, 200)))
                .contains("(\"id\" > 99 OR \"id\" = 99 AND \"code\" > 'd''água')")
        );
        assert!(!s.sql(&spec, Some((201, 400))).contains("d''água"));
    }
    #[test]
    fn numeric_anchors_are_plain_decimals() {
        for n in ["-12.01", "0", "22"] {
            assert!(numeric_value(n))
        }
        for n in ["0;select", "1e8", "-", "3..2", "1,0", "NaN"] {
            assert!(!numeric_value(n))
        }
    }
    #[test]
    fn generated_filters_do_not_change_literal_content_or_export_the_page_anchor() {
        let mut spec = ObjectSpec::relation(&super::super::tests::tables(), 10).unwrap();
        spec.data_keys.push("id".into());
        spec.data.as_mut().unwrap().push_str("\nORDER BY \"id\"");
        let mut server = Server::default();
        server
            .applied
            .filters
            .push(("a\"b".into(), 0, "x' OR 1=1 --".into()));
        server.anchor = Some((200, vec![("id".into(), "301".into())]));
        let q = server.sql(&spec, Some((201, 200)));
        assert!(q.contains("\"a\"\"b\" = 'x'' OR 1=1 --' AND \"id\" > 301\nORDER BY \"id\"\nLIMIT 201 OFFSET 0;"),"{q}");
        assert!(!server.sql(&spec, None).contains("> 301"));
        assert!(
            server
                .profile(&spec, "id", "", false)
                .contains("LIMIT 1000 OFFSET 0\n) src")
        );
    }
}

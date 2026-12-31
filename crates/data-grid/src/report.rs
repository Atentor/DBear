//! Local filters for read-only reports. All row actions resolve the same
//! physical index as selection, copy and export.
use super::*;
use egui::{ComboBox, TextEdit};
use std::{cmp::Ordering, collections::BTreeSet};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Op {
    #[default]
    Contains,
    Equal,
    Exact,
    Different,
    Starts,
    AtLeast,
    AtMost,
    Null,
    NotNull,
    // A bookmark cannot keep a masked value. Require an explicit new
    // filter or clear action instead of restoring an unrestricted report.
    Protected,
}

impl Op {
    fn label(self) -> &'static str {
        match self {
            Self::Contains => "Contém",
            Self::Equal => "Igual",
            Self::Exact => "Igual (Aa)",
            Self::Different => "Diferente",
            Self::Starts => "Começa com",
            Self::AtLeast => "Maior ou igual",
            Self::AtMost => "Menor ou igual",
            Self::Null => "NULL",
            Self::NotNull => "Não NULL",
            Self::Protected => "Protegido",
        }
    }
    fn needs_value(self) -> bool {
        !matches!(self, Self::Null | Self::NotNull | Self::Protected)
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Input {
    column: Option<usize>,
    value: String,
    op: Op,
}

impl Input {
    fn active(&self) -> bool {
        !self.value.is_empty() || !self.op.needs_value() || self.op == Op::Exact
    }

    fn masked(&self, masks: &BTreeSet<usize>) -> bool {
        self.op == Op::Protected || self.column.is_some_and(|c| masks.contains(&c))
    }

    fn redact(&mut self, masks: &BTreeSet<usize>) {
        if self.active() && self.op.needs_value() && self.masked(masks) {
            self.value = String::new();
            self.op = Op::Protected;
        }
    }
}

/// For navigation within one projection. No row data, selection or cursor
/// is retained. Restore only after the caller has verified the same columns.
#[derive(Clone, Default)]
pub struct ReportViewState {
    input: Input,
    sorting: Option<(usize, Direction)>,
    masks: BTreeSet<usize>,
}

impl ReportViewState {
    pub fn with_masks_from(&mut self, latest: &Self) {
        self.masks.clone_from(&latest.masks);
        self.input.redact(&self.masks);
    }
}

#[derive(Default)]
pub(super) struct FilterBar {
    input: Input,
    pub criterion: Option<Criterion>,
    pub pending: bool,
    pub reset_scroll: bool,
    pub saved: Option<selection::SavedSelection>,
    pub select_after_scan: Option<usize>,
    pub scroll_selected: bool,
    pub search_initialized: bool,
    open_columns: Vec<usize>,
    pub(super) in_report: bool,
}

#[derive(Clone)]
pub(super) struct Criterion {
    column: Option<usize>,
    needle: String,
    op: Op,
    numeric: Option<bool>,
}

impl Criterion {
    pub fn matches(&self, row: &[Option<String>], scratch: &mut String) -> bool {
        if let Some(c) = self.column {
            return row.get(c).is_some_and(|v| self.cell(v.as_deref(), scratch));
        }
        row.iter().any(|v| self.cell(v.as_deref(), scratch))
    }

    fn cell(&self, cell: Option<&str>, scratch: &mut String) -> bool {
        match self.op {
            Op::Null => return cell.is_none(),
            Op::NotNull => return cell.is_some(),
            Op::Protected => return false,
            Op::Exact => return cell == Some(&self.needle),
            _ => {}
        }
        let Some(text) = cell else { return false };
        let compare = |ord: Ordering| {
            if self.op == Op::AtLeast {
                ord.is_ge()
            } else {
                ord.is_le()
            }
        };
        if matches!(self.op, Op::AtLeast | Op::AtMost) && self.numeric != Some(false) {
            if let (Some(left), Some(right)) = (numeric::parse(text), numeric::parse(&self.needle))
            {
                return compare(left.cmp(&right));
            }
            if self.numeric == Some(true) {
                return false;
            }
        }
        scratch.clear();
        if text.is_ascii() {
            scratch.push_str(text);
            scratch.make_ascii_lowercase();
        } else {
            *scratch = text.to_lowercase();
        }
        match self.op {
            Op::Contains => scratch.contains(&self.needle),
            Op::Starts => scratch.starts_with(&self.needle),
            Op::Equal => *scratch == self.needle,
            Op::Different => *scratch != self.needle,
            Op::AtLeast | Op::AtMost => compare(scratch.as_str().cmp(&self.needle)),
            _ => unreachable!(),
        }
    }
}

impl DataGrid {
    pub fn report_view(&self) -> ReportViewState {
        let mut input = self
            .report
            .as_ref()
            .map(|r| r.input.clone())
            .unwrap_or_default();
        input.redact(&self.masked);
        ReportViewState {
            input,
            sorting: self.sorting,
            masks: self.masked.clone(),
        }
    }

    /// The next report_filter or show_report applies the view to the result.
    pub fn restore_report_view(&mut self, mut view: ReportViewState) {
        view.input.redact(&view.masks);
        self.sorting = view.sorting;
        self.masked = view.masks;
        self.search.clear();
        self.exact = None;
        self.report = Some(Box::new(FilterBar {
            input: view.input,
            pending: true,
            ..Default::default()
        }));
    }

    pub fn is_masked(&self, col: usize) -> bool {
        self.masked.contains(&col)
    }

    pub fn visible_count(&self) -> usize {
        self.order.len()
    }

    /// Export, maintenance and row actions need a complete order, including
    /// any shortcut filter waiting for its first render.
    pub fn report_ready(&self) -> bool {
        self.ordering.is_none()
            && self.deferred_order.is_none()
            && !self.same_projection
            && !self.report.as_ref().is_some_and(|bar| bar.pending)
    }

    pub fn report_status(&mut self, ui: &mut Ui) {
        let Some(status) = &self.status else { return };
        let p = Palette::for_ui(ui);
        let (message, icon, color) = match status {
            Ok(text) => (text, Icon::CircleCheck, p.accent),
            Err(text) => (text, Icon::TriangleAlert, p.danger),
        };
        let dismissed = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.;
                ui.label(theme::icon(icon, 15., color));
                let title = message.lines().next().unwrap_or_default();
                ui.add_sized(
                    [(ui.available_width() - 34.).max(20.), 21.],
                    Label::new(RichText::new(title).size(13.).color(color))
                        .truncate()
                        .halign(egui::Align::Min),
                )
                .on_hover_text(message);
                ui::tool(ui, Icon::X, "Fechar mensagem")
            })
            .inner;
        if dismissed {
            self.status = None;
        }
    }

    pub fn has_report_filter(&self) -> bool {
        self.report.as_ref().is_some_and(|bar| bar.input.active())
    }

    /// A physical result index is independent of local ordering and filtering.
    /// A pending background sort queues the request and returns false until
    /// the row can be resolved against the final set of visible rows.
    pub fn select_report_row(&mut self, row: usize) -> bool {
        if self.widths.is_empty() || self.report.as_ref().is_some_and(|bar| bar.pending) {
            return false;
        }
        if self.ordering.is_some() {
            if let Some(bar) = &mut self.report {
                bar.select_after_scan = (row < self.row_count).then_some(row);
            }
            return false;
        }
        let display = self.order.iter().position(|i| i == row);
        let Some(display) = display else { return false };
        self.select((display, 0), false);
        // Restoring a navigation bookmark must not move keyboard focus away
        // from the search box, including after an asynchronous sort.
        self.report
            .get_or_insert_with(Default::default)
            .scroll_selected = true;
        true
    }

    /// Exact links distinguish quoted SQL identifiers by case. Passing an
    /// empty value removes the filter.
    pub fn set_report_filter(&mut self, column: Option<usize>, value: &str, exact: bool) {
        let input = if value.is_empty() {
            Input::default()
        } else {
            Input {
                column,
                value: value.to_owned(),
                op: if exact { Op::Exact } else { Op::Contains },
            }
        };
        let bar = self.report.get_or_insert_with(Default::default);
        if bar.input != input || self.exact.is_some() || !self.search.is_empty() {
            self.search.clear();
            self.exact = None;
            bar.input = input;
            bar.pending = true;
            bar.search_initialized = false;
        }
    }

    pub(super) fn prepare_report(&mut self, set: &ResultSet) -> bool {
        let Some(bar) = self.report.as_mut() else {
            return false;
        };
        let input = &mut bar.input;
        if input.column.is_some_and(|i| i >= set.columns.len()) {
            *input = Input {
                op: Op::Protected,
                ..Default::default()
            };
        }
        self.sorting = self.sorting.filter(|&(c, _)| c < set.columns.len());
        self.masked.retain(|&c| c < set.columns.len());
        bar.pending = false;
        bar.select_after_scan = None;
        bar.reset_scroll = true;
        bar.criterion = input.active().then(|| Criterion {
            column: input.column,
            needle: if input.op == Op::Exact {
                input.value.clone()
            } else {
                input.value.to_lowercase()
            },
            op: input.op,
            numeric: input
                .column
                .and_then(|i| set.column_types.get(i))
                .filter(|t| !t.is_empty())
                .map(|t| numeric::supported(t)),
        });
        bar.criterion.is_some()
    }

    pub(super) fn sync_report_match(&mut self, set: &ResultSet) {
        if let Some(bar) = &mut self.report {
            bar.search_initialized = false;
            bar.input = match self.exact.take() {
                None => Input::default(),
                Some((c, text)) => Input {
                    op: if text.is_none() { Op::Null } else { Op::Exact },
                    column: Some(c),
                    value: text.unwrap_or_default(),
                },
            };
            self.prepare_report(set);
        }
    }

    pub(super) fn report_open_column(&self, col: usize, value: Option<&str>) -> bool {
        self.report.as_ref().is_some_and(|r| {
            r.in_report && r.open_columns.contains(&col) && value.is_some_and(|v| !v.is_empty())
        })
    }

    pub(super) fn opens_column(&self, col: usize, value: Option<&str>) -> bool {
        match self.report.as_ref() {
            Some(r) if r.in_report => self.report_open_column(col, value),
            _ => col == 0,
        }
    }

    /// Open receives physical row and projection column indices, independent
    /// of the current sort, selection range or filter.
    pub fn show_report(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        open_columns: &[usize],
        mut open: impl FnMut(usize, usize) -> bool,
    ) {
        let bar = self.report.get_or_insert_with(Default::default);
        bar.in_report = true;
        bar.open_columns.clear();
        bar.open_columns.extend_from_slice(open_columns);
        self.show_read_only(ui, set, false, |row, col, action| {
            action == RowAction::Open && open(row, col)
        });
        if let Some(bar) = &mut self.report {
            bar.in_report = false;
        }
    }

    /// Place immediately before show_report or show_rows, in the caller's
    /// report scope. Only changed predicates rebuild the physical row order.
    pub fn report_filter(&mut self, ui: &mut Ui, set: &ResultSet) {
        let bar = self.report.get_or_insert_with(Default::default);
        if self.exact.is_some() || !self.search.is_empty() {
            if let Some((column, value)) = self.exact.take() {
                bar.input = Input {
                    column: Some(column),
                    op: if value.is_some() { Op::Exact } else { Op::Null },
                    value: value.unwrap_or_default(),
                };
            } else {
                bar.input.value = std::mem::take(&mut self.search);
            }
            bar.search_initialized = false;
            bar.pending = true;
        }
        self.prepare(set);
        let keys = shortcuts::bindings(ui.ctx());
        let can_filter = ui.is_enabled()
            && ui.memory(|m| m.top_modal_layer().is_none())
            && !egui::Popup::is_any_open(ui.ctx());
        let focus = can_filter
            && self.editor.is_none()
            && self.detail_page.is_none()
            && !self
                .report
                .as_ref()
                .is_some_and(|bar| bar.input.masked(&self.masked))
            && (self.has_focus(ui.ctx()) || ui.memory(|m| m.focused().is_none()))
            && keys.consume(ui.ctx(), Action::GridFilter);
        let id = ui.next_auto_id().with("report-filter");
        let current = self.visible_count();
        let updating = self.ordering.is_some();
        let masks = &self.masked;
        let bar = self.report.as_mut().unwrap();
        let mut changed = false;
        let mut typing = false;
        ui.push_id(id, |ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            let narrow = ui.available_width() < 620.;
            let mut controls = |ui: &mut Ui, input: &mut Input| {
                let width = if narrow {
                    (ui.available_width() - 158.).clamp(78., 280.)
                } else {
                    166.
                };
                let old = (input.column, input.op);
                let protected = input.masked(masks);
                let name = input
                    .column
                    .map_or("Todas as colunas", |c| set.columns[c].as_str());
                ui.allocate_ui(vec2(width, ui.spacing().interact_size.y), |ui| {
                    ComboBox::from_id_salt("column")
                        .selected_text(name)
                        .width(width)
                        .truncate()
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut input.column, None, "Todas as colunas");
                            for (i, label) in set.columns.iter().enumerate() {
                                ui.add_enabled_ui(!masks.contains(&i), |ui| {
                                    ui.selectable_value(&mut input.column, Some(i), label);
                                });
                            }
                        })
                        .response
                        .on_hover_text(name);
                });
                if input.column != old.0 && protected {
                    input.value = String::new();
                    input.op = Op::Contains;
                } else if input.column.is_none() && old.0.is_some() {
                    input.op = Op::Contains;
                }
                ui.add_enabled_ui(input.column.is_some() && !input.masked(masks), |ui| {
                    ComboBox::from_id_salt("operator")
                        .selected_text(input.op.label())
                        .width(142.)
                        .truncate()
                        .show_ui(ui, |ui| {
                            for op in [
                                Op::Contains,
                                Op::Equal,
                                Op::Exact,
                                Op::Different,
                                Op::Starts,
                                Op::AtLeast,
                                Op::AtMost,
                                Op::Null,
                                Op::NotNull,
                            ] {
                                ui.selectable_value(&mut input.op, op, op.label());
                            }
                        })
                        .response
                        .on_hover_text("Igual (Aa) diferencia maiúsculas e minúsculas.");
                });
                if old != (input.column, input.op) {
                    if !input.op.needs_value() {
                        input.value.clear();
                    }
                    changed = true;
                }
            };
            if narrow {
                ui.horizontal(|ui| controls(ui, &mut bar.input));
            }
            let mut clear = false;
            ui.horizontal(|ui| {
                if !narrow {
                    controls(ui, &mut bar.input);
                }
                if focus && !bar.input.op.needs_value() {
                    bar.input.op = Op::Contains;
                    typing = true;
                }
                let input = &mut bar.input;
                let width = (ui.available_width() - 166.).max(58.);
                let search_id = ui.make_persistent_id("report-search");
                if !bar.search_initialized {
                    // The widget's undo buffer outlives individual reports.
                    // Never resurrect an earlier predicate with Ctrl+Z.
                    TextEdit::store_state(ui.ctx(), search_id, Default::default());
                    bar.search_initialized = true;
                }
                let response = if input.masked(masks) {
                    let message = if input.op == Op::Protected {
                        "Filtro protegido · refaça ou limpe"
                    } else {
                        "Filtro mantido · valor oculto"
                    };
                    ui.add_sized(
                        [width, ui.spacing().interact_size.y],
                        Label::new(message).truncate().selectable(false),
                    )
                    .on_hover_text(message)
                } else {
                    ui.add_enabled(
                        input.op.needs_value(),
                        TextEdit::singleline(&mut input.value)
                            .id(search_id)
                            .hint_text("Filtrar linhas…")
                            .desired_width(width),
                    )
                    .on_hover_text(keys.tooltip(Action::GridFilter, "Filtrar linhas do relatório"))
                };
                if response.changed() {
                    if input.value.is_empty() && input.op == Op::Exact {
                        input.op = Op::Equal;
                    }
                    typing = true;
                }
                if focus {
                    response.request_focus();
                }
                let active = input.active() || input.column.is_some();
                clear = ui
                    .add_enabled(active, egui::Button::new("Limpar"))
                    .on_hover_text("Limpar o filtro e manter a ordenação")
                    .clicked()
                    || (active
                        && can_filter
                        && response.has_focus()
                        && keys.consume(ui.ctx(), Action::GridClearFilter));
                if updating {
                    ui.small("Filtrando…");
                } else {
                    ui.add(
                        Label::new(
                            RichText::new(format!("{current} / {}", set.rows.len())).small(),
                        )
                        .truncate(),
                    )
                    .on_hover_text("Linhas visíveis / linhas carregadas");
                }
            });
            if clear {
                bar.input = Input::default();
                bar.search_initialized = false;
                typing = false;
                changed = true;
            }
        });
        if changed || typing {
            self.prepare_report(set);
            if typing {
                self.search_changed(ui.ctx(), set);
            } else {
                self.reorder(set);
            }
            ui.ctx().request_repaint();
        }
    }
}

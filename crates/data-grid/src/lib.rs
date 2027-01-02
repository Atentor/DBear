//! Virtualized result viewer and pending changes for a single result set.
mod changes;
mod clipboard;
mod csv;
pub use csv::{CsvScope, ImportRows, TransferFormat, validate_import};
mod edit;
mod inspector;
mod numeric;
mod order;
mod report;
pub use report::ReportViewState;
#[cfg(test)]
mod performance;
mod selection;
mod tools;
use database::{GridTarget, ResultSet};
pub use edit::GridRequest;
use edit::{Editor, Intent};
use egui::{
    Align2, Color32, CursorIcon, Event, EventFilter, FontId, Frame, Key, Label, Painter, Rect,
    RichText, ScrollArea, Sense, StrokeKind, Ui, Vec2, pos2,
    text::{LayoutJob, TextWrapping},
    vec2,
};
use order::RowOrder;
use selection::{Axis, Selection};
use shortcuts::Action;
use theme::{Icon, Palette, grid_font, icon_font};

const ROW: f32 = 23.0;
const CELL_PADDING: i8 = 7;
const HEADER: f32 = 26.0;
const TOOLBAR_HEIGHT: f32 = 32.0;
const GUTTER: f32 = theme::NUMBER_GUTTER_MIN_WIDTH;
const PAGE_BYTES: usize = 16 * 1024;
const CELL_TEXT_SIZE: f32 = 13.0;

/// Minimum width of the row numbers shared with the script editor when stacked.
pub fn required_row_number_width(ui: &Ui, rows: usize) -> f32 {
    let font = grid_font(ui, FontId::monospace(12.0));
    row_number_width(ui, rows, &font)
}

fn row_number_width(ui: &Ui, rows: usize, font: &FontId) -> f32 {
    let digits = rows.max(1).ilog10() + 1;
    let digit_width = ui.fonts_mut(|fonts| fonts.glyph_width(font, '0'));
    (digit_width * digits as f32 + 2.0 * f32::from(CELL_PADDING))
        .ceil()
        .max(GUTTER)
}

pub struct GridFooter<'a> {
    pub leading: &'a mut dyn FnMut(&mut Ui),
    pub summary: &'a dyn Fn(&mut Ui),
    pub trailing: &'a dyn Fn(&mut Ui),
}

/// The inspector acts on a physical row, independently of the key assigned
/// to the command or a double click on the object's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    Open,
    Rename,
    Delete,
}

struct HeaderStyle {
    column_scale: f32,
    font: FontId,
    badge_font: FontId,
}

#[derive(Clone, Copy, PartialEq)]
enum Direction {
    Ascending,
    Descending,
}

enum DeferredOrder {
    Rebuild,
    AppendFrom(usize),
}

/// Keep one grid per result. Sorting changes only the display order, never the SQL.
#[derive(Default)]
pub struct DataGrid {
    row_number_width: Option<f32>,
    widths: Vec<f32>,
    edges: Vec<f32>,
    manual_report_widths: bool,
    order: RowOrder,
    ordering: Option<order::Task>,
    numeric_sort: bool,
    view_dirty: bool,
    sorting: Option<(usize, Direction)>,
    selected: Option<(usize, usize)>,
    focus_id: Option<egui::Id>,
    detail_page: Option<usize>,
    inspector: Option<Box<inspector::Inspector>>,
    editor_status: Option<Result<String, String>>,
    masked: std::collections::BTreeSet<usize>,
    selection: Selection,
    row_count: usize,
    near_end: bool,
    deferred_order: Option<DeferredOrder>,
    changes: changes::Changes,
    editor: Option<Editor>,
    intent: Option<Intent>,
    request: Option<GridRequest>,
    review_save: bool,
    search: String,
    exact: Option<(usize, Option<String>)>,
    report: Option<Box<report::FilterBar>>,
    same_projection: bool,
    reveal: bool,
    status: Option<Result<String, String>>,
    uncertain: bool,
}

impl DataGrid {
    /// A refresh of the same projection invalidates row selection, but not the
    /// user's explicit decision to hide columns on copy.
    pub fn refresh_same_columns(&mut self) {
        let mut report = self.report.take();
        if let Some(bar) = &mut report {
            bar.saved = None;
            bar.scroll_selected = false;
        }
        *self = Self {
            masked: std::mem::take(&mut self.masked),
            sorting: self.sorting,
            search: std::mem::take(&mut self.search),
            exact: self.exact.take(),
            row_number_width: self.row_number_width,
            widths: std::mem::take(&mut self.widths),
            edges: std::mem::take(&mut self.edges),
            manual_report_widths: self.manual_report_widths,
            report,
            same_projection: true,
            ..Self::default()
        };
    }

    pub fn masked_count(&self) -> usize {
        self.masked.len()
    }

    /// Masks belong to one result, including subsequent pages. Always apply
    /// them by column index. SQL result labels need not be unique.
    fn shared<'a>(&self, col: usize, value: Option<&'a str>) -> Option<&'a str> {
        if self.masked.contains(&col) {
            value.map(|_| "****")
        } else {
            value
        }
    }

    pub fn mask_checkbox(&mut self, ui: &mut Ui, col: usize, label: &str) {
        let mut masked = self.masked.contains(&col);
        if ui.checkbox(&mut masked, label).changed() {
            self.set_masked(col, masked);
            ui.ctx().request_repaint();
        }
    }

    fn set_masked(&mut self, col: usize, masked: bool) {
        // This is also called by export dialogs. Preserve the live order and
        // selected rows until the user deliberately changes the filter.
        if masked {
            self.masked.insert(col);
        } else {
            self.masked.remove(&col);
        }
        if let Some(bar) = &mut self.report {
            bar.search_initialized = false;
        }
    }

    /// Only the grid body can receive row or SQL commands. A selected cell may
    /// outlive focus, including while typing in the filter or a cell editor.
    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        self.editor.is_none()
            && self.detail_page.is_none()
            && self
                .focus_id
                .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    pub fn set_row_number_width(&mut self, width: f32) {
        self.row_number_width = Some(width);
    }

    pub fn near_end(&self) -> bool {
        self.near_end
    }

    /// Appending is not a new result. Keep scroll position, widths and edits.
    pub fn append(&mut self, set: &mut ResultSet, rows: Vec<Vec<Option<String>>>) {
        let start = set.rows.len();
        set.rows.extend(rows);
        if self.row_count != start || self.widths.len() != set.columns.len() {
            return; // The first draw will prepare this result.
        }
        self.near_end = false;
        self.row_count = set.rows.len();
        if self.ordering.is_some() || self.deferred_order.is_some() {
            // A scan includes new pages. A sort or pending edit will merge
            // them on completion, including pages received between frames.
            return;
        }
        if self.sorting.is_none()
            && self.search.trim().is_empty()
            && self.exact.is_none()
            && !self.has_report_filter()
        {
            self.order = RowOrder::Natural(self.row_count);
        } else if self.editor.is_some() || self.detail_page.is_some() {
            // A multi-cell edit still needs its original selection.
            self.deferred_order = Some(DeferredOrder::AppendFrom(start));
        } else {
            self.merge_page(set, start);
        }
    }

    /// Physical row and column of an unmasked, deferred locator after sort/filter.
    pub fn selected_lob(&self, set: &ResultSet) -> Option<(usize, usize)> {
        let (r, c) = self.cell()?;
        if self.masked.contains(&c) {
            return None;
        }
        inspector::pending(set.rows.get(r)?.get(c)?.as_deref()?).then_some((r, c))
    }

    /// Physical index of the active row, including after a local sort.
    pub fn selected_row(&self) -> Option<usize> {
        self.cell().map(|(row, _)| row)
    }

    pub fn show(&mut self, ui: &mut Ui, set: &ResultSet) {
        self.show_rows(ui, set, |_, _| false);
    }

    /// Let property lists handle actions on an object by physical row. A
    /// double click on its name is equivalent to Enter. Returning false keeps
    /// the normal read-only cell viewer.
    pub fn show_rows(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        mut action: impl FnMut(usize, RowAction) -> bool,
    ) {
        self.show_read_only(ui, set, false, |row, _, kind| action(row, kind));
    }

    /// Show database objects and offer DDL generation for the selected rows.
    pub fn show_object_rows(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        mut action: impl FnMut(usize, RowAction) -> bool,
    ) {
        self.show_read_only(ui, set, true, |row, _, kind| action(row, kind));
    }

    fn show_read_only(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        object_rows: bool,
        mut action: impl FnMut(usize, usize, RowAction) -> bool,
    ) {
        let new_set = self.prepare(set);
        self.advance_order(ui.ctx(), set);
        let reset = self
            .report
            .as_mut()
            .is_some_and(|r| std::mem::take(&mut r.reset_scroll));
        self.draw(ui, set, None, new_set || reset, object_rows, &mut action);
    }

    fn prepare(&mut self, set: &ResultSet) -> bool {
        let same =
            std::mem::take(&mut self.same_projection) && self.widths.len() == set.columns.len();
        let new_set =
            same || self.widths.len() != set.columns.len() || self.row_count != set.rows.len();
        if same {
            self.row_count = set.rows.len();
            self.order = RowOrder::Natural(self.row_count);
            self.prepare_report(set);
            self.reorder(set);
        } else if new_set {
            let first = self.widths.is_empty();
            if let Some(bar) = &mut self.report {
                bar.saved = None;
            }
            *self = Self {
                sorting: if first {
                    self.sorting.filter(|&(c, _)| c < set.columns.len())
                } else {
                    None
                },
                report: self.report.take(),
                masked: if first {
                    std::mem::take(&mut self.masked)
                } else {
                    Default::default()
                },
                row_number_width: self.row_number_width,
                widths: (0..set.columns.len())
                    .map(|col| suggested_width(set, col))
                    .collect(),
                order: RowOrder::Natural(set.rows.len()),
                row_count: set.rows.len(),
                ..Self::default()
            };
            self.edges.resize(self.widths.len() + 1, 0.);
            self.remeasure_from(0);
            if self.prepare_report(set) || self.sorting.is_some() {
                self.reorder(set);
            }
        } else if self.report.as_ref().is_some_and(|bar| bar.pending) {
            self.prepare_report(set);
            self.reorder(set);
        } else if self.editor.is_none()
            && self.detail_page.is_none()
            && let Some(deferred) = self.deferred_order.take()
        {
            match deferred {
                DeferredOrder::AppendFrom(start) => self.merge_page(set, start),
                DeferredOrder::Rebuild => self.reorder(set),
            }
        }

        new_set
    }

    fn remeasure_from(&mut self, start: usize) {
        for col in start..self.widths.len() {
            self.edges[col + 1] = self.edges[col] + self.widths[col];
        }
    }

    fn resize_column(&mut self, col: usize, width: f32) {
        if self.widths[col] != width {
            self.widths[col] = width;
            self.remeasure_from(col);
        }
    }

    fn visible_columns(&self, left: f32, right: f32) -> std::ops::Range<usize> {
        let first = self
            .edges
            .partition_point(|&edge| edge <= left)
            .saturating_sub(1);
        let end = self
            .edges
            .partition_point(|&edge| edge < right)
            .min(self.widths.len());
        first..end
    }

    fn draw(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        target: Option<&GridTarget>,
        new_set: bool,
        object_rows: bool,
        action: &mut dyn FnMut(usize, usize, RowAction) -> bool,
    ) {
        let p = Palette::for_ui(ui);
        let cell_font = grid_font(ui, FontId::proportional(CELL_TEXT_SIZE));
        let row_font = grid_font(ui, FontId::monospace(12.0));
        let placeholder_font = grid_font(ui, FontId::monospace(11.0));
        let header_font = grid_font(ui, theme::bold(CELL_TEXT_SIZE));
        let badge_font = grid_font(ui, theme::bold(11.0));
        let (row_height, header_height) = ui.fonts_mut(|fonts| {
            let row_text = fonts
                .row_height(&cell_font)
                .max(fonts.row_height(&row_font))
                .max(fonts.row_height(&placeholder_font));
            let header_text = fonts
                .row_height(&header_font)
                .max(fonts.row_height(&badge_font))
                .max(fonts.row_height(&cell_font));
            (
                (ROW + cell_font.size - CELL_TEXT_SIZE).max(row_text + 3.0),
                (HEADER + header_font.size - CELL_TEXT_SIZE).max(header_text + 5.0),
            )
        });
        // Store widths in the original units so live preference changes retain manual resizing.
        let font_scale = (cell_font.size / CELL_TEXT_SIZE).max(1.0);
        let header_style = HeaderStyle {
            column_scale: font_scale,
            font: header_font,
            badge_font,
        };
        let gutter_width = row_number_width(ui, set.rows.len(), &row_font)
            .max(self.row_number_width.unwrap_or(GUTTER));
        let mut scroll = ScrollArea::both()
            .id_salt("data-grid")
            .content_margin(0)
            .min_scrolled_height(0.0)
            .min_scrolled_width(0.0)
            .auto_shrink([false; 2]);
        if new_set {
            scroll = scroll.scroll_offset(Vec2::ZERO);
        }
        let report = self.report.as_ref().is_some_and(|bar| bar.in_report);
        scroll.show_viewport(ui, |ui, viewport| {
            if self.ordering.is_some() {
                ui.disable();
            }
            let columns_width = self.edges.last().copied().unwrap_or_default() * font_scale;
            let available = viewport.width() - gutter_width;
            let fit = report
                && !self.manual_report_widths
                && columns_width > 0.
                && available > columns_width;
            let (column_scale, width) = if fit {
                (font_scale * (available / columns_width), viewport.width())
            } else {
                (font_scale, gutter_width + columns_width)
            };
            let height = header_height + row_height * self.order.len() as f32;
            ui.set_min_size(vec2(width, height));
            let area = ui.clip_rect();
            let header = area.with_max_y((area.top() + header_height).min(area.bottom()));
            ui.painter().rect_filled(area, 0, p.surface);
            ui.painter().rect_filled(header, 0, p.bg);
            ui.painter().text(
                header.left_center() + vec2(gutter_width / 2.0, 0.0),
                Align2::CENTER_CENTER,
                "#",
                cell_font.clone(),
                p.muted,
            );

            let focus = ui.interact(
                area,
                ui.make_persistent_id("grid-focus"),
                Sense::focusable_noninteractive(),
            );
            self.focus_id = Some(focus.id);
            let keys = shortcuts::bindings(ui.ctx());
            let corner = ui
                .interact(
                    header.with_max_x(area.left() + gutter_width),
                    focus.id.with("all"),
                    Sense::click(),
                )
                .on_hover_text(keys.tooltip(Action::GridSelectAll, "Selecionar tudo"));
            if corner.clicked() {
                self.select_all();
                focus.request_focus();
            }
            if ui.is_enabled()
                && focus.has_focus()
                && self.detail_page.is_none()
                && self.editor.is_none()
                && self.ordering.is_none()
                && ui.memory(|m| m.top_modal_layer().is_none())
                && !egui::Popup::is_any_open(ui.ctx())
            {
                self.keyboard(ui, focus.id, set, target, action);
            }

            let request_focus = std::mem::take(&mut self.reveal);
            let scroll_selection = self
                .report
                .as_mut()
                .is_some_and(|bar| std::mem::take(&mut bar.scroll_selected));
            if (request_focus || scroll_selection)
                && let Some((r, c)) = self.selected
            {
                let start =
                    ui.max_rect().min + vec2(self.edges[c] * column_scale, r as f32 * row_height);
                ui.scroll_to_rect(
                    Rect::from_min_size(
                        start,
                        vec2(
                            gutter_width + self.widths[c] * column_scale,
                            header_height + row_height,
                        ),
                    ),
                    None,
                );
                if request_focus && ui.memory(|m| m.top_modal_layer().is_none()) {
                    focus.request_focus();
                }
            }
            // Only create widgets for cells inside the viewport. The header and
            // row numbers stay fixed while both axes share a single scroll area.
            let first = (viewport.top() / row_height).floor() as usize;
            let end = ((viewport.bottom() - header_height) / row_height).ceil() as usize;
            self.near_end = self.ordering.is_none()
                && self.deferred_order.is_none()
                && end.saturating_add(3) >= self.order.len()
                && (viewport.top() > 0. || (self.search.is_empty() && self.exact.is_none()));
            let body = area.with_min_y(header.bottom());
            let content = area.with_min_x(area.left() + gutter_width);
            let origin = ui.max_rect().left() + gutter_width;
            let visible = self.visible_columns(
                (content.left() - origin) / column_scale,
                (area.right() - origin) / column_scale,
            );
            ui.set_clip_rect(content.intersect(header));
            let mut resize = None;
            for col in visible.clone() {
                let rect = Rect::from_min_size(
                    pos2(origin + self.edges[col] * column_scale, area.top()),
                    vec2(self.widths[col] * column_scale, header_height),
                );
                if let Some(width) = self.header(ui, set, col, rect, target, &header_style) {
                    resize = Some((col, width));
                }
            }
            ui.set_clip_rect(area);
            let painter = ui.painter_at(body);
            // A closed context menu has no per-cell state. Keep calling egui
            // for an open popup and for secondary clicks (also long presses).
            let popup_open = egui::Popup::is_any_open(ui.ctx());
            let has_edits = self.changes.len() != 0;
            for row in first..end.min(self.order.len()) {
                let y = ui.max_rect().top() + header_height + row as f32 * row_height;
                let row_rect = Rect::from_x_y_ranges(body.x_range(), y..=y + row_height);
                let source = self.order.row(row);
                let added = has_edits && self.changes.added(source);
                let deleted = has_edits && self.changes.deleted(source);
                let gutter = row_rect.with_max_x(content.left());
                let number = ui
                    .interact(
                        gutter.intersect(body),
                        focus.id.with(("row", row)),
                        Sense::click_and_drag(),
                    )
                    .on_hover_text("Selecionar linha · Ctrl para alternar · Shift para estender");
                self.gesture(&number, (row, 0), Axis::Row, focus.id, object_rows);
                if popup_open || number.secondary_clicked() {
                    number.context_menu(|ui| self.cell_menu(ui, set, target, object_rows));
                }
                let selected_row = self.selection.rows.binary_search(&row).is_ok();
                painter.rect_filled(
                    gutter,
                    0,
                    if selected_row || added {
                        p.tint
                    } else {
                        p.subtle
                    },
                );
                painter.text(
                    gutter.center(),
                    Align2::CENTER_CENTER,
                    if deleted {
                        "−".into()
                    } else if added {
                        "+".into()
                    } else {
                        (row + 1).to_string()
                    },
                    row_font.clone(),
                    if deleted {
                        p.danger
                    } else if selected_row || added {
                        p.accent
                    } else {
                        p.muted
                    },
                );
                for col in visible.clone() {
                    let range = origin + self.edges[col] * column_scale
                        ..=origin + self.edges[col + 1] * column_scale;
                    let rect = Rect::from_x_y_ranges(range, row_rect.y_range());
                    let clipped = rect.intersect(body).intersect(content);
                    if !clipped.is_positive() {
                        continue;
                    }
                    let value = set.rows[source][col].as_deref();
                    let cell =
                        ui.interact(clipped, focus.id.with((row, col)), Sense::click_and_drag());
                    let linked = self.report_open_column(col, value);
                    let cell = if linked && cell.hovered() {
                        cell.on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text("Duplo clique ou Enter para abrir o objeto")
                    } else {
                        cell
                    };
                    self.gesture(&cell, (row, col), Axis::Cell, focus.id, object_rows);
                    let editable = target.is_some_and(|t| !t.columns[col].generated) && !deleted;
                    let boolean = target.is_some_and(|t| toggle_type(&t.columns[col].data_type));
                    let toggle = boolean
                        && editable
                        && cell.clicked()
                        && !ui.input(|i| i.modifiers.shift || i.modifiers.command)
                        && cell
                            .interact_pointer_pos()
                            .is_some_and(|pos| pos.x < rect.left() + 26.);
                    if toggle && !cell.double_clicked() {
                        self.intent = Some(Intent::Toggle);
                    } else if cell.double_clicked()
                        && !toggle
                        && !ui.input(|i| i.modifiers.command || i.modifiers.shift)
                    {
                        if editable {
                            self.intent = Some(if boolean {
                                Intent::Toggle
                            } else {
                                Intent::Edit(false)
                            });
                        } else if !self.opens_column(col, value)
                            || !action(source, col, RowAction::Open)
                        {
                            self.detail_page = Some(0);
                        }
                    }
                    if popup_open || cell.secondary_clicked() {
                        cell.context_menu(|ui| {
                            if linked {
                                if ui.button("Abrir objeto").clicked() {
                                    if !action(source, col, RowAction::Open) {
                                        self.detail_page = Some(0);
                                    }
                                    ui.close();
                                }
                                ui.separator();
                            }
                            self.cell_menu(ui, set, target, object_rows);
                        });
                    }
                    let changed = has_edits && self.changes.changed(source, col);
                    let in_range = self.in_range(row, col);
                    let fill = if deleted {
                        Some(p.danger.gamma_multiply(0.14))
                    } else if changed && !added {
                        Some(p.warning.gamma_multiply(0.15))
                    } else if added || in_range {
                        Some(p.tint)
                    } else if cell.hovered() {
                        Some(p.hover)
                    } else {
                        None
                    };
                    // Share the body clip even with whole rows selected. The fixed
                    // gutter still needs a separate clip while scrolling horizontally.
                    let local = (rect.left() < content.left()).then(|| ui.painter_at(clipped));
                    let painter = local.as_ref().unwrap_or(&painter);
                    if let Some(fill) = fill {
                        painter.rect_filled(rect, 0, fill);
                    }
                    if in_range && (changed || added || deleted) {
                        painter.rect_filled(rect, 0, p.accent.gamma_multiply(0.14));
                    }
                    if changed {
                        painter.rect_filled(
                            Rect::from_min_size(rect.min, vec2(4., 4.)),
                            0,
                            if added { p.accent } else { p.warning },
                        );
                    }
                    if self.selected == Some((row, col)) {
                        painter.rect_stroke(
                            rect.shrink(0.5),
                            0,
                            (1.0, p.accent),
                            StrokeKind::Inside,
                        );
                    }
                    if self.inline(ui, rect, clipped, source, col, p.text) {
                        continue;
                    }
                    if added && !changed {
                        draw_text(painter, rect, "DEFAULT", placeholder_font.clone(), p.muted);
                    } else if boolean
                        && matches!(value, Some("t" | "f" | "true" | "false" | "1" | "0"))
                    {
                        let checked = matches!(value, Some("t" | "true" | "1"));
                        let at = rect.left_center() + vec2(15., 0.);
                        painter.text(
                            at,
                            Align2::CENTER_CENTER,
                            char::from(if checked {
                                Icon::SquareCheck
                            } else {
                                Icon::Square
                            }),
                            icon_font(15.),
                            if checked { p.accent } else { p.muted },
                        );
                        draw_text(
                            painter,
                            rect.with_min_x(rect.left() + 19.),
                            match value {
                                Some(v @ ("0" | "1")) => v,
                                _ if checked => "true",
                                _ => "false",
                            },
                            cell_font.clone(),
                            p.text,
                        );
                    } else if let Some(text) = value {
                        draw_text(
                            painter,
                            rect,
                            text,
                            cell_font.clone(),
                            if linked { p.accent } else { p.text },
                        );
                    } else {
                        draw_text(painter, rect, "NULL", placeholder_font.clone(), p.muted);
                    }
                    if deleted {
                        painter.hline(rect.x_range(), rect.center().y, (1., p.danger));
                    }
                }
                let right = (ui.max_rect().left() + width).min(area.right());
                painter.hline(area.left()..=right, y + row_height, (1.0, p.line));
            }
            let bottom = (ui.max_rect().top() + height)
                .min(area.bottom())
                .max(header.bottom());
            for col in visible {
                painter.vline(
                    origin + self.edges[col + 1] * column_scale,
                    header.bottom()..=bottom,
                    (1.0, p.line),
                );
            }
            ui.painter()
                .vline(content.left(), area.top()..=bottom, (1.0, p.line));
            ui.painter()
                .hline(area.x_range(), header.bottom(), (1.0, p.line));
            if self.order.is_empty() {
                painter.text(
                    body.center(),
                    Align2::CENTER_CENTER,
                    "Nenhuma linha retornada",
                    grid_font(ui, FontId::proportional(14.0)),
                    p.muted,
                );
            }
            if let Some((col, width)) = resize {
                self.manual_report_widths |= report;
                if fit {
                    // Start manual sizing from the widths visible at the start of the gesture.
                    let scale = column_scale / font_scale;
                    self.widths.iter_mut().for_each(|w| *w *= scale);
                    self.widths[col] = width;
                    self.remeasure_from(0);
                } else {
                    self.resize_column(col, width);
                }
                ui.ctx().request_repaint();
            }
        });
        self.detail(ui, set, p);
        // Local filtering is available in read-only inspectors as well as
        // editable results. Rebuild the row order after drawing the viewport.
        if matches!(self.intent, Some(Intent::Match | Intent::Clear)) {
            self.exact = if matches!(self.intent.take(), Some(Intent::Match)) {
                self.cell()
                    .filter(|&(_, c)| !self.is_masked(c))
                    .map(|(r, c)| (c, set.rows[r][c].clone()))
            } else {
                None
            };
            self.search.clear();
            self.sync_report_match(set);
            self.reorder(set);
            ui.ctx().request_repaint();
        }
    }

    fn header(
        &mut self,
        ui: &Ui,
        set: &ResultSet,
        col: usize,
        rect: Rect,
        target: Option<&GridTarget>,
        style: &HeaderStyle,
    ) -> Option<f32> {
        let p = Palette::for_ui(ui);
        let clip = ui.clip_rect();
        let field = target.map(|t| &t.columns[col]);
        let keys = set.column_keys.get(col);
        let primary = keys.is_some_and(|k| k.primary);
        let refs = keys.map_or(&[][..], |k| k.references.as_slice());
        let link_width = if refs.is_empty() { 0. } else { 22. };
        let data_type = field
            .map(|f| f.data_type.as_str())
            .or_else(|| set.column_types.get(col).map(String::as_str));
        let id = ui.make_persistent_id(("grid-column", col));
        let title = ui
            .interact(
                rect.with_min_x(rect.left() + 4.)
                    .with_max_x(rect.right() - 27. - link_width)
                    .intersect(clip),
                id,
                Sense::click_and_drag(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_ui(|ui| {
                let usage = "Selecionar coluna · Ctrl para alternar · Shift para estender";
                let hint = if let Some(f) = field {
                    format!(
                        "{}  ·  {}{}{}{}\n{usage}",
                        f.name,
                        f.data_type,
                        if primary {
                            "  ·  Chave primária"
                        } else if f.key {
                            "  ·  Chave única"
                        } else {
                            ""
                        },
                        if !f.nullable { "  ·  NOT NULL" } else { "" },
                        if f.generated { "  ·  Gerada" } else { "" }
                    )
                } else {
                    format!(
                        "{}  ·  {}\n{usage}",
                        set.columns[col],
                        data_type.unwrap_or("Tipo indisponível")
                    )
                };
                ui.label(hint);
                if self.masked.contains(&col) {
                    ui.strong("Cópia e exportação mascaradas neste resultado");
                }
            });
        self.gesture(
            &title,
            (0, col),
            Axis::Column,
            ui.make_persistent_id("grid-focus"),
            false,
        );
        if title.secondary_clicked() || egui::Popup::is_any_open(ui.ctx()) {
            title.context_menu(|ui| {
                self.mask_checkbox(ui, col, "Ocultar ao copiar e exportar");
                ui.separator();
                self.cell_menu(ui, set, target, false);
            });
        }
        let sort = ui
            .interact(
                rect.with_min_x(rect.right() - 27.)
                    .with_max_x(rect.right() - 4.)
                    .intersect(clip),
                id.with("sort"),
                Sense::click(),
            )
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text("Ordenar linhas carregadas");
        if sort.clicked() {
            self.sort(set, col);
            if self.ordering.is_some() {
                ui.ctx().request_repaint();
            }
        }
        let painter = ui.painter_at(clip);
        let sorted = self.sorting.filter(|&(column, _)| column == col);
        let selected = self.selection.cols.binary_search(&col).is_ok();
        if selected {
            painter.rect_filled(rect, 0, p.tint);
        }
        let color = if selected || sorted.is_some() {
            p.accent
        } else if primary {
            p.warning
        } else if field.is_some_and(|f| f.generated) {
            p.muted
        } else {
            p.text
        };
        if sorted.is_some() || title.hovered() || sort.hovered() {
            let arrow = match sorted {
                Some((_, Direction::Ascending)) => Icon::ArrowUp,
                Some((_, Direction::Descending)) => Icon::ArrowDown,
                None => Icon::ArrowUpDown,
            };
            painter.rect_filled(
                rect,
                0,
                if selected || sorted.is_some() {
                    p.tint
                } else {
                    p.hover
                },
            );
            painter.text(
                rect.right_center() - vec2(16.0, 0.0),
                Align2::CENTER_CENTER,
                char::from(arrow),
                icon_font(14.0),
                color,
            );
        }
        if !refs.is_empty() {
            let area = rect
                .with_min_x(rect.right() - 27. - link_width)
                .with_max_x(rect.right() - 27.);
            let button = ui
                .interact(area.intersect(clip), id.with("fk"), Sense::click())
                .on_hover_cursor(CursorIcon::PointingHand);
            let ink = if button.hovered() { p.text } else { p.accent };
            painter.text(
                area.center(),
                Align2::CENTER_CENTER,
                char::from(Icon::ExternalLink),
                icon_font(14.),
                ink,
            );
            if let [dest] = refs {
                if button.clicked() {
                    self.request = Some(GridRequest::OpenTable(dest.oid));
                }
                button.on_hover_ui(|ui| {
                    ui.label(format!(
                        "Abrir tabela {}.{}  ·  FK → {}",
                        dest.schema, dest.table, dest.column
                    ));
                });
            } else {
                egui::Popup::menu(&button).show(|ui| {
                    ui.strong("Abrir tabela referenciada");
                    for dest in refs {
                        if ui
                            .button(format!(
                                "{}.{}  ·  {}",
                                dest.schema, dest.table, dest.column
                            ))
                            .clicked()
                        {
                            self.request = Some(GridRequest::OpenTable(dest.oid));
                            ui.close();
                        }
                    }
                });
                button.on_hover_text("Escolher tabela referenciada");
            }
        }
        let mut label = rect.with_max_x(rect.right() - 20. - link_width);
        if let Some(ty) = data_type {
            let glyph = type_icon(ty);
            let ink = if selected || sorted.is_some() || primary {
                color
            } else {
                p.muted
            };
            painter.text(
                rect.left_center() + vec2(13., 0.),
                Align2::CENTER_CENTER,
                char::from(glyph),
                icon_font(14.),
                ink,
            );
            label.min.x += 18.;
        }
        for (visible, text, ink) in [
            (self.masked.contains(&col), "***", p.warning),
            (primary, "PK", p.warning),
            (!refs.is_empty(), "FK", p.accent),
        ] {
            if visible {
                painter.text(
                    label.left_center() + vec2(6., 0.),
                    Align2::LEFT_CENTER,
                    text,
                    style.badge_font.clone(),
                    ink,
                );
                label.min.x += 20. * style.column_scale;
            }
        }
        draw_text(
            &painter,
            label,
            &set.columns[col],
            style.font.clone(),
            color,
        );
        let grip = Rect::from_center_size(rect.right_center(), vec2(8.0, rect.height()));
        let resize = ui
            .interact(
                grip.intersect(clip),
                id.with("resize"),
                Sense::click_and_drag(),
            )
            .on_hover_cursor(CursorIcon::ResizeHorizontal);
        let new_width = if resize.double_clicked() {
            Some(suggested_width(set, col))
        } else if resize.dragged() {
            let current = rect.width() / style.column_scale;
            Some(
                (current + resize.drag_delta().x / style.column_scale)
                    .clamp(76.0 + key_width(set, col), 1200.0_f32.max(current)),
            )
        } else {
            None
        };
        let border = if resize.hovered() || resize.dragged() {
            (2.0, p.accent)
        } else {
            (1.0, p.line)
        };
        painter.vline(rect.right(), rect.y_range(), border);
        new_width
    }

    fn sort(&mut self, set: &ResultSet, col: usize) {
        self.sorting = match self.sorting {
            Some((c, Direction::Ascending)) if c == col => Some((col, Direction::Descending)),
            Some((c, Direction::Descending)) if c == col => None,
            _ => Some((col, Direction::Ascending)),
        };
        self.reorder(set);
    }

    fn keyboard(
        &mut self,
        ui: &Ui,
        id: egui::Id,
        set: &ResultSet,
        target: Option<&GridTarget>,
        action: &mut dyn FnMut(usize, usize, RowAction) -> bool,
    ) {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
        if self.shortcuts(ui, set, target, action) {
            return;
        }
        let Some((row, col)) = self.selected else {
            return;
        };
        let (r, c) = ui.input(|i| {
            let delta = |next, prev| i.key_pressed(next) as isize - i.key_pressed(prev) as isize;
            (
                row.saturating_add_signed(delta(Key::ArrowDown, Key::ArrowUp))
                    .min(self.order.len() - 1),
                col.saturating_add_signed(delta(Key::ArrowRight, Key::ArrowLeft))
                    .min(self.widths.len() - 1),
            )
        });
        if (r, c) != (row, col) {
            let extend = ui.input(|i| i.modifiers.shift);
            self.pick(
                (r, c),
                if extend {
                    self.selection.axis
                } else {
                    Axis::Cell
                },
                extend,
                false,
            );
            self.reveal = true;
        }
    }

    fn detail(&mut self, ui: &Ui, set: &ResultSet, p: Palette) {
        let (Some((row, col)), Some(page)) = (self.selected, self.detail_page) else {
            return;
        };
        let loaded = self.shared(col, set.rows[self.order.row(row)][col].as_deref());
        let value = loaded.unwrap_or("NULL");
        let pages = value.len().div_ceil(PAGE_BYTES).max(1);
        let bounds = ui.ctx().content_rect().size();
        let modal = ui::dialog_for_ui(
            ui,
            ui.make_persistent_id(("cell-detail", row, col)),
            660.,
            |ui| {
                ui.add(
                    Label::new(
                        RichText::new(&set.columns[col]).font(grid_font(ui, theme::bold(20.))),
                    )
                    .truncate(),
                )
                .on_hover_text(&set.columns[col]);
                if self.masked.contains(&col) {
                    ui.label("Valor mascarado. Para ver ou salvar o original, desative a máscara no cabeçalho da coluna.");
                }
                let mut shown = page;
                self.inspector
                    .get_or_insert_with(Default::default)
                    .show(ui, loaded, &mut shown);
                self.detail_page = Some(shown);
                Frame::new()
                    .fill(p.subtle)
                    .stroke((1.0, p.line))
                    .corner_radius(5)
                    .inner_margin(10)
                    .show(ui, |ui| {
                        ScrollArea::vertical()
                            .max_height((bounds.y * 0.5).min((bounds.y - 285.).max(65.)))
                            .id_salt(page)
                            .show(ui, |ui| {
                                ui.set_min_size(vec2(ui.available_width(), 64.0));
                                ui.add(
                                    Label::new(
                                        RichText::new(page_text(value, page))
                                            .font(grid_font(ui, FontId::monospace(15.))),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                            });
                    });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Copiar valor").clicked() {
                        ui.ctx().copy_text(value.to_owned());
                    }
                    if pages > 1 {
                        if ui
                            .add_enabled(page > 0, egui::Button::new("Anterior"))
                            .clicked()
                        {
                            self.detail_page = Some(page - 1);
                        }
                        ui.label(format!("{} / {}", page + 1, pages));
                        if ui
                            .add_enabled(page + 1 < pages, egui::Button::new("Próxima"))
                            .clicked()
                        {
                            self.detail_page = Some(page + 1);
                        }
                    }
                    if ui.button("Fechar").clicked() {
                        ui.close();
                    }
                });
            },
        );
        if modal.should_close() {
            self.detail_page = None;
            self.inspector = None;
        }
    }
}

// Bound text shaping even for multi-megabyte JSON, without altering clipboard data.
fn page_text(value: &str, page: usize) -> &str {
    let start = value.floor_char_boundary(page * PAGE_BYTES);
    let end = value.floor_char_boundary((page + 1) * PAGE_BYTES);
    &value[start..end]
}

fn draw_text(painter: &Painter, rect: Rect, text: &str, font: FontId, color: Color32) {
    let text = &text[..text.floor_char_boundary(768)];
    let preview = if text
        .as_bytes()
        .iter()
        .any(|b| matches!(b, b'\t' | b'\r' | b'\n'))
    {
        text.replace(['\t', '\r', '\n'], " ")
    } else {
        text.to_owned()
    };
    let mut job = LayoutJob::simple_singleline(preview, font, color);
    let padding = f32::from(CELL_PADDING);
    job.wrap = TextWrapping::truncate_at_width(rect.width() - 2.0 * padding);
    // egui's GalleyCache keys on the preview, wrapping, font and scale.
    // Keeping a second persistent galley would bypass font-atlas invalidation.
    let galley = painter.layout_job(job);
    let pos = rect.left_center() + vec2(padding, -galley.size().y / 2.0);
    // Fallback glyphs can exceed their line box. Include pixel snapping.
    let ink = galley
        .mesh_bounds
        .translate(pos.to_vec2())
        .expand(0.5 / galley.pixels_per_point);
    if rect.contains_rect(ink) {
        painter.galley(pos, galley, color);
    } else {
        painter.with_clip_rect(rect).galley(pos, galley, color);
    }
}

// SQL Server reports a scalar bit as 0/1. A bit string such as bit(8)
// must still open the text editor without collapsing its contents.
fn toggle_type(ty: &str) -> bool {
    matches!(ty, "boolean" | "bit")
}

fn type_icon(ty: &str) -> Icon {
    if ty == "bit" {
        return Icon::SquareCheck;
    }
    if ty.ends_with("[]") {
        return Icon::Brackets;
    }
    // format_type includes modifiers such as numeric(10,2) and timestamp(3).
    match ty.split(['(', ' ']).next().unwrap_or_default() {
        "NUMBER" | "FLOAT" | "BINARY_DOUBLE" | "BINARY_FLOAT" => Icon::DecimalsArrowRight,
        "VARCHAR2" | "NVARCHAR2" | "CHAR" | "NCHAR" | "CLOB" | "NCLOB" | "LONG" => Icon::Type,
        "BLOB" | "RAW" | "BFILE" => Icon::Binary,
        "DATE" | "TIMESTAMP" => Icon::CalendarClock,
        "BOOLEAN" => Icon::SquareCheck,
        "JSON" => Icon::Braces,
        "INTERVAL" => Icon::Clock,
        "ROWID" | "UROWID" => Icon::Fingerprint,
        "uuid" | "uniqueidentifier" => Icon::Fingerprint,
        "text" | "ntext" | "nvarchar" | "nchar" | "varchar" | "character" | "char" | "bpchar"
        | "name" | "citext" => Icon::Type,
        "int" | "tinyint" | "int2" | "int4" | "int8" | "integer" | "smallint" | "bigint"
        | "oid" => Icon::Hash,
        "numeric" | "decimal" | "real" | "double" | "float" | "float4" | "float8" | "money"
        | "smallmoney" => Icon::DecimalsArrowRight,
        "boolean" | "bool" => Icon::SquareCheck,
        "date" => Icon::Calendar,
        "timestamp" | "timestamptz" | "datetime" | "datetime2" | "smalldatetime"
        | "datetimeoffset" => Icon::CalendarClock,
        "time" | "timetz" | "interval" => Icon::Clock,
        "json" | "jsonb" | "jsonpath" => Icon::Braces,
        "bytea" | "bit" | "varbit" | "binary" | "varbinary" | "image" | "rowversion" => {
            Icon::Binary
        }
        "inet" | "cidr" | "macaddr" | "macaddr8" => Icon::Globe,
        _ => Icon::Box,
    }
}

fn key_width(set: &ResultSet, col: usize) -> f32 {
    set.column_keys.get(col).map_or(0., |k| {
        let pk = if k.primary { 20. } else { 0. };
        if k.references.is_empty() {
            pk
        } else {
            pk + 42.
        }
    })
}

fn suggested_width(set: &ResultSet, col: usize) -> f32 {
    let heading = set.columns[col].chars().count()
        + if set.column_types.get(col).is_some() {
            6
        } else {
            5
        };
    let length = set
        .rows
        .iter()
        .take(24)
        .filter_map(|r| r[col].as_deref())
        .map(|s| s.chars().take(40).count())
        .max()
        .unwrap_or_default();
    (18.0 + (heading as f32 * 7.0 + key_width(set, col)).max(length as f32 * 7.0))
        .clamp(86.0, 320.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Modifiers, OutputCommand, PointerButton, RawInput};

    #[test]
    fn header_icons_handle_catalog_and_wire_type_names() {
        for (ty, icon) in [
            ("uuid", Icon::Fingerprint),
            ("uniqueidentifier", Icon::Fingerprint),
            ("nvarchar(max)", Icon::Type),
            ("datetimeoffset(7)", Icon::CalendarClock),
            ("tinyint", Icon::Hash),
            ("bit", Icon::SquareCheck),
            ("bit(8)", Icon::Binary),
            ("varbinary(max)", Icon::Binary),
            ("character varying(255)", Icon::Type),
            ("int8", Icon::Hash),
            ("integer", Icon::Hash),
            ("numeric(15,2)", Icon::DecimalsArrowRight),
            ("bool", Icon::SquareCheck),
            ("boolean", Icon::SquareCheck),
            ("BOOLEAN", Icon::SquareCheck),
            ("timestamp(3) with time zone", Icon::CalendarClock),
            ("jsonb", Icon::Braces),
            ("integer[]", Icon::Brackets),
            ("custom", Icon::Box),
        ] {
            assert_eq!(char::from(type_icon(ty)), char::from(icon), "{ty}");
        }
    }

    #[test]
    fn decimal_order_uses_provider_types_and_preserves_precision() {
        let mut set = ResultSet {
            columns: vec!["preço".into()],
            rows: [
                Some("10.00"),
                Some("2.00"),
                None,
                Some("-9.75"),
                Some("-10.02"),
                Some("2.000000000000000000000000000000000000000000000000000002"),
                Some("2.000000000000000000000000000000000000000000000000000001"),
                Some("2E-30"),
                Some("0"),
            ]
            .into_iter()
            .map(|v| vec![v.map(str::to_owned)])
            .collect(),
            ..Default::default()
        };
        for ty in [
            "numeric",
            "NUMBER(38,7)",
            "DECIMAL",
            "float8",
            "int",
            "tinyint",
            "money",
            "smallmoney",
        ] {
            set.column_types = vec![ty.into()];
            let mut grid = DataGrid::default();
            grid.sort(&set, 0);
            assert_eq!(grid.order.to_vec(), [4, 3, 8, 7, 1, 6, 5, 0, 2]);
            grid.sort(&set, 0);
            assert_eq!(grid.order.to_vec(), [2, 0, 5, 6, 1, 7, 8, 3, 4]);
        }
        set.column_types = vec!["varchar".into()];
        set.rows.truncate(2);
        let mut grid = DataGrid::default();
        grid.sort(&set, 0);
        assert_eq!(grid.order.to_vec(), [0, 1]);
    }

    #[test]
    fn sorts_locally_and_restores_sql_order_including_nulls() {
        let mut grid = DataGrid::default();
        let set = ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: vec!["id".into()],
            rows: [
                Some("10"),
                None,
                Some("2"),
                Some("-2"),
                Some("9007199254740993"),
                Some("9007199254740992"),
            ]
            .into_iter()
            .map(|value| vec![value.map(str::to_owned)])
            .collect(),
        };
        grid.sort(&set, 0);
        assert_eq!(grid.order.to_vec(), [3, 2, 0, 5, 4, 1]);
        grid.sort(&set, 0);
        assert_eq!(grid.order.to_vec(), [1, 4, 5, 0, 2, 3]);
        grid.sort(&set, 0);
        assert_eq!(grid.order.to_vec(), [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn inspector_preserves_every_character_across_pages() {
        let value = "🌎ç!".repeat(PAGE_BYTES);
        let pages = value.len().div_ceil(PAGE_BYTES);
        assert_eq!(
            (0..pages).map(|p| page_text(&value, p)).collect::<String>(),
            value
        );
        assert_eq!(page_text("", 0), "");
    }

    fn frame(
        ctx: &Context,
        grid: &mut DataGrid,
        set: &ResultSet,
        events: Vec<Event>,
    ) -> Vec<OutputCommand> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 240.0))),
            events,
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| grid.show(ui, set));
        let commands = frame.platform_output.commands.clone();
        frame.drop_without_applying_deltas();
        commands
    }

    #[test]
    fn context_menu_opens_on_right_click_and_survives_a_pointer_move() {
        let ctx = Context::default();
        theme::install(&ctx);
        let set = ResultSet {
            columns: vec!["a".into()],
            rows: vec![vec![None]; 4],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        frame(&ctx, &mut grid, &set, vec![]);
        let pos = pos2(70., 40.);
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut grid,
                &set,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Secondary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert!(egui::Popup::is_any_open(&ctx));
        frame(
            &ctx,
            &mut grid,
            &set,
            vec![Event::PointerMoved(pos2(90., 50.))],
        );
        assert!(egui::Popup::is_any_open(&ctx));
        assert_eq!(grid.cell(), Some((0, 0)));
    }

    #[test]
    fn read_only_grid_shortcuts_filter_nulls_copy_physical_rows_and_open_details() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut keys = shortcuts::Bindings::default();
        for (cmd, key) in [
            (Action::GridMatch, "F6"),
            (Action::GridClearFilter, "F7"),
            (Action::GridCopyRows, "F8"),
            (Action::GridView, "F9"),
        ] {
            keys.set(cmd, vec![key.parse().unwrap()]);
        }
        shortcuts::install(&ctx, keys);
        let set = ResultSet {
            columns: vec!["Nome".into(), "Quantidade".into()],
            rows: vec![
                vec![Some("Ana".into()), Some("1".into())],
                vec![Some("Lia".into()), None],
            ],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        frame(&ctx, &mut grid, &set, vec![]);
        grid.select((1, 1), false);
        ctx.memory_mut(|m| m.request_focus(grid.focus_id.unwrap()));
        let press = |grid: &mut DataGrid, key| {
            frame(
                &ctx,
                grid,
                &set,
                vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
            )
        };
        press(&mut grid, Key::F6);
        assert_eq!(grid.order.to_vec(), [1]);
        grid.select((0, 1), false);
        assert!(press(&mut grid, Key::F8).contains(&OutputCommand::CopyText("Lia\tNULL".into())));
        press(&mut grid, Key::F7);
        assert_eq!(grid.order.to_vec(), [0, 1]);
        grid.select((0, 1), false);
        press(&mut grid, Key::F9);
        assert_eq!(grid.detail_page, Some(0));
        assert!(!grid.has_focus(&ctx));
        assert!(!grid.dirty());
    }

    #[test]
    fn remapped_inspector_actions_receive_physical_rows_and_enter_still_opens() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut keys = shortcuts::Bindings::default();
        keys.set(Action::GridEdit, vec!["Alt+F2".parse().unwrap()]);
        keys.set(Action::GridDelete, vec!["Ctrl+F8".parse().unwrap()]);
        shortcuts::install(&ctx, keys);
        let set = ResultSet {
            columns: vec!["Nome".into()],
            rows: vec![vec![Some("z".into())], vec![Some("a".into())]],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        frame(&ctx, &mut grid, &set, vec![]);
        grid.sort(&set, 0);
        grid.select((0, 0), false);
        ctx.memory_mut(|m| m.request_focus(grid.focus_id.unwrap()));
        for (key, modifiers, expected) in [
            (Key::F2, Modifiers::NONE, None),
            (Key::Delete, Modifiers::NONE, None),
            (Key::F2, Modifiers::ALT, Some(RowAction::Rename)),
            (Key::F8, Modifiers::CTRL, Some(RowAction::Delete)),
            (Key::Enter, Modifiers::NONE, Some(RowAction::Open)),
        ] {
            let mut received = None;
            let input = RawInput {
                events: vec![Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    physical_key: None,
                    repeat: false,
                }],
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                grid.show_rows(ui, &set, |row, action| {
                    received = Some((row, action));
                    true
                });
            })
            .drop_without_applying_deltas();
            assert_eq!(received, expected.map(|action| (1, action)));
            assert!(grid.detail_page.is_none());
        }
    }

    #[test]
    fn object_context_menu_generates_ddl_for_selected_rows_in_display_order() {
        let ctx = Context::default();
        theme::install(&ctx);
        let set = ResultSet {
            columns: vec!["Nome".into(), "Tipo".into()],
            rows: ["b", "c", "a"]
                .into_iter()
                .map(|name| vec![Some(name.into()), Some("integer".into())])
                .collect(),
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        let render = |grid: &mut DataGrid, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(550., 340.))),
                    events,
                    ..Default::default()
                },
                |ui| grid.show_object_rows(ui, &set, |_, _| false),
            )
        };
        render(&mut grid, vec![]).drop_without_applying_deltas();
        grid.sort(&set, 0);
        grid.pick((0, 0), Axis::Cell, false, false);
        grid.pick((2, 1), Axis::Cell, false, true);

        let click = |grid: &mut DataGrid, pos, button| {
            let mut events = vec![Event::PointerMoved(pos)];
            for pressed in [true, false] {
                events.push(Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            render(grid, events)
        };
        for (x, row, source, expected) in [
            (GUTTER / 2., 0, 2, &[2, 1][..]),
            (GUTTER + 15., 2, 1, &[2, 1][..]),
            (GUTTER / 2., 1, 0, &[0][..]),
        ] {
            let pos = pos2(x, HEADER + (row as f32 + 0.5) * ROW);
            click(&mut grid, pos, PointerButton::Secondary).drop_without_applying_deltas();
            assert!(egui::Popup::is_any_open(&ctx));
            assert_eq!(grid.selected_row(), Some(source));
            let out = render(&mut grid, vec![]);
            let ddl = out
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "Gerar DDL" => {
                        Some(Rect::from_min_size(text.pos, text.galley.size()).center())
                    }
                    _ => None,
                })
                .unwrap();
            out.drop_without_applying_deltas();
            click(&mut grid, ddl, PointerButton::Primary).drop_without_applying_deltas();
            assert!(
                matches!(grid.take_request(), Some(GridRequest::GenerateDdl(rows)) if rows == expected)
            );
            render(&mut grid, vec![]).drop_without_applying_deltas();
        }
    }

    #[test]
    fn visible_columns_use_updated_edges_and_exclude_touching_boundaries() {
        let mut grid = DataGrid::default();
        let set = ResultSet {
            columns: vec!["x".into(); 10_000],
            ..Default::default()
        };
        grid.prepare(&set);
        grid.resize_column(9995, 300.);
        let x = grid.edges[9995];
        assert_eq!(grid.visible_columns(x, x + 300.), 9995..9996);
        assert_eq!(grid.visible_columns(x - 1., x + 301.), 9994..9997);
        assert_eq!(grid.visible_columns(x + 300., f32::INFINITY), 9996..10_000);
    }

    #[test]
    fn pointer_drag_headers_and_corner() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut g = DataGrid::default();
        let set = ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: vec!["a".into(), "b".into(), "c".into()],
            rows: vec![vec![None; 3]; 4],
        };
        frame(&ctx, &mut g, &set, vec![]);
        let gesture = |g: &mut DataGrid, a: egui::Pos2, b: egui::Pos2| {
            for (pos, pressed) in [(a, Some(true)), (b, None), (b, Some(false))] {
                let mut events = vec![Event::PointerMoved(pos)];
                if let Some(pressed) = pressed {
                    events.push(Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                }
                frame(&ctx, g, &set, events);
            }
        };
        gesture(&mut g, pos2(65., 40.), pos2(155., 67.));
        assert_eq!(g.selection.count, 4);
        gesture(&mut g, pos2(20., 40.), pos2(20., 70.));
        assert_eq!(g.selection.count, 6);
        gesture(&mut g, pos2(65., 14.), pos2(160., 14.));
        assert_eq!(g.selection.count, 8);
        gesture(&mut g, pos2(20., 14.), pos2(20., 14.));
        assert_eq!(g.selection.count, 12);
    }
    #[test]
    fn click_and_copy_use_original_value_and_arrow_navigation() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut grid = DataGrid::default();
        let multiline = "açúcar\nmel\tchá".repeat(100);
        let set = ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: vec!["valor".into()],
            rows: vec![vec![Some(multiline.clone())], vec![None]],
        };
        frame(&ctx, &mut grid, &set, vec![]);
        let pos = pos2(GUTTER + 22.0, HEADER + 10.0);
        for pressed in [true, false] {
            frame(
                &ctx,
                &mut grid,
                &set,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(grid.selected, Some((0, 0)));
        let commands = frame(&ctx, &mut grid, &set, vec![Event::Copy]);
        assert!(commands.contains(&OutputCommand::CopyText(multiline)));
        frame(
            &ctx,
            &mut grid,
            &set,
            vec![Event::Key {
                key: Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert_eq!(grid.selected, Some((1, 0)));
        let commands = frame(&ctx, &mut grid, &set, vec![Event::Copy]);
        assert!(commands.contains(&OutputCommand::CopyText("NULL".into())));
    }

    #[test]
    fn changing_grid_font_updates_visible_text_without_replacing_the_result() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut grid = DataGrid::default();
        let set = ResultSet {
            columns: vec!["Cabeçalho".into()],
            rows: vec![vec![Some("Valor".into())], vec![None]],
            ..Default::default()
        };
        let render_fonts = |grid: &mut DataGrid| {
            let out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(400., 240.))),
                    ..Default::default()
                },
                |ui| grid.show(ui, &set),
            );
            let fonts = ctx.fonts(|fonts| {
                ["Cabeçalho", "Valor", "NULL", "1"].map(|label| {
                    let font = out
                        .shapes
                        .iter()
                        .find_map(|shape| match &shape.shape {
                            egui::Shape::Text(text) if text.galley.text() == label => {
                                Some(&text.galley.job.sections[0].format.font_id)
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| panic!("missing grid label {label}"));
                    (
                        fonts.definitions().families[&font.family][0].clone(),
                        font.size,
                    )
                })
            });
            out.drop_without_applying_deltas();
            fonts
        };

        let original = render_fonts(&mut grid);
        grid.pick((1, 0), Axis::Cell, false, false);
        let mut prefs = theme::FontPreferences {
            general: theme::FontChoice::JetBrainsMonoNl,
            ..Default::default()
        };
        theme::set_font_preferences(&ctx, prefs);
        assert_eq!(render_fonts(&mut grid), original);

        prefs.grid = theme::FontChoice::JetBrainsMono;
        theme::set_font_preferences(&ctx, prefs);
        let changed = render_fonts(&mut grid);
        for ((font, size), (previous_font, previous_size)) in changed.iter().zip(original) {
            assert_eq!(font, "JetBrains Mono");
            assert_ne!(*font, previous_font);
            assert_eq!(*size, previous_size);
        }
        assert_eq!(grid.selected_row(), Some(1));
    }

    #[test]
    fn large_grid_font_expands_rows_columns_and_the_number_gutter() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut grid = DataGrid::default();
        let mut set = ResultSet {
            columns: vec!["Nome".into(), "Tipo".into()],
            rows: vec![vec![None, None]; 10_000],
            ..Default::default()
        };
        set.rows[0] = vec![Some("João".into()), Some("Pessoa".into())];
        set.rows[1] = vec![Some("Átila".into()), None];
        let render = |grid: &mut DataGrid| {
            let mut gutter = 0.0;
            let out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(600., 240.))),
                    ..Default::default()
                },
                |ui| {
                    gutter = required_row_number_width(ui, set.rows.len());
                    grid.show(ui, &set);
                },
            );
            let glyphs = ["Nome", "João", "Átila", "Pessoa"].map(|label| {
                out.shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => {
                            let rect = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                            assert!(shape.clip_rect.contains_rect(rect), "{label}: {rect:?}");
                            Some(rect)
                        }
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("missing grid label {label}"))
            });
            out.drop_without_applying_deltas();
            (gutter, glyphs)
        };

        let (old_gutter, old_glyphs) = render(&mut grid);
        let prefs = theme::FontPreferences {
            grid: theme::FontChoice::JetBrainsMono,
            grid_style: theme::FontStyle {
                size: Some(theme::FontStyle::MAX_SIZE),
                weight: theme::FontWeight::Light,
            },
            ..Default::default()
        };
        theme::set_font_preferences(&ctx, prefs);
        let (gutter, [header, first, second, other_col]) = render(&mut grid);
        assert!(gutter > old_gutter);
        assert!(header.bottom() < first.top());
        assert!(first.bottom() < second.top());
        assert!(second.top() - first.top() > old_glyphs[2].top() - old_glyphs[1].top());
        assert!(other_col.left() - first.left() > old_glyphs[3].left() - old_glyphs[1].left());
    }

    #[test]
    fn visible_cells_batch_but_scrolling_preserves_the_gutter_clip() {
        let ctx = Context::default();
        theme::install(&ctx);
        let set = ResultSet {
            columns: (0..8).map(|i| format!("col{i}")).collect(),
            rows: vec![vec![Some("célula".into()); 8]; 100],
            ..Default::default()
        };
        let mut grid = DataGrid::default();
        let render = |grid: &mut DataGrid| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(400., 240.))),
                    ..Default::default()
                },
                |ui| grid.show(ui, &set),
            )
        };
        frame(&ctx, &mut grid, &set, vec![]);
        let mut before = render(&mut grid);
        let cells = before
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "célula"))
            .count();
        let meshes = ctx.tessellate(std::mem::take(&mut before.shapes), before.pixels_per_point);
        assert!(cells >= 30 && meshes.len() < cells / 2);
        before.drop_without_applying_deltas();
        grid.select_all();
        let mut selected = render(&mut grid);
        let meshes = ctx.tessellate(
            std::mem::take(&mut selected.shapes),
            selected.pixels_per_point,
        );
        assert!(meshes.len() < cells / 2);
        selected.drop_without_applying_deltas();
        frame(
            &ctx,
            &mut grid,
            &set,
            vec![
                Event::PointerMoved(pos2(200., 200.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(-25., 0.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        for _ in 0..8 {
            frame(&ctx, &mut grid, &set, vec![]);
        }
        let after = render(&mut grid);
        let first = after.shapes.iter().find(|s| {
            matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "célula" && t.pos.x < GUTTER)
        }).expect("partly hidden first column");
        assert_eq!(first.clip_rect.left(), GUTTER);
        assert!(first.clip_rect.top() >= HEADER);
        after.drop_without_applying_deltas();
    }

    #[test]
    fn virtualizes_both_axes_and_keeps_headers_visible_after_scrolling() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut grid = DataGrid::default();
        let mut set = ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: (0..24).map(|i| format!("col{i}")).collect(),
            rows: (0..1000)
                .map(|r| vec![Some(format!("valor{r}")); 24])
                .collect(),
        };
        let viewport = vec2(400., 240.);
        let render = |grid: &mut DataGrid, set: &ResultSet| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), viewport)),
                ..Default::default()
            };
            let frame = ctx.run_ui(input, |ui| grid.show(ui, set));
            let labels = frame
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            frame.drop_without_applying_deltas();
            labels
        };
        let before = render(&mut grid, &set);
        // Count visible cells, header and row numbers. Scrolling can leave a
        // partially visible row and column at the leading edges as well.
        let min_width = grid.widths.iter().copied().fold(f32::INFINITY, f32::min);
        let cols = ((viewport.x - GUTTER) / min_width).ceil() as usize;
        let rows = ((viewport.y - HEADER) / ROW).ceil() as usize;
        assert!(before.iter().any(|s| s == "col0"));
        assert!(before.iter().any(|s| s == "valor0"));
        assert!(before.len() <= (cols + 1) * (rows + 1), "{before:?}");
        frame(
            &ctx,
            &mut grid,
            &set,
            vec![
                Event::PointerMoved(pos2(100., 100.)),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(-900., -900.),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        for _ in 0..8 {
            render(&mut grid, &set);
        }
        let after = render(&mut grid, &set);
        assert!(after.iter().any(|s| s.starts_with("col")));
        assert!(after.iter().any(|s| s.starts_with("valor")));
        assert!(
            !after.iter().any(|s| s == "col0" || s == "valor0"),
            "{after:?}"
        );
        assert!(after.len() <= (cols + 2) * (rows + 2), "{after:?}");
        set.rows.clear();
        let empty = render(&mut grid, &set);
        assert!(empty.iter().any(|s| s == "col0"));
        assert!(empty.iter().any(|s| s == "Nenhuma linha retornada"));
    }
}

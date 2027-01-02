//! A SQL editor with a fixed line-number gutter and independent tab state.

mod brackets;
mod completion;
#[cfg(test)]
mod completion_tests;
mod diagnostics;
mod dialect;
mod edit;
mod format_edit;
#[cfg(test)]
mod highlight_tests;
mod indent;
mod layout;
mod metadata;
mod navigation;
mod pairs;
mod popup;
mod relations;
mod script;
mod search;
mod sql;
mod syntax;
mod tools;
mod undo;

pub use completion::join::{JoinSite, JoinSource};
pub use diagnostics::CompilerDiagnostic;
pub use layout::ReadOnlyLayout;
pub use metadata::CatalogRequest;
pub use navigation::ObjectLink;
pub use script::{ProjectSearch, format_sql, script_parts};
pub use sql::{execution_warning, has_unfiltered_write, tokens};
pub use syntax::{highlight, highlight_for, highlight_with_font};

use database::{Catalog, Engine};
use egui::{
    Align2, Frame, Id, Layout, ScrollArea, Shape, Stroke, TextEdit, Ui, UiBuilder, pos2,
    text::{CCursor, CCursorRange},
    vec2,
};
use layout::Document;
use std::{
    fmt,
    ops::{Deref, DerefMut},
    sync::{
        Arc, Weak,
        atomic::{AtomicU64, Ordering},
    },
};
use theme::Palette;
use undo::UndoOwner;

const PADDING: i8 = 9;
const FONT_SIZE: f32 = 13.0;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EditorText(Arc<String>);

impl EditorText {
    /// Share the current revision with recovery or a file-writing worker.
    pub fn snapshot(&self) -> Arc<String> {
        Arc::clone(&self.0)
    }

    /// Observe revision identity without retaining or copying its text.
    pub fn revision(&self) -> Weak<String> {
        Arc::downgrade(&self.0)
    }

    fn into_string(self) -> String {
        Arc::unwrap_or_clone(self.0)
    }
}

impl From<Arc<String>> for EditorText {
    fn from(text: Arc<String>) -> Self {
        Self(text)
    }
}

impl From<String> for EditorText {
    fn from(text: String) -> Self {
        Self(Arc::new(text))
    }
}

impl From<&String> for EditorText {
    fn from(text: &String) -> Self {
        text.as_str().into()
    }
}

impl From<&str> for EditorText {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl Deref for EditorText {
    type Target = String;

    fn deref(&self) -> &String {
        &self.0
    }
}

impl DerefMut for EditorText {
    fn deref_mut(&mut self) -> &mut String {
        Arc::make_mut(&mut self.0)
    }
}

impl<T: AsRef<str> + ?Sized> PartialEq<T> for EditorText {
    fn eq(&self, other: &T) -> bool {
        self.as_str() == other.as_ref()
    }
}

impl PartialEq<EditorText> for String {
    fn eq(&self, other: &EditorText) -> bool {
        other == self
    }
}

impl PartialEq<EditorText> for &str {
    fn eq(&self, other: &EditorText) -> bool {
        other == self
    }
}

impl fmt::Display for EditorText {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(formatter)
    }
}

pub struct SqlEditor {
    pub text: EditorText,
    pub auto_indent: bool,
    pending_indent: Option<format_edit::Pending>,
    indent_feedback: Option<&'static str>,
    pub auto_pairs: bool,
    block_fields: Option<format_edit::Fields>,
    engine: Engine,
    oracle_legacy: bool,
    id: Id,
    focus: bool,
    selection: CCursorRange,
    restore_cursor: bool,
    position: (usize, usize),
    highlighted: Option<Document>,
    view_revision: Weak<String>,
    evicted_source: Option<EditorText>,
    undo: UndoOwner,
    brackets: brackets::Brackets,
    tools: tools::Tools,
    completion: Option<completion::Completion>,
    demand: metadata::Demand,
    pub connecting: bool,
    pub catalog_failed: bool,
    link_gesture: navigation::Gesture,
    complete_after: Option<f64>,
    reveal_cursor: bool,
    passive_text_rect: Option<egui::Rect>,
    diagnostics: Vec<CompilerDiagnostic>,
    current_diagnostic: usize,
    diagnostic_width: usize,
}

impl Default for SqlEditor {
    fn default() -> Self {
        Self::new("")
    }
}

impl SqlEditor {
    pub fn new(text: impl Into<EditorText>) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let text = text.into();
        Self {
            text,
            auto_indent: false,
            pending_indent: None,
            indent_feedback: None,
            auto_pairs: false,
            block_fields: None,
            engine: Engine::default(),
            oracle_legacy: false,
            id: Id::unique(("sql-editor", NEXT_ID.fetch_add(1, Ordering::Relaxed))),
            focus: false,
            selection: CCursorRange::default(),
            restore_cursor: false,
            position: (1, 1),
            highlighted: None,
            view_revision: Weak::new(),
            evicted_source: None,
            undo: Default::default(),
            brackets: Default::default(),
            tools: Default::default(),
            completion: None,
            demand: Default::default(),
            connecting: false,
            catalog_failed: false,
            link_gesture: Default::default(),
            complete_after: None,
            reveal_cursor: false,
            passive_text_rect: None,
            diagnostics: Vec::new(),
            current_diagnostic: 0,
            diagnostic_width: 0,
        }
    }

    /// Switch the tab's dialect even before its catalog has loaded.
    pub fn set_engine(&mut self, engine: Engine) {
        self.set_dialect(engine, false);
    }

    pub fn set_dialect(&mut self, engine: Engine, oracle_legacy: bool) {
        let oracle_legacy = engine == Engine::Oracle && oracle_legacy;
        if self.engine != engine || self.oracle_legacy != oracle_legacy {
            self.pending_indent = None;
            self.block_fields = None;
            self.engine = engine;
            self.oracle_legacy = oracle_legacy;
            self.tools.search.engine = engine;
            self.dismiss_completion();
            self.demand = Default::default();
            self.link_gesture = Default::default();
            self.highlighted = None;
            self.brackets = Default::default();
            self.evicted_source = None;
            self.diagnostics.clear();
        }
    }

    /// Explicit selections can span multiple statements.
    pub fn current_sql(&self) -> String {
        if !self.selection.is_empty() {
            return self.selection.slice_str(&self.text).trim_ascii().to_owned();
        }
        sql::statement_for(self.engine, &self.text, self.cursor_byte()).to_owned()
    }

    pub fn insert_snippet(&mut self, text: &str) {
        let [a, b] = self.selection_indices();
        let to_byte = |offset| {
            self.text
                .char_indices()
                .nth(offset)
                .map_or(self.text.len(), |(idx, _)| idx)
        };
        let range = to_byte(a.min(b))..to_byte(a.max(b));
        self.text.replace_range(range, text);
        let end = a.min(b) + text.chars().count();
        self.restore_selection([end, end]);
        self.request_focus();
    }

    fn cursor_byte(&self) -> usize {
        self.text
            .char_indices()
            .nth(self.selection.primary.index.0)
            .map_or(self.text.len(), |(byte, _)| byte)
    }

    /// One-based line and column in Unicode scalar values.
    pub fn cursor(&self) -> (usize, usize) {
        self.position
    }

    /// Zero-based character offsets in [anchor, caret] order.
    pub fn selection_indices(&self) -> [usize; 2] {
        [
            self.selection.secondary.index.0,
            self.selection.primary.index.0,
        ]
    }

    /// Restore the selection even before this tab has been displayed.
    pub fn restore_selection(&mut self, indices: [usize; 2]) {
        self.block_fields = None;
        self.demand = Default::default();
        self.link_gesture = Default::default();
        let extent = indices[0].max(indices[1]);
        let len = self.text.chars().take(extent).count();
        let [anchor, caret] = indices.map(|index| CCursor::new(index.min(len)));
        self.selection = CCursorRange::two(anchor, caret);
        self.restore_cursor = true;
        self.reveal_cursor = true;
    }

    pub fn request_focus(&mut self) {
        self.dismiss_completion();
        self.passive_text_rect = None;
        self.focus = true;
    }

    /// Logical screen coordinates of the visible text body when pointer
    /// movement alone cannot change the UI. Recomputed on every display.
    pub fn passive_text_rect(&self) -> Option<egui::Rect> {
        self.passive_text_rect
    }

    /// Hide transient interaction state while retaining the prepared view.
    pub fn deactivate_view(&mut self) {
        self.pending_indent = None;
        self.block_fields = None;
        self.passive_text_rect = None;
        self.dismiss_completion();
        self.demand = Default::default();
        self.link_gesture = Default::default();
        if let Some(doc) = &mut self.highlighted {
            doc.pause_analysis(&mut self.brackets);
        }
    }

    /// Estimate allocations attributable to the prepared view.
    pub fn view_cache_bytes(&self) -> usize {
        self.highlighted
            .as_ref()
            .map_or(0, |doc| doc.cache_bytes() + self.brackets.cache_bytes())
    }

    pub fn view_cache_ready(&self) -> bool {
        self.view_revision.as_ptr() == Arc::as_ptr(&self.text.0)
            && self.highlighted.as_ref().is_some_and(Document::cache_ready)
    }

    /// Keep native editing state, selection and scroll position.
    pub fn evict_view_cache(&mut self) {
        if let Some(doc) = self.highlighted.take() {
            self.brackets = Default::default();
            // The unchanged buffer shares its allocation with the snapshot.
            // A change during inactivity still invalidates a scoped search.
            self.evicted_source = ((self.tools.needs_text_snapshot()
                || !self.diagnostics.is_empty())
                && doc.matches(&self.text))
            .then(|| self.text.clone());
        }
    }

    pub fn dismiss_completion(&mut self) {
        self.completion = None;
        self.complete_after = None;
        self.demand.dismiss_completion();
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.show_with_catalog(ui, None);
    }

    /// Width shared with the result grid beneath this editor.
    pub fn line_number_width(&self, ui: &Ui) -> f32 {
        let lines = self
            .highlighted
            .as_ref()
            .filter(|_| self.view_revision.as_ptr() == Arc::as_ptr(&self.text.0))
            .map_or_else(
                || self.text.bytes().filter(|&byte| byte == b'\n').count() + 1,
                Document::count,
            );
        let digits = lines.ilog10() as f32 + 1.0;
        let font = theme::editor_text_font(ui, FONT_SIZE);
        let digit_width = ui.fonts_mut(|fonts| {
            ('0'..='9')
                .map(|digit| fonts.glyph_width(&font, digit))
                .fold(0.0, f32::max)
        });
        let digit_width = digit_width.ceil().max(8.0 * (font.size / FONT_SIZE));
        (18.0 + digits * digit_width).max(theme::NUMBER_GUTTER_MIN_WIDTH)
    }

    /// Synchronize the source and pick up lexical analysis for this revision.
    pub fn prepare_view(&mut self, ctx: &egui::Context, catalog: Option<&Catalog>) {
        if let Some(catalog) = catalog {
            self.set_dialect(catalog.engine, catalog.oracle_legacy);
        }
        if self.view_revision.as_ptr() != Arc::as_ptr(&self.text.0) || self.highlighted.is_none() {
            let unchanged = self
                .evicted_source
                .take()
                .is_some_and(|source| source == self.text);
            if Document::sync_editor(
                &mut self.highlighted,
                &mut self.brackets,
                self.engine,
                &self.text,
                &mut self.tools.bookmarks,
            ) && !unchanged
            {
                self.text_changed();
            }
            self.view_revision = Arc::downgrade(&self.text.0);
        }
        self.highlighted
            .as_mut()
            .unwrap()
            .poll_index(ctx, self.engine, &mut self.brackets);
    }

    /// Returns a borrowed catalog target only when the user follows a link.
    pub fn show_with_catalog<'a>(
        &mut self,
        ui: &mut Ui,
        catalog: Option<&'a Catalog>,
    ) -> Option<ObjectLink<'a>> {
        self.show_with_gutter(ui, catalog, 0.0)
    }

    /// Use the result grid's gutter width as a minimum when both views share a divider.
    pub fn show_with_gutter<'a>(
        &mut self,
        ui: &mut Ui,
        catalog: Option<&'a Catalog>,
        min_gutter_width: f32,
    ) -> Option<ObjectLink<'a>> {
        self.passive_text_rect = None;
        self.undo.prepare(ui.ctx(), self.id, &self.text);
        self.prepare_view(ui.ctx(), catalog);
        if !self.auto_pairs {
            self.block_fields = None;
        }
        let palette = Palette::for_ui(ui);
        let font = theme::editor_text_font(ui, FONT_SIZE);
        self.show_diagnostic(ui);
        let can_focus = ui.is_enabled() && ui.memory(|m| m.allows_interaction(ui.layer_id()));
        let focus_requested = can_focus && std::mem::take(&mut self.focus);
        if focus_requested {
            ui.memory_mut(|m| m.request_focus(self.id));
        }
        // TextEdit collapses selections whenever it lacks focus. Apply the
        // range before it processes the first focused frame's keystrokes.
        if self.restore_cursor && ui.memory(|m| m.has_focus(self.id)) {
            self.move_to(ui.ctx(), self.selection, None);
        }
        let keys = (can_focus
            && ui.input(|i| {
                i.events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
            }))
        .then(|| shortcuts::bindings(ui.ctx()));
        self.poll_indent(ui.ctx(), can_focus);
        self.show_tools(ui, can_focus, keys.as_deref());
        if self.auto_pairs && can_focus && ui.memory(|m| m.has_focus(self.id)) {
            self.pair_input(ui);
        }
        let (_, area) = ui.allocate_space(ui.available_size());
        let gutter = self
            .line_number_width(ui)
            .max(min_gutter_width)
            .min(area.width());
        let mut body = area;
        body.min.x += gutter;
        let painter = ui.painter_at(area);
        let line_bg = painter.add(Shape::Noop);
        let markers = ui.painter_at(body);
        let marks = markers.add(Shape::Noop);
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(egui::Align::Min)),
        );
        child.shrink_clip_rect(body);
        let mut input = self.completion_input(ui, can_focus);
        let translated = keys.as_deref().is_some_and(|keys| {
            ui.memory(|m| m.has_focus(self.id)) && tools::native::translate(ui, keys)
        });
        let previous = self.selection;
        let result = ScrollArea::both()
            .id_salt(self.id)
            .min_scrolled_height(0.0)
            .min_scrolled_width(0.0)
            .auto_shrink([false, false])
            .animated(false)
            .show_viewport(&mut child, |ui, viewport| {
                let doc = self.highlighted.as_mut().unwrap();
                let galley = doc.layout(ui, self.engine, &self.brackets, viewport);
                if !input.scroll
                    && let Some(out) = doc.passive_view(ui, self.id, viewport, self.selection)
                {
                    return out;
                }
                let width = viewport.width().max(galley.size().x + 2.0 * PADDING as f32);
                let mut initial = Some(galley);
                let mut buffer = self.highlighted.as_ref().unwrap().buffer(
                    std::mem::take(&mut self.text),
                    self.selection.primary.index.0,
                );
                let mut layouter = |ui: &Ui, text: &dyn egui::TextBuffer, _: f32| {
                    // The first layout precedes event processing.
                    if let Some(galley) = initial.take() {
                        return galley;
                    }
                    // TextEdit can apply multiple mutations in one pass,
                    // even returning to its initial text after an undo.
                    Document::sync_editor(
                        &mut self.highlighted,
                        &mut self.brackets,
                        self.engine,
                        text.as_str(),
                        &mut self.tools.bookmarks,
                    );
                    self.highlighted.as_mut().unwrap().layout(
                        ui,
                        self.engine,
                        &self.brackets,
                        viewport,
                    )
                };
                let origin = ui.next_widget_position();
                let out = TextEdit::multiline(&mut buffer)
                    .id(self.id)
                    .interactive(can_focus)
                    .code_editor()
                    .font(font.clone())
                    .frame(Frame::NONE.inner_margin(PADDING))
                    .cursor_at_end(false)
                    .align(Align2::LEFT_TOP)
                    .desired_rows(1)
                    .min_size(vec2(width, viewport.height()))
                    .layouter(&mut layouter)
                    .show(ui);
                self.text = buffer.text;
                self.highlighted
                    .as_mut()
                    .unwrap()
                    .remember_view(ui, origin, viewport, &out);
                if input.scroll {
                    let mut target = popup::anchor(&out, self.selection);
                    if let Some(mark) = self.diagnostic_rect(&out)
                        && mark.expand(1.).contains(target.center())
                    {
                        // Keep the reported position visible even for a token wider than the viewport.
                        let margin = f32::from(PADDING) + ui.spacing().scroll.bar_width;
                        target.max.x = mark
                            .right()
                            .min(target.left() + (viewport.width() - 2. * margin).max(0.));
                        target = target.expand(margin);
                    }
                    ui.scroll_to_rect(target, None);
                }
                out
            });
        let mut out = result.inner;
        if translated {
            tools::native::consume_translated(ui);
        }
        if out.response.changed() {
            self.text_changed();
        }
        self.undo.remember(ui.ctx(), &mut out.state, &self.text);
        out.response.context_menu(|ui| self.tools_menu(ui));
        // The click that opened the tab can clear focus while TextEdit is rendered.
        if can_focus
            && (std::mem::take(&mut self.focus)
                || focus_requested
                || (input.on_popup && out.response.lost_focus()))
        {
            // A toolbar click makes TextEdit collapse the range set by the
            // command. Restore it before reading the newly focused state.
            if !out.response.has_focus() && !self.selection.is_empty() {
                out.state.cursor.set_char_range(Some(self.selection));
                out.state.clone().store(ui.ctx(), self.id);
                ui.ctx().request_repaint();
            }
            out.response.request_focus();
        }
        let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if !can_focus || !out.response.has_focus() || escape {
            self.link_gesture = Default::default();
            self.demand = Default::default();
        } else if ui.input(|i| i.pointer.any_pressed())
            || out.state.cursor.char_range().is_some_and(|range| {
                self.highlighted.as_ref().unwrap().clamp_range(range) != previous
            })
        {
            self.demand = Default::default();
        }
        if catalog.is_none() {
            self.link_gesture = Default::default();
            self.demand.disconnect();
        }
        let link = catalog
            .filter(|_| can_focus && !escape)
            .and_then(|catalog| {
                if out.response.has_focus()
                    && let Some(action) = self.demand.resume(catalog)
                {
                    match action {
                        metadata::Retry::Complete(manual) => input.resumed = Some(manual),
                        metadata::Retry::Follow(byte) => {
                            return navigation::follow(catalog, &self.text, byte, &mut self.demand);
                        }
                    }
                }
                navigation::interact(
                    ui,
                    &mut out,
                    result.inner_rect,
                    previous,
                    catalog,
                    &mut self.demand,
                    &mut self.link_gesture,
                )
            });
        let doc = self.highlighted.as_ref().unwrap();
        if out.response.has_focus()
            && let Some(range) = out.state.cursor.char_range()
        {
            // Retain the selection while the user clicks the Run button.
            self.selection = doc.clamp_range(range);
            self.restore_cursor = false;
        } else if self.restore_cursor && input.scroll {
            out.state.cursor.set_char_range(Some(self.selection));
            out.state.clone().store(ui.ctx(), self.id);
        }
        if previous != self.selection {
            self.demand = Default::default();
            self.tools.cursor_moved(self.selection);
        }
        let caret = doc.layout_cursor(self.selection.primary);
        self.position = (caret.row + 1, caret.column.0 + 1);
        let divider = Stroke::new(1.0, palette.line);
        painter.line_segment([body.left_top(), body.left_bottom()], divider);
        let blurred = (!out.response.has_focus() && !self.selection.is_empty()).then(|| {
            self.selection
                .sorted_cursors()
                .map(|c| doc.layout_cursor(c))
        });
        let rows = &out.galley.rows;
        let y = out.galley_pos.y;
        let start = rows.partition_point(|r| y + r.rect().bottom() < area.top());
        markers.set(marks, self.markers(&out, start, result.inner_rect, palette));
        if let Some(mark) = self.diagnostic_rect(&out) {
            let clip = result.inner_rect.intersect(out.text_clip_rect);
            if clip.intersects(mark) {
                let at = pos2(mark.left(), mark.bottom() - 2.);
                let pen = ui.painter_at(clip);
                pen.add(Shape::line(
                    vec![at - vec2(0., 3.), at, pos2(mark.right(), at.y)],
                    Stroke::new(2., palette.danger),
                ));
            }
        }
        let bookmark_target = if can_focus {
            let margin = egui::Rect::from_min_max(
                area.left_top(),
                pos2(
                    (area.left() + 14.).min(body.left()),
                    result.inner_rect.bottom(),
                ),
            );
            self.bookmark_target(ui, &out, margin)
        } else {
            None
        };
        for (index, row) in rows.iter().enumerate().skip(start) {
            let mut bounds = row.rect().translate(out.galley_pos.to_vec2());
            if bounds.top() >= result.inner_rect.bottom() {
                break;
            }
            let error_line = self
                .diagnostics
                .get(self.current_diagnostic)
                .is_some_and(|d| d.line == index + 1);
            let active = index == caret.row && out.response.has_focus();
            if active && self.selection.is_empty() {
                bounds.min.x = area.left();
                bounds.max.x = result.inner_rect.right();
                painter.set(
                    line_bg,
                    Shape::rect_filled(
                        bounds,
                        0.0,
                        if error_line {
                            palette.danger.gamma_multiply(0.10)
                        } else {
                            palette.accent.gamma_multiply(0.06)
                        },
                    ),
                );
            } else if let Some([from, to]) = blurred
                && (from.row..=to.row).contains(&index)
            {
                // egui only highlights the selection while editing. Keep a
                // muted highlight when it's still the target of Run.
                if index == to.row {
                    bounds.max.x = bounds.min.x + row.x_offset(to.column);
                }
                if index == from.row {
                    bounds.min.x += row.x_offset(from.column);
                }
                if bounds.intersects(result.inner_rect) {
                    painter.rect_filled(
                        bounds.intersect(result.inner_rect),
                        0.0,
                        palette.accent.gamma_multiply(0.13),
                    );
                }
            }
            if error_line {
                painter.circle_filled(
                    pos2(area.left() + 5., bounds.center().y),
                    3.,
                    palette.danger,
                );
            }
            let marked = self.tools.bookmarks.contains(&index);
            if marked || bookmark_target == Some(index) {
                let at = pos2(
                    area.left() + if error_line { 11. } else { 5. },
                    bounds.center().y,
                );
                painter.rect_filled(
                    egui::Rect::from_center_size(at, vec2(5., 11.)),
                    1.,
                    if marked {
                        palette.accent
                    } else {
                        palette.accent.gamma_multiply(0.3)
                    },
                );
            }
            painter.text(
                pos2(body.left() - 9.0, bounds.center().y),
                Align2::RIGHT_CENTER,
                (index + 1).to_string(),
                font.clone(),
                if error_line {
                    palette.danger
                } else if active {
                    palette.accent
                } else {
                    palette.muted
                },
            );
        }
        let mut text_rect = out
            .text_clip_rect
            .intersect(out.response.interact_rect)
            .intersect(result.inner_rect)
            .intersect(ui.clip_rect());
        let scroll = &ui.spacing().scroll;
        // Floating bars can overlay the inner rect even while faded out.
        let reserve = scroll.bar_width + scroll.bar_inner_margin + scroll.bar_outer_margin;
        text_rect.max.x = text_rect.max.x.min(result.inner_rect.right() - reserve);
        text_rect.max.y = text_rect.max.y.min(result.inner_rect.bottom() - reserve);
        let passive = out.response.hovered()
            && !ui.visuals().text_cursor.preview
            && ui.input(|i| {
                i.modifiers.is_none()
                    && !i.pointer.any_down()
                    && i.pointer.hover_pos().is_some_and(|p| text_rect.contains(p))
            });
        if self.block_fields.is_some() && !self.in_generated_field() {
            self.block_fields = None;
        }
        if input.typed_bytes > 0
            && out.response.changed()
            && out.response.has_focus()
            && (input.block_space && self.expand_block(ui.ctx(), input.typed_bytes)
                || self.auto_indent && self.try_indent(ui.ctx(), input.typed_bytes))
        {
            ui.ctx().request_discard("layout after SQL edit");
        } else {
            self.show_completion(ui, out, input, previous, catalog);
        }
        self.lock_completion_keys(ui);
        if self.view_revision.as_ptr() != Arc::as_ptr(&self.text.0)
            && self
                .highlighted
                .as_ref()
                .is_some_and(|doc| doc.matches(&self.text))
        {
            self.view_revision = Arc::downgrade(&self.text.0);
        }
        if passive
            && self.completion.is_none()
            && !self.demand.completing()
            && self.complete_after.is_none()
            && ui.output(|o| o.cursor_icon == egui::CursorIcon::Text)
        {
            self.passive_text_rect = Some(text_rect);
        }
        link
    }
}

#[rustfmt::skip]
const KEYWORDS: &[&str] = &[
    "ALL", "ALTER", "ANALYZE", "AND", "ANY", "ARRAY", "AS", "ASC", "AUTHORIZATION", "BEGIN",
    "BETWEEN", "BY", "CALL", "CASCADE", "CASE", "CAST", "CHECK", "CHECKPOINT", "COLLATE",
    "COLLATION", "COLUMN", "COMMIT", "CONCURRENTLY", "CONFLICT", "CONSTRAINT", "COPY",
    "CREATE", "CROSS", "CURRENT_CATALOG", "CURRENT_DATE", "CURRENT_ROLE",
    "CURRENT_SCHEMA", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "DATABASE", "DECLARE",
    "DEFAULT", "DEFERRABLE", "DELETE", "DESC", "DESCRIBE", "DISTINCT", "DO", "DOMAIN", "DROP", "ELSE", "END",
    "EXCEPT", "EXCEPTION", "EXECUTE", "EXISTS", "EXPLAIN", "EXTENSION", "FALSE", "FETCH",
    "FILTER", "FIRST", "FOR", "FOREIGN", "FREEZE", "FROM", "FULL", "FUNCTION", "GENERATED", "GRANT",
    "GROUP", "HAVING", "IDENTITY", "IF", "ILIKE", "IN", "INDEX", "INHERITS", "INITIALLY", "INNER", "INSERT",
    "INTERSECT", "INTERVAL", "INTO", "IS", "JOIN", "KEY", "LANGUAGE", "LAST", "LATERAL", "LEFT",
    "LIKE", "LIMIT", "LISTEN", "LOCALTIME", "LOCALTIMESTAMP", "LOCK", "MATERIALIZED", "MERGE",
    "NATURAL", "NEXT", "NOT", "NOTHING",
    "NOTIFY", "NULL", "NULLIF", "NULLS", "OFFSET", "ON", "ONLY", "OR", "ORDER", "OUTER", "OVER",
    "PARTITION", "PLACING", "PREPARE", "PRIMARY", "PROCEDURE", "RAISE", "RECURSIVE", "REFERENCES", "REFRESH",
    "RENAME", "REPLACE", "RETURNING", "RETURNS", "REVOKE", "RIGHT", "ROLE", "ROLLBACK", "ROW",
    "ROWS", "RULE", "SAVEPOINT", "SCHEMA", "SELECT", "SEQUENCE", "SESSION_USER", "SET", "SHOW",
    "STORED", "SYMMETRIC", "TABLE", "TABLESAMPLE", "THEN", "TO", "TRANSACTION", "TRIGGER", "TRUE", "TRUNCATE", "TYPE",
    "UNION", "UNIQUE", "UNLOGGED", "UPDATE", "USER", "USING", "VACUUM", "VALUES", "VARIADIC", "VERBOSE", "VIEW",
    "VIRTUAL", "WHEN", "WHERE", "WINDOW", "WITH", "WITHOUT", "ZONE",
];

#[cfg(test)]
fn test_context() -> egui::Context {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    ctx
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers, RawInput, Rect};

    #[test]
    fn recovery_snapshots_share_text_until_the_editor_changes() {
        let original = Arc::new("select 'á';".to_owned());
        let mut editor = SqlEditor::new(Arc::clone(&original));
        assert!(Arc::ptr_eq(&original, &editor.text.snapshot()));
        let revision = editor.text.revision();
        editor.text.push_str("\nselect '🐻';");
        assert!(!revision.ptr_eq(&editor.text.revision()));
        assert_eq!(&*original, "select 'á';");
        assert_eq!(editor.text, "select 'á';\nselect '🐻';");
    }

    #[test]
    fn passive_pointer_area_excludes_gutter_controls_scrollbars_and_popup() {
        let ctx = test_context();
        let mut editor = SqlEditor::new("select 1;\n".repeat(120));
        editor.request_focus();
        let run = |editor: &mut SqlEditor, pos, modifiers, key| {
            let mut events = vec![Event::PointerMoved(pos), Event::ModifiersChanged(modifiers)];
            if let Some(key) = key {
                events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                });
            }
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(640., 260.))),
                    events,
                    ..Default::default()
                },
                |ui| editor.show(ui),
            )
            .drop_without_applying_deltas();
            editor.passive_text_rect()
        };
        let body = pos2(100., 120.);
        run(&mut editor, body, Modifiers::NONE, None);
        let rect = run(&mut editor, body, Modifiers::NONE, None).unwrap();
        assert!(rect.contains(body));
        for pos in [pos2(10., 60.), pos2(638., 80.), pos2(250., 258.)] {
            assert!(!rect.contains(pos));
            assert!(run(&mut editor, pos, Modifiers::NONE, None).is_none());
        }
        assert!(run(&mut editor, body, Modifiers::CTRL, None).is_none());
        assert!(run(&mut editor, body, Modifiers::CTRL, Some(Key::Space)).is_none());
        assert!(editor.completion.is_some());
        editor.dismiss_completion();
        editor.open_search();
        run(&mut editor, body, Modifiers::NONE, None);
        let search = run(&mut editor, body, Modifiers::NONE, None).unwrap();
        assert!(search.top() > rect.top());
        editor.deactivate_view();
        assert!(editor.passive_text_rect().is_none());
        assert!(editor.highlighted.is_some());
    }

    #[test]
    fn suspending_a_large_tab_releases_layout_and_keeps_paste_undo_redo() {
        let ctx = test_context();
        let mut editor = SqlEditor::new("select 1;");
        editor.restore_selection([9; 2]);
        editor.request_focus();
        let frame = |editor: &mut SqlEditor, events| {
            ctx.run_ui(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ui| editor.show(ui),
            )
            .drop_without_applying_deltas();
        };
        let key = |key| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        frame(&mut editor, vec![]);
        let pasted = "\r\nselect 'água';".repeat(8500);
        frame(&mut editor, vec![Event::Paste(pasted.clone())]);
        assert_eq!(editor.text, format!("select 1;{pasted}"));
        editor.deactivate_view();
        assert!(editor.view_cache_ready());
        assert_ne!(editor.view_cache_bytes(), 0);
        editor.evict_view_cache();
        assert!(editor.highlighted.is_none());
        assert_eq!(editor.selection_indices(), [editor.text.chars().count(); 2]);
        editor.request_focus();
        frame(&mut editor, vec![key(Key::Z)]);
        assert_eq!(editor.text, "select 1;");
        frame(&mut editor, vec![key(Key::Y)]);
        assert_eq!(editor.text, format!("select 1;{pasted}"));
    }

    #[test]
    fn dropping_a_tab_releases_its_persisted_undo_stack() {
        let ctx = test_context();
        let mut editor = SqlEditor::new("select 1;");
        let id = editor.id;
        editor.request_focus();
        ctx.run_ui(Default::default(), |ui| editor.show(ui))
            .drop_without_applying_deltas();
        let undo = || {
            egui::text_edit::TextEditState::load(&ctx, id)
                .unwrap()
                .undoer()
        };
        let different = (CCursorRange::default(), "select 2;".to_owned());
        assert!(undo().has_undo(&different));
        drop(editor);
        assert!(!undo().has_undo(&different));
    }

    #[test]
    fn operators_render_as_individual_characters() {
        let ctx = test_context();
        ctx.run_ui(Default::default(), |ui| {
            let glyph = |text: &str, i: usize| {
                let galley = ui.fonts_mut(|fonts| fonts.layout_job(highlight(text, true)));
                galley.rows[0].glyphs[i].uv_rect.min
            };
            for op in ["<=", ">=", "!=", "<>", "->", "=>", "::", "||", "--", "/*"] {
                for (i, ch) in op.chars().enumerate() {
                    let isolated = format!("{}{ch}", " ".repeat(i));
                    assert_eq!(glyph(op, i), glyph(&isolated, i), "{op} at {i}");
                }
            }
        })
        .drop_without_applying_deltas();
    }

    #[test]
    fn changing_the_editor_font_rebuilds_visible_rows_and_preserves_the_selection() {
        let ctx = test_context();
        let sql = "select WWWWWWWWWW;\n".repeat(200);
        let mut editor = SqlEditor::new(sql.clone());
        editor.restore_selection([17, 7]);
        editor.request_focus();
        let frame = |editor: &mut SqlEditor| {
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(600., 200.))),
                    ..Default::default()
                },
                |ui| editor.show(ui),
            );
            let text = |prefix: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|clipped| match &clipped.shape {
                        Shape::Text(text) if text.galley.text().starts_with(prefix) => Some(text),
                        _ => None,
                    })
                    .unwrap()
            };
            let body = &text("select WWWW").galley;
            let gutter = &text("1").galley;
            let font = body.job.sections[0].format.font_id.clone();
            assert_eq!(font, gutter.job.sections[0].format.font_id);
            let width = body.rows[0].size.x;
            let row_height = body.rows[1].pos.y - body.rows[0].pos.y;
            output.drop_without_applying_deltas();
            (font, width, row_height)
        };

        let (original_font, original_width, original_height) = frame(&mut editor);
        assert_eq!(original_font.family, theme::editor_font().family);
        assert_eq!(original_font.size, 14.);
        assert!((original_height - 20. * 14. / FONT_SIZE).abs() <= 1.);
        assert!(editor.view_cache_ready());
        let mut prefs = theme::FontPreferences {
            editor: theme::FontChoice::Proportional,
            ..Default::default()
        };
        theme::set_font_preferences(&ctx, prefs);
        let (chosen_font, chosen_width, _) = frame(&mut editor);
        assert_ne!(chosen_font, original_font);
        assert_ne!(chosen_width, original_width);

        for size in [10, 24] {
            prefs.editor_style.size = Some(size);
            theme::set_font_preferences(&ctx, prefs);
            let (font, _, row_height) = frame(&mut editor);
            assert_eq!(font.size, f32::from(size));
            assert!((row_height - 20.0 * (font.size / FONT_SIZE)).abs() <= 1.0);
        }

        prefs.editor = theme::FontChoice::JetBrainsMono;
        theme::set_font_preferences(&ctx, prefs);
        let light = frame(&mut editor).0;
        prefs.editor_style.weight = theme::FontWeight::Bold;
        theme::set_font_preferences(&ctx, prefs);
        let bold = frame(&mut editor).0;
        assert_eq!(bold.size, light.size);
        assert_ne!(bold.family, light.family);

        assert_eq!(editor.selection_indices(), [17, 7]);
        assert_eq!(editor.text, sql);

        theme::set_font_preferences(&ctx, theme::FontPreferences::default());
        assert_eq!(
            frame(&mut editor),
            (original_font, original_width, original_height)
        );
    }

    #[test]
    fn highlights_preserve_utf8_and_change_with_theme() {
        let sql = "SELECT 'água', f(1), $tag$;\n$tag$ -- ç\nFROM t;";
        let light = highlight(sql, false);
        let dark = highlight(sql, true);
        assert!(KEYWORDS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(light.text, sql);
        assert_eq!(dark.text, sql);
        for job in [&light, &dark] {
            assert!(
                job.sections
                    .iter()
                    .all(|s| s.format.font_id.family == theme::editor_font().family
                        && s.format.font_id.size == 14.0
                        && s.format.line_height == Some(20.0 * (14.0 / FONT_SIZE)))
            );
        }
        assert_ne!(
            light.sections[0].format.color,
            dark.sections[0].format.color
        );
        assert_ne!(
            light.sections[0].format.color,
            light.sections[2].format.color
        );
    }

    #[test]
    fn changing_only_weight_updates_the_visible_glyphs_in_cached_tabs() {
        let ctx = test_context();
        let sql = "SELECT 'WWWWMMMM';\n".repeat(200);
        let mut active = SqlEditor::new(sql.clone());
        let mut inactive = SqlEditor::new(sql);
        let mut prefs = theme::FontPreferences::default();

        let render = |editor: &mut SqlEditor| {
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(600., 200.))),
                    ..Default::default()
                },
                |ui| editor.show(ui),
            );
            let body = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    Shape::Text(text) if text.galley.text().starts_with("SELECT 'WWWWMMMM'") => {
                        Some(&text.galley)
                    }
                    _ => None,
                })
                .unwrap();
            let atlas = ctx.fonts(|fonts| fonts.image());
            let mut coverage = 0_u32;
            for glyph in &body.rows[0].glyphs {
                let [left, top] = glyph.uv_rect.min.map(usize::from);
                let [right, bottom] = glyph.uv_rect.max.map(usize::from);
                for y in top..bottom {
                    for x in left..right {
                        coverage += u32::from(atlas[(x, y)].a());
                    }
                }
            }
            output.drop_without_applying_deltas();
            coverage
        };

        let default_coverage = render(&mut active);
        prefs.editor_style.weight = theme::FontWeight::Light;
        theme::set_font_preferences(&ctx, prefs);
        let light = render(&mut active);
        assert!(light > 0);
        assert_eq!(light, default_coverage);
        assert_eq!(render(&mut inactive), light);
        assert!(inactive.view_cache_ready());
        inactive.deactivate_view();

        let mut previous = light;
        for weight in [
            theme::FontWeight::Regular,
            theme::FontWeight::Semibold,
            theme::FontWeight::Bold,
        ] {
            prefs.editor_style.weight = weight;
            theme::set_font_preferences(&ctx, prefs);
            let coverage = render(&mut active);
            assert!(coverage > previous, "{weight:?}: {coverage} <= {previous}");
            assert_eq!(render(&mut active), coverage);
            previous = coverage;
        }
        assert_eq!(render(&mut inactive), previous);

        prefs.editor_style.weight = theme::FontWeight::Light;
        theme::set_font_preferences(&ctx, prefs);
        assert_eq!(render(&mut active), light);
        assert_eq!(render(&mut inactive), light);
    }

    #[test]
    fn execution_uses_only_the_current_block_unless_selected() {
        let block = "select *\n  from tbvideos a";
        let sql = format!("select 0\n\n{block}\n\nwhere a.");
        let mut editor = SqlEditor::new(&sql);
        let start = sql.find(block).unwrap();
        let end = start + block.len();
        for cursor in [start, end] {
            editor.selection = CCursorRange::one(CCursor::new(cursor));
            assert_eq!(editor.current_sql(), block);
        }
        editor.selection = CCursorRange::one(CCursor::new(end + 1));
        assert_eq!(editor.current_sql(), "");
        editor.selection = CCursorRange::one(CCursor::new(sql.len()));
        assert_eq!(editor.current_sql(), "where a.");
        editor.selection = CCursorRange::two(CCursor::new(start), CCursor::new(sql.len()));
        assert_eq!(editor.current_sql(), &sql[start..]);
    }

    #[test]
    fn reversed_selection_can_contain_several_queries() {
        let first = "select '🍉';\n";
        let selected = "select 2; select 'á';";
        let mut editor = SqlEditor::new(format!("{first}{selected}\nselect 4;"));
        let start = first.chars().count();
        editor.selection = CCursorRange::two(
            CCursor::new(start + selected.chars().count()),
            CCursor::new(start),
        );
        assert_eq!(editor.current_sql(), selected);
        editor.selection = CCursorRange::one(CCursor::new(start));
        assert_eq!(editor.current_sql(), "select 2;");
    }

    #[test]
    fn selecting_in_one_tab_does_not_leak_into_another() {
        let ctx = test_context();
        let mut first = SqlEditor::new("select 1; select 2;");
        let mut second = SqlEditor::new("select 3; select 4;");
        let frame = |editor: &mut SqlEditor, events| {
            ctx.run_ui(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    editor.show(ui);
                },
            )
            .drop_without_applying_deltas();
        };
        first.request_focus();
        frame(&mut first, vec![]);
        frame(
            &mut first,
            vec![Event::Key {
                key: Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::COMMAND,
            }],
        );
        assert_eq!(first.current_sql(), first.text);
        second.request_focus();
        frame(&mut second, vec![]);
        assert_eq!(second.current_sql(), "select 3;");
        frame(&mut first, vec![]);
        assert_eq!(first.current_sql(), first.text);
    }

    #[test]
    fn both_axes_scroll_to_cursor_without_moving_the_gutter() {
        let ctx = test_context();
        let mut editor = SqlEditor::default();
        editor.request_focus();
        let screen = Rect::from_min_size(Default::default(), vec2(360.0, 140.0));
        let sql = format!("{}select '{}';", "select 1;\n".repeat(9), "a".repeat(180));
        let mut frame = |events| {
            let input = RawInput {
                events,
                screen_rect: Some(screen),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| editor.show(ui))
        };
        frame(vec![]).drop_without_applying_deltas();
        frame(vec![Event::Paste(sql.clone())]).drop_without_applying_deltas();
        frame(vec![]).drop_without_applying_deltas();
        let mut out = frame(vec![]);
        out.textures_delta.clear();
        let shape = |s: &str| {
            out.shapes
                .iter()
                .find_map(|c| match &c.shape {
                    Shape::Text(t) if t.galley.text() == s => Some(t),
                    _ => None,
                })
                .unwrap()
        };
        let text = shape(&sql);
        let gutter = shape("10");
        let caret = text.pos
            + text
                .galley
                .pos_from_cursor(text.galley.end())
                .center()
                .to_vec2();
        assert!(screen.contains(caret), "{caret:?}");
        assert!(gutter.pos.x >= 0. && gutter.pos.x < 48.);
        assert!((gutter.pos.y + gutter.galley.size().y / 2. - caret.y).abs() < 1.0);
    }

    #[test]
    fn focused_field_accepts_paste_tab_and_long_lines() {
        let ctx = test_context();
        let mut editor = SqlEditor::default();
        let mut frame = |events| {
            let rect = Rect::from_min_size(Default::default(), vec2(360.0, 90.0));
            let input = RawInput {
                events,
                screen_rect: Some(rect),
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                editor.request_focus();
                editor.show(ui);
                assert!(rect.contains_rect(ui.min_rect()));
            })
            .drop_without_applying_deltas();
        };
        frame(vec![]);
        let sql = format!("select '{}';\nselect 'ação';", "a".repeat(200));
        frame(vec![Event::Paste(sql.clone())]);
        frame(vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]);
        assert_eq!(editor.text, format!("{sql}\t"));
        assert_eq!(editor.cursor(), (2, 16));
        assert_eq!(editor.current_sql(), "select 'ação';");
    }
}

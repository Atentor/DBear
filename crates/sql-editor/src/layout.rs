//! Keep one TextEdit over the real buffer, including selections, IME and undo.
//! Only rows in the viewport get glyph meshes. For all other rows, egui needs
//! character counts and positions to map cursors, so share blank
//! metrics between lines of the same length. The Galley job always contains
//! the complete original text, including all UTF-8 and line endings.
use crate::{
    EditorText, FONT_SIZE, PADDING,
    brackets::{Brackets, Unchanged},
    syntax::{self, Colors},
};
use database::Engine;
use egui::{
    Galley, Rect, TextBuffer, Ui,
    epaint::text::cursor::LayoutCursor,
    text::{CCursor, CCursorRange, CharIndex, LayoutJob},
};
use std::{
    cell::Cell,
    collections::{BTreeSet, HashMap},
    ops::Range,
    sync::{Arc, Mutex, OnceLock, Weak, mpsc},
    time::Duration,
};

const EXTRA_ROWS: usize = 6;
const LARGE_BLOCK: usize = 64 * 1024;
const DEFERRED_INDEX: usize = 128 * 1024;

struct IndexJob {
    engine: Engine,
    source: Arc<LayoutJob>,
    result: Weak<Mutex<Option<Brackets>>>,
    ctx: egui::Context,
}

mod passive;
#[cfg(test)]
mod tests;

struct Line {
    bytes: Range<usize>,
    first_char: usize,
    chars: usize,
    tabs: bool,
    rendered: bool,
    layout: Option<Arc<Galley>>,
}

// Shaping can give a tab or a fallback glyph different metrics from its
// blank placeholder. Only keep the combined layout if both extents still fit.
fn preserves_extent(old: &Galley, new: &Galley, document: &Galley) -> bool {
    let fits = |a: f32, b: f32, width: f32| a == b || a.max(b) < width;
    old.rows[0].pos == new.rows[0].pos
        && old.rows[0].size.y == new.rows[0].size.y
        && old.intrinsic_size().y == new.intrinsic_size().y
        && fits(
            old.rows[0].size.x,
            new.rows[0].size.x,
            document.rect.width(),
        )
        && fits(
            old.intrinsic_size().x,
            new.intrinsic_size().x,
            document.intrinsic_size().x,
        )
}

fn scan_lines(text: &str, mut start: usize, mut first_char: usize) -> impl Iterator<Item = Line> {
    text.split('\n').map(move |line| {
        let row = Line {
            bytes: start..start + line.len(),
            first_char,
            chars: line.chars().count(),
            tabs: line.contains('\t'),
            rendered: false,
            layout: None,
        };
        start = row.bytes.end + 1;
        first_char += row.chars + 1;
        row
    })
}

/// The line index already knows how many rows a paste, a replacement or an
/// undo changed. Reuse that delta without retaining another script snapshot.
fn update_bookmarks(
    marks: &mut BTreeSet<usize>,
    rows: Range<usize>,
    new_end: usize,
    starts_at_margin: bool,
    old: &str,
    new: &str,
) {
    if rows.end != new_end {
        let anchor = rows.start + usize::from(!starts_at_margin);
        let shifted = marks.split_off(&anchor);
        let deleted = rows.end.saturating_sub(new_end);
        marks.extend(
            shifted
                .into_iter()
                .filter(|&row| row >= anchor + deleted)
                .map(|row| row + new_end - rows.end),
        );
        return;
    }
    if rows.len() < 2 || marks.range(rows.clone()).next().is_none() {
        return;
    }
    // Moving a line rotates a contiguous block. Compare whole lines so
    // undo and redo can move their bookmarks too.
    fn rotated(a: &str, b: &str) -> bool {
        fn lines(s: &str) -> impl Iterator<Item = &str> {
            s.split('\n').map(|l| l.trim_end_matches('\r'))
        }
        let mut before = lines(a);
        let first = before.next();
        before.chain(first).eq(lines(b))
    }
    let offset = if rotated(new, old) {
        1
    } else if rotated(old, new) {
        rows.len() - 1
    } else {
        return;
    };
    let moved: Vec<_> = marks.range(rows.clone()).copied().collect();
    for row in &moved {
        marks.remove(row);
    }
    marks.extend(
        moved
            .into_iter()
            .map(|row| rows.start + (row - rows.start + offset) % rows.len()),
    );
}

struct Cached {
    galley: Arc<Galley>,
    spare: Option<Arc<Galley>>,
    dirty: Option<Range<usize>>,
    hidden_width: Option<f32>,
    rows: Range<usize>,
    dark: bool,
    colored: bool,
    passive: Option<passive::Passive>,
    line_bytes: Cell<Option<usize>>,
}

pub(super) struct Document {
    job: Arc<LayoutJob>,
    lines: Vec<Line>,
    /// egui drops this tiny layout on atlas, font or DPI changes.
    probe: Option<Arc<Galley>>,
    cache: Option<Cached>,
    analysis: Option<Analysis>,
    /// While a cold document is being indexed, the actual text, row offsets
    /// and caret geometry remain usable with plain styling.
    index_ready: bool,
    pending_index: Option<Arc<Mutex<Option<Brackets>>>>,
}

/// Selectable source views share the editor's syntax analysis and viewport
/// cache without creating an editable buffer, caret or undo history.
#[derive(Default)]
pub struct ReadOnlyLayout {
    document: Option<Document>,
    index: Brackets,
    engine: Engine,
}

impl ReadOnlyLayout {
    pub fn layout(&mut self, ui: &Ui, engine: Engine, text: &str, viewport: Rect) -> Arc<Galley> {
        if engine != self.engine {
            self.engine = engine;
            self.document = None;
        }
        Document::sync(&mut self.document, &mut self.index, engine, text);
        let doc = self.document.as_mut().unwrap();
        doc.poll_index(ui.ctx(), engine, &mut self.index);
        doc.layout(ui, engine, &self.index, viewport)
    }
}

impl Document {
    pub(super) fn cache_bytes(&self) -> usize {
        self.job.text.capacity()
            + self.lines.capacity() * size_of::<Line>()
            + self.pending_index.as_ref().map_or(0, |pending| {
                pending
                    .lock()
                    .unwrap()
                    .as_ref()
                    .map_or(0, Brackets::cache_bytes)
            })
            + self
                .analysis
                .as_ref()
                .and_then(|analysis| analysis.colors.get())
                .map_or(0, Colors::cache_bytes)
            + self.cache.as_ref().map_or(0, |cache| {
                use egui::epaint::{
                    Vertex,
                    text::{Glyph, PlacedRow, Row},
                };
                let line_layouts = cache.line_bytes.get().unwrap_or_else(|| {
                    let mut seen = std::collections::HashSet::new();
                    let mut previous = None;
                    let bytes = self
                        .lines
                        .iter()
                        .filter_map(|line| line.layout.as_ref())
                        .filter(|galley| {
                            let layout = Arc::as_ptr(galley);
                            previous.replace(layout) != Some(layout) && seen.insert(layout)
                        })
                        .map(|galley| {
                            size_of::<Galley>()
                                + galley.job.text.capacity()
                                + galley.job.sections.capacity()
                                    * size_of::<egui::text::LayoutSection>()
                                + size_of::<Row>()
                                + size_of::<PlacedRow>()
                                + galley.rows[0].glyphs.capacity() * size_of::<Glyph>()
                                + galley.num_vertices * size_of::<Vertex>()
                                + galley.num_indices * size_of::<u32>()
                        })
                        .sum();
                    cache.line_bytes.set(Some(bytes));
                    bytes
                });
                let buffers = [
                    Some(&cache.galley),
                    cache.spare.as_ref(),
                    cache.passive.as_ref().and_then(|v| v.painted.as_ref()),
                ];
                line_layouts
                    + buffers
                        .into_iter()
                        .flatten()
                        .map(|g| g.rows.capacity() * size_of::<PlacedRow>())
                        .sum::<usize>()
                    // Account for meshes duplicated to paint selection.
                    + cache.galley.num_vertices * size_of::<Vertex>()
                    + cache.galley.num_indices * size_of::<u32>()
            })
    }

    pub(super) fn cache_ready(&self) -> bool {
        self.cache.is_some()
    }

    pub(super) fn pause_analysis(&mut self, index: &mut Brackets) {
        if let Some(pending) = self.pending_index.take()
            && let Some(result) = pending.lock().unwrap().take()
        {
            *index = result;
            self.index_ready = true;
        }
        if self
            .analysis
            .as_ref()
            .is_some_and(|analysis| analysis.colors.get().is_none())
        {
            self.analysis = None;
        }
    }

    pub(super) fn sync(
        cache: &mut Option<Self>,
        index: &mut Brackets,
        engine: Engine,
        text: &str,
    ) -> bool {
        Self::sync_editor(cache, index, engine, text, &mut BTreeSet::new())
    }

    pub(super) fn sync_editor(
        cache: &mut Option<Self>,
        index: &mut Brackets,
        engine: Engine,
        text: &str,
        bookmarks: &mut BTreeSet<usize>,
    ) -> bool {
        if let Some(doc) = cache {
            if doc.job.text == text {
                return false;
            }
            let unchanged = if doc.index_ready {
                index.update(engine, &doc.job.text, text)
            } else {
                Unchanged::unindexed(&doc.job.text, text)
            };
            doc.update_lines(text, unchanged, bookmarks);
            let font = &doc.job.sections[0].format.font_id;
            doc.job = Arc::new(syntax::plain(text.to_owned(), false, font));
            doc.analysis = None;
            doc.pending_index = None;
        } else {
            *index = Brackets::default();
            let index_ready = text.len() < DEFERRED_INDEX;
            if index_ready {
                index.update(engine, "", text);
            }
            *cache = Some(Self {
                job: Arc::new(syntax::plain(text.to_owned(), false, &theme::editor_font())),
                lines: scan_lines(text, 0, 0).collect(),
                probe: None,
                cache: None,
                analysis: None,
                index_ready,
                pending_index: None,
            });
            bookmarks.retain(|&row| row < cache.as_ref().unwrap().count());
        }
        true
    }

    // A whole-script rewrite has few unchanged boundaries. Use the same
    // asynchronous index as a cold open, keeping line/bookmark updates.
    pub(super) fn defer_large_replacement(&mut self, index: &mut Brackets, len: usize) {
        if len >= DEFERRED_INDEX {
            self.index_ready = false;
            self.pending_index = None;
            *index = Brackets::default();
        }
    }

    pub(super) fn poll_index(&mut self, ctx: &egui::Context, engine: Engine, index: &mut Brackets) {
        if self.index_ready {
            return;
        }
        if let Some(pending) = &self.pending_index {
            let result = pending.lock().unwrap().take();
            if let Some(result) = result {
                *index = result;
                self.pending_index = None;
                self.index_ready = true;
            }
            return;
        }
        static QUEUE: OnceLock<mpsc::SyncSender<IndexJob>> = OnceLock::new();
        let queue = QUEUE.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<IndexJob>(1);
            let _ = std::thread::Builder::new()
                .name("sql-index".into())
                .spawn(move || {
                    for job in rx {
                        if job.result.strong_count() == 0 {
                            continue;
                        }
                        let mut index = Brackets::default();
                        if index
                            .update_while(job.engine, "", &job.source.text, || {
                                job.result.strong_count() != 0
                            })
                            .is_some()
                            && let Some(result) = job.result.upgrade()
                        {
                            *result.lock().unwrap() = Some(index);
                            job.ctx.request_repaint();
                        }
                    }
                });
            tx
        });
        let result = Arc::new(Mutex::new(None));
        let job = IndexJob {
            engine,
            source: Arc::clone(&self.job),
            result: Arc::downgrade(&result),
            ctx: ctx.clone(),
        };
        match queue.try_send(job) {
            Ok(()) => self.pending_index = Some(result),
            Err(mpsc::TrySendError::Full(_)) => {
                ctx.request_repaint_after(Duration::from_millis(16))
            }
            Err(mpsc::TrySendError::Disconnected(_)) => self.finish_index(engine, index),
        }
    }

    /// Explicit bracket commands must work even before a cold index returns.
    pub(super) fn finish_index(&mut self, engine: Engine, index: &mut Brackets) {
        if !self.index_ready {
            self.pending_index = None;
            index.update(engine, "", &self.job.text);
            self.index_ready = true;
        }
    }

    /// Rescan complete edited lines, retaining the metrics of the others.
    fn update_lines(&mut self, text: &str, unchanged: Unchanged, bookmarks: &mut BTreeSet<usize>) {
        let old_len = self.job.text.len();
        let first = self
            .lines
            .partition_point(|l| l.bytes.end < unchanged.prefix);
        let stop = self
            .lines
            .partition_point(|l| l.bytes.start <= old_len - unchanged.suffix);
        let tail = self.lines.len() - stop;
        let start = self.lines[first].bytes.start;
        let first_char = self.lines[first].first_char;
        let last = &self.lines[stop - 1];
        let old_chars = last.first_char + last.chars;
        let old_end = last.bytes.end;
        let end = text.len() - (old_len - old_end);
        self.lines.splice(
            first..stop,
            scan_lines(&text[start..end], start, first_char),
        );
        let next = self.lines.len() - tail;
        if !bookmarks.is_empty() {
            update_bookmarks(
                bookmarks,
                first..stop,
                next,
                unchanged.prefix == start,
                &self.job.text[start..old_end],
                &text[start..end],
            );
        }
        let last = &self.lines[next - 1];
        let chars = last.first_char + last.chars;
        for line in &mut self.lines[next..] {
            line.bytes.start = text.len() - (old_len - line.bytes.start);
            line.bytes.end = text.len() - (old_len - line.bytes.end);
            line.first_char = line.first_char - old_chars + chars;
        }
        // Only reuse placed rows for a single visible line edit. The lexer
        // can propagate a change through later lines (comments, quotes,
        // parentheses), so re-color everything up to its common boundary.
        if let Some(cache) = &mut self.cache {
            if cache.dirty.is_none()
                && stop == first + 1
                && next == stop
                && cache.rows.contains(&first)
                && cache.colored
            {
                let from = self.lines[..first]
                    .partition_point(|l| l.bytes.end <= unchanged.rescanned.start);
                let end = self
                    .lines
                    .partition_point(|l| l.bytes.start < unchanged.rescanned.end);
                cache.dirty = Some(from.max(cache.rows.start)..end.max(next).min(cache.rows.end));
                cache.passive = None;
            } else {
                self.cache = None;
            }
        }
    }

    fn line_at(&self, character: usize) -> &Line {
        let row = self.lines.partition_point(|l| l.first_char <= character) - 1;
        &self.lines[row]
    }

    // SQL rows never wrap. Use their character offsets instead of walking
    // all previous rows to convert each end of a selection on every frame.
    pub(super) fn layout_cursor(&self, cursor: CCursor) -> LayoutCursor {
        Self::indexed_cursor(&self.lines, cursor)
    }

    fn indexed_cursor(lines: &[Line], cursor: CCursor) -> LayoutCursor {
        let row = lines.partition_point(|l| l.first_char <= cursor.index.0) - 1;
        let line = &lines[row];
        LayoutCursor {
            row,
            column: CharIndex((cursor.index.0 - line.first_char).min(line.chars)),
        }
    }

    pub(super) fn clamp_range(&self, range: CCursorRange) -> CCursorRange {
        Self::clamp_indexed_range(&self.lines, range)
    }

    fn clamp_indexed_range(lines: &[Line], mut range: CCursorRange) -> CCursorRange {
        for cursor in [&mut range.primary, &mut range.secondary] {
            let at = Self::indexed_cursor(lines, *cursor);
            let line = &lines[at.row];
            let end = line.first_char + line.chars;
            cursor.index.0 = cursor.index.0.min(end);
            cursor.prefer_next_row = cursor.index.0 < end;
        }
        range
    }

    pub(super) fn first_char(&self, row: usize) -> usize {
        self.lines[row].first_char
    }

    pub(super) fn source_position(&self, line: usize, column: usize) -> Option<usize> {
        let row = self.lines.get(line.checked_sub(1)?)?;
        Some(row.first_char + column.saturating_sub(1).min(row.chars))
    }

    pub(super) fn matches(&self, text: &str) -> bool {
        self.job.text == text
    }

    pub(super) fn cursor_byte(&self, character: usize) -> usize {
        let line = self.line_at(character);
        let column = character - line.first_char;
        if column >= line.chars {
            return line.bytes.end;
        }
        let text = &self.job.text[line.bytes.clone()];
        line.bytes.start + text.byte_index_from_char_index(CharIndex(column)).0
    }

    pub(super) fn buffer(&self, text: EditorText, caret: usize) -> Buffer {
        let line = self.line_at(caret);
        Buffer {
            text,
            byte: line.bytes.start,
            character: line.first_char,
        }
    }

    pub(super) fn count(&self) -> usize {
        self.lines.len()
    }

    pub(super) fn layout(
        &mut self,
        ui: &Ui,
        engine: Engine,
        index: &Brackets,
        viewport: Rect,
    ) -> Arc<Galley> {
        let dark = ui.visuals().dark_mode;
        let font = theme::editor_text_font(ui, FONT_SIZE);
        let probe = ui.fonts_mut(|f| f.layout_job(syntax::plain(" ".into(), dark, &font)));
        if self
            .probe
            .as_ref()
            .is_none_or(|old| !Arc::ptr_eq(old, &probe))
        {
            if self.probe.is_some() {
                for line in &mut self.lines {
                    line.layout = None;
                }
            }
            self.probe = Some(Arc::clone(&probe));
            self.cache = None;
            if self.job.sections[0].format.font_id != font {
                let source = &mut Arc::make_mut(&mut self.job).sections[0].format;
                source.font_id = font.clone();
                source.line_height = probe.job.sections[0].format.line_height;
            }
        }
        let pixels = ui.pixels_per_point();
        let height = (probe.size().y * pixels).round() / pixels;
        let len = self.lines.len();
        let top = ((viewport.top() - PADDING as f32) / height) as usize;
        let bottom = (viewport.bottom() / height).ceil() as usize;
        // AccessKit publishes glyph.chr for every row, including offscreen
        // content. Keep the full layout while a screen reader is attached.
        let visible = if ui.ctx().has_accesskit_node(egui::accesskit_root_id()) {
            0..len
        } else {
            top.min(len - 1)..bottom.max(1).min(len)
        };
        let rows = visible.start.saturating_sub(EXTRA_ROWS)
            ..visible.end.saturating_add(EXTRA_ROWS).min(len);
        let bytes = self.lines[rows.start].bytes.start..self.lines[rows.end - 1].bytes.end;
        let scope = index.scope(bytes, self.job.text.len());
        let large = scope.len() > LARGE_BLOCK;
        let ready = self.index_ready
            && (!large || Analysis::poll(&mut self.analysis, ui, engine, &self.job, &scope));
        if let Some(c) = &self.cache
            && c.dirty.is_none()
            && c.dark == dark
            && c.colored == ready
            && (c.rows.len() < len || rows.len() == len)
            && c.rows.start <= visible.start
            && c.rows.end >= visible.end
        {
            return Arc::clone(&c.galley);
        }
        if !large
            && let Some(c) = &mut self.cache
            && c.rows == rows
            && c.dark == dark
            && let Some(changed) = c.dirty.take()
        {
            let bytes =
                self.lines[changed.start].bytes.start..self.lines[changed.end - 1].bytes.end;
            let range = index.scope(bytes, self.job.text.len());
            let text = &self.job.text[range.clone()];
            let colors = Colors::parse(engine, text);
            ui.fonts_mut(|fonts| {
                for line in &mut self.lines[changed] {
                    let offsets = line.bytes.start - range.start..line.bytes.end - range.start;
                    let job = colors.layout(text, offsets, dark, &font);
                    if line.layout.as_ref().is_none_or(|g| *g.job != job) {
                        line.layout = Some(fonts.layout_job(job));
                    }
                    line.rendered = true;
                }
            });
            c.patch(&self.job, &self.lines);
            c.line_bytes.set(None);
            return Arc::clone(&c.galley);
        }
        // A line keeps its colors when the viewport moves within the same
        // document. Expand newly exposed rows to safe SQL lexer boundaries.
        let cached = self
            .cache
            .as_ref()
            .filter(|c| Arc::ptr_eq(&c.galley.job, &self.job));
        let mut entering = rows.clone();
        if let Some(c) = cached
            && c.dark == dark
            && c.colored == ready
        {
            if rows.start >= c.rows.start {
                entering.start = c.rows.end.clamp(rows.start, rows.end);
            } else if rows.end <= c.rows.end {
                entering.end = c.rows.start.min(rows.end);
            }
        }
        let scope = if !large && !entering.is_empty() {
            let bytes =
                self.lines[entering.start].bytes.start..self.lines[entering.end - 1].bytes.end;
            index.scope(bytes, self.job.text.len())
        } else {
            scope
        };
        let text = &self.job.text[scope.clone()];
        let parsed = (ready && !large).then(|| Colors::parse(engine, text));
        let colors = parsed
            .as_ref()
            .or_else(|| self.analysis.as_ref()?.colors.get());
        let previous = self.cache.as_ref().map_or(0..len, |c| c.rows.clone());
        let leaving = previous.start..previous.end.min(rows.start);
        let trailing = previous.start.max(rows.end)..previous.end;
        let hidden = leaving.chain(trailing);
        let mut keep_geometry = cached.is_some();
        let mut set_layout = |line: &mut Line, new: Arc<Galley>| {
            if let Some(c) = cached
                && keep_geometry
            {
                keep_geometry = preserves_extent(line.layout.as_ref().unwrap(), &new, &c.galley);
            }
            line.layout = Some(new);
        };
        ui.fonts_mut(|fonts| {
            let mut blank = HashMap::new();
            for row in hidden.clone() {
                let line = &mut self.lines[row];
                if line.rendered || line.layout.is_none() {
                    let metrics = if line.tabs {
                        // Tab stops must retain their original columns.
                        let spaces = self.job.text[line.bytes.clone()]
                            .chars()
                            .map(|c| if c == '\t' { c } else { ' ' })
                            .collect();
                        fonts.layout_job(syntax::plain(spaces, dark, &font))
                    } else {
                        Arc::clone(blank.entry(line.chars).or_insert_with(|| {
                            fonts.layout_job(syntax::plain(" ".repeat(line.chars), dark, &font))
                        }))
                    };
                    set_layout(line, metrics);
                    line.rendered = false;
                }
            }
            for line in &mut self.lines[entering.clone()] {
                let job = if let Some(colors) = colors {
                    let offsets = line.bytes.start - scope.start..line.bytes.end - scope.start;
                    colors.layout(text, offsets, dark, &font)
                } else {
                    syntax::plain(self.job.text[line.bytes.clone()].into(), dark, &font)
                };
                if line.layout.as_ref().is_none_or(|g| *g.job != job) {
                    set_layout(line, fonts.layout_job(job));
                }
                line.rendered = true;
            }
        });
        // Scrolling a fixed-height script changes meshes, usually without
        // changing its dimensions. Keep the native cursor geometry in place.
        let changed = hidden.chain(entering);
        if let Some(cache) = &mut self.cache
            && keep_geometry
        {
            if let Some(view) = &mut cache.passive {
                view.painted = None;
            }
            let galley = Arc::make_mut(&mut cache.galley);
            for i in changed {
                galley.rows[i].row =
                    Arc::clone(&self.lines[i].layout.as_ref().unwrap().rows[0].row);
            }
            cache.rows = rows;
            cache.colored = ready;
            cache.hidden_width = None;
            cache.spare = None;
            cache.line_bytes.set(None);
            update_mesh_bounds(galley, cache.rows.clone());
            return Arc::clone(&cache.galley);
        }
        let galleys: Vec<_> = self
            .lines
            .iter()
            .map(|l| Arc::clone(l.layout.as_ref().unwrap()))
            .collect();
        let galley = Arc::new(Galley::concat(Arc::clone(&self.job), &galleys, pixels));
        let passive = self.cache.take().and_then(|c| c.passive).map(|mut saved| {
            saved.painted = None;
            saved
        });
        self.cache = Some(Cached {
            galley: Arc::clone(&galley),
            spare: None,
            dirty: None,
            hidden_width: None,
            dark,
            rows,
            colored: ready,
            passive,
            line_bytes: Cell::new(None),
        });
        galley
    }
}

fn update_mesh_bounds(galley: &mut Galley, rows: Range<usize>) {
    galley.num_vertices = 0;
    galley.num_indices = 0;
    galley.mesh_bounds = Rect::NOTHING;
    for row in &galley.rows[rows] {
        galley.mesh_bounds |= row.visuals.mesh_bounds.translate(row.pos.to_vec2());
        galley.num_vertices += row.visuals.mesh.vertices.len();
        galley.num_indices += row.visuals.mesh.indices.len();
    }
}

impl Cached {
    /// TextEdit still owns the previous layout during the next layout call.
    /// Alternate two row vectors so a burst of typing only replaces visible
    /// rows and leaves offscreen character counts and placement untouched.
    fn patch(&mut self, job: &Arc<LayoutJob>, lines: &[Line]) {
        let mut width = *self.hidden_width.get_or_insert_with(|| {
            lines[..self.rows.start]
                .iter()
                .chain(&lines[self.rows.end..])
                .map(|l| l.layout.as_ref().unwrap().rect.width())
                .fold(0., f32::max)
        });
        let mut same_height = true;
        for i in self.rows.clone() {
            let old = &self.galley.rows[i];
            let new = &lines[i].layout.as_ref().unwrap().rows[0];
            same_height &= old.size.y == new.size.y;
            width = width.max(new.size.x);
        }
        // Keep egui's private intrinsic dimensions accurate, including when
        // backspacing on the longest line switches to its previous width.
        let mut next = if same_height
            && let Some(spare) = self.spare.take().filter(|s| s.rect.width() == width)
        {
            spare
        } else if same_height && self.galley.rect.width() == width {
            Arc::clone(&self.galley)
        } else {
            let galleys: Vec<_> = lines
                .iter()
                .map(|l| Arc::clone(l.layout.as_ref().unwrap()))
                .collect();
            let new = Arc::new(Galley::concat(
                Arc::clone(job),
                &galleys,
                self.galley.pixels_per_point,
            ));
            let old = std::mem::replace(&mut self.galley, new);
            self.spare = same_height.then_some(old);
            return;
        };
        let galley = Arc::make_mut(&mut next);
        galley.job = Arc::clone(job);
        for i in self.rows.clone() {
            galley.rows[i].row = Arc::clone(&lines[i].layout.as_ref().unwrap().rows[0].row);
        }
        update_mesh_bounds(galley, self.rows.clone());
        self.spare = Some(std::mem::replace(&mut self.galley, next));
    }
}

/// egui's String buffer scans from byte zero for both ends of a deletion
/// (even an empty selection) and again for the insertion. Start at the
/// caret's line instead and follow consecutive mutations within one pass.
pub(super) struct Buffer {
    pub text: EditorText,
    byte: usize,
    character: usize,
}

impl Buffer {
    fn byte_at(&self, at: CharIndex) -> usize {
        if at.0 >= self.character {
            self.byte
                + (&self.text[self.byte..])
                    .byte_index_from_char_index(CharIndex(at.0 - self.character))
                    .0
        } else if at.0 < self.character / 2 {
            self.text.byte_index_from_char_index(at).0
        } else {
            self.text[..self.byte]
                .char_indices()
                .rev()
                .nth(self.character - at.0 - 1)
                .unwrap()
                .0
        }
    }
}

impl TextBuffer for Buffer {
    fn is_mutable(&self) -> bool {
        true
    }
    fn as_str(&self) -> &str {
        &self.text
    }

    fn insert_text(&mut self, text: &str, at: CharIndex) -> usize {
        let byte = self.byte_at(at);
        let count = text.chars().count();
        self.text.insert_str(byte, text);
        self.byte = byte + text.len();
        self.character = at.0 + count;
        count
    }

    fn delete_char_range(&mut self, range: Range<CharIndex>) {
        if range.is_empty() {
            return;
        }
        let start = self.byte_at(range.start);
        let end = self.byte_at(range.end);
        self.text.replace_range(start..end, "");
        self.byte = start;
        self.character = range.start.0;
    }

    fn replace_with(&mut self, text: &str) {
        self.text = text.into();
        self.byte = 0;
        self.character = 0;
    }

    fn type_id(&self) -> std::any::TypeId {
        std::any::TypeId::of::<Self>()
    }
}

/// A single huge statement can extend well past the viewport. Give it a
/// short quiet period before doing semantic coloring on one bounded worker.
/// Closing or editing a tab invalidates its outstanding result immediately.
struct Analysis {
    scope: Range<usize>,
    colors: Arc<OnceLock<Colors>>,
    due: f64,
    pending: bool,
}

struct Job {
    engine: Engine,
    source: Arc<LayoutJob>,
    scope: Range<usize>,
    colors: Weak<OnceLock<Colors>>,
    ctx: egui::Context,
}

impl Analysis {
    fn poll(
        slot: &mut Option<Self>,
        ui: &Ui,
        engine: Engine,
        source: &Arc<LayoutJob>,
        scope: &Range<usize>,
    ) -> bool {
        let now = ui.input(|i| i.time);
        if slot.as_ref().is_none_or(|s| s.scope != *scope) {
            *slot = Some(Self {
                scope: scope.clone(),
                colors: Arc::default(),
                due: now + 0.1,
                pending: false,
            });
        }
        let analysis = slot.as_mut().unwrap();
        if analysis.colors.get().is_some() {
            return true;
        }
        if !analysis.pending {
            if now < analysis.due {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(analysis.due - now));
                return false;
            }
            static QUEUE: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();
            let queue = QUEUE.get_or_init(|| {
                let (tx, rx) = mpsc::sync_channel::<Job>(1);
                let _ = std::thread::Builder::new()
                    .name("sql-colors".into())
                    .spawn(move || {
                        for job in rx {
                            if job.colors.strong_count() == 0 {
                                continue;
                            }
                            let result = Colors::parse(job.engine, &job.source.text[job.scope]);
                            if let Some(colors) = job.colors.upgrade() {
                                let _ = colors.set(result);
                                job.ctx.request_repaint();
                            }
                        }
                    });
                tx
            });
            let job = Job {
                engine,
                source: Arc::clone(source),
                scope: scope.clone(),
                colors: Arc::downgrade(&analysis.colors),
                ctx: ui.ctx().clone(),
            };
            match queue.try_send(job) {
                Ok(()) => analysis.pending = true,
                Err(mpsc::TrySendError::Full(_)) => {
                    ui.ctx().request_repaint_after(Duration::from_millis(80))
                }
                Err(mpsc::TrySendError::Disconnected(_)) => {
                    analysis
                        .colors
                        .get_or_init(|| Colors::parse(engine, &source.text[scope.clone()]));
                    return true;
                }
            }
        }
        false
    }
}

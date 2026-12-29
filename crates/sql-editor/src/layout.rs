//! Keep one TextEdit over the real buffer, including selections, IME and undo.
//! Only rows in the viewport get glyph meshes. For all other rows, egui needs
//! character counts and positions to map cursors, so share blank monospace
//! metrics between lines of the same length. The Galley job always contains
//! the complete original text, including all UTF-8 and line endings.
use crate::{
    PADDING,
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
    collections::HashMap,
    ops::Range,
    sync::{Arc, OnceLock, Weak, mpsc},
    time::Duration,
};

const EXTRA_ROWS: usize = 6;
const LARGE_BLOCK: usize = 64 * 1024;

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

struct Cached {
    galley: Arc<Galley>,
    spare: Option<Arc<Galley>>,
    dirty: Option<Range<usize>>,
    hidden_width: f32,
    rows: Range<usize>,
    dark: bool,
    colored: bool,
    passive: Option<passive::Passive>,
}

pub(super) struct Document {
    job: Arc<LayoutJob>,
    lines: Vec<Line>,
    /// egui drops this tiny layout on atlas, font or DPI changes.
    probe: Option<Arc<Galley>>,
    cache: Option<Cached>,
    analysis: Option<Analysis>,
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
        self.document
            .as_mut()
            .unwrap()
            .layout(ui, engine, &self.index, viewport)
    }
}

impl Document {
    pub(super) fn release_rows(&mut self) {
        self.lines = Vec::new();
        self.probe = None;
        self.cache = None;
        self.analysis = None;
    }

    pub(super) fn sync(
        cache: &mut Option<Self>,
        index: &mut Brackets,
        engine: Engine,
        text: &str,
    ) -> bool {
        if let Some(doc) = cache {
            if doc.lines.is_empty() {
                let changed = doc.job.text != text;
                *cache = None;
                Self::sync(cache, index, engine, text);
                return changed;
            }
            if doc.job.text == text {
                return false;
            }
            let unchanged = index.update(engine, &doc.job.text, text);
            doc.update_lines(text, unchanged);
            doc.job = Arc::new(syntax::plain(text.to_owned(), false));
            doc.analysis = None;
        } else {
            *index = Brackets::default();
            index.update(engine, "", text);
            *cache = Some(Self {
                job: Arc::new(syntax::plain(text.to_owned(), false)),
                lines: scan_lines(text, 0, 0).collect(),
                probe: None,
                cache: None,
                analysis: None,
            });
        }
        true
    }

    /// Rescan complete edited lines, retaining the metrics of the others.
    fn update_lines(&mut self, text: &str, unchanged: Unchanged) {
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
        let end = text.len() - (old_len - last.bytes.end);
        self.lines.splice(
            first..stop,
            scan_lines(&text[start..end], start, first_char),
        );
        let next = self.lines.len() - tail;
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
        let row = self
            .lines
            .partition_point(|l| l.first_char <= cursor.index.0)
            - 1;
        let line = &self.lines[row];
        LayoutCursor {
            row,
            column: CharIndex((cursor.index.0 - line.first_char).min(line.chars)),
        }
    }

    pub(super) fn clamp_range(&self, mut range: CCursorRange) -> CCursorRange {
        for cursor in [&mut range.primary, &mut range.secondary] {
            let line = self.line_at(cursor.index.0);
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

    pub(super) fn buffer(&self, text: String, caret: usize) -> Buffer {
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
        let probe = ui.fonts_mut(|f| f.layout_job(syntax::plain(" ".into(), dark)));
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
        let ready = !large || Analysis::poll(&mut self.analysis, ui, engine, &self.job, &scope);
        if let Some(c) = &self.cache
            && c.dirty.is_none()
            && c.dark == dark
            && c.colored == ready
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
                    let job = colors.layout(text, offsets, dark);
                    if line.layout.as_ref().is_none_or(|g| *g.job != job) {
                        line.layout = Some(fonts.layout_job(job));
                    }
                    line.rendered = true;
                }
            });
            c.patch(&self.job, &self.lines);
            return Arc::clone(&c.galley);
        }
        let text = &self.job.text[scope.clone()];
        let parsed = (!large).then(|| Colors::parse(engine, text));
        let colors = parsed
            .as_ref()
            .or_else(|| self.analysis.as_ref()?.colors.get());
        let mut blank = HashMap::new();
        let galleys: Vec<_> = ui.fonts_mut(|fonts| {
            self.lines
                .iter_mut()
                .enumerate()
                .map(|(row, line)| {
                    if rows.contains(&row) {
                        let job = if let Some(colors) = colors {
                            let offsets =
                                line.bytes.start - scope.start..line.bytes.end - scope.start;
                            colors.layout(text, offsets, dark)
                        } else {
                            syntax::plain(self.job.text[line.bytes.clone()].into(), dark)
                        };
                        // The font cache can evict a line between keystrokes.
                        // Compare complete jobs: changing an alias or opening
                        // a quote can recolor lines with unchanged text.
                        if line.layout.as_ref().is_none_or(|g| *g.job != job) {
                            line.layout = Some(fonts.layout_job(job));
                        }
                        line.rendered = true;
                    } else if line.rendered || line.layout.is_none() {
                        let metrics = if line.tabs {
                            // Tab stops must retain their original columns.
                            let spaces = self.job.text[line.bytes.clone()]
                                .chars()
                                .map(|c| if c == '\t' { c } else { ' ' })
                                .collect();
                            fonts.layout_job(syntax::plain(spaces, dark))
                        } else {
                            Arc::clone(blank.entry(line.chars).or_insert_with(|| {
                                fonts.layout_job(syntax::plain(" ".repeat(line.chars), dark))
                            }))
                        };
                        line.layout = Some(metrics);
                        line.rendered = false;
                    }
                    Arc::clone(line.layout.as_ref().unwrap())
                })
                .collect()
        });
        let galley = Arc::new(Galley::concat(Arc::clone(&self.job), &galleys, pixels));
        let hidden_width = galleys[..rows.start]
            .iter()
            .chain(&galleys[rows.end..])
            .map(|g| g.rect.width())
            .fold(0., f32::max);
        self.cache = Some(Cached {
            galley: Arc::clone(&galley),
            spare: None,
            dirty: None,
            hidden_width,
            dark,
            rows,
            colored: ready,
            passive: None,
        });
        galley
    }
}

impl Cached {
    /// TextEdit still owns the previous layout during the next layout call.
    /// Alternate two row vectors so a burst of typing only replaces visible
    /// rows and leaves offscreen character counts and placement untouched.
    fn patch(&mut self, job: &Arc<LayoutJob>, lines: &[Line]) {
        let mut width = self.hidden_width;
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
        galley.mesh_bounds = Rect::NOTHING;
        galley.num_vertices = 0;
        galley.num_indices = 0;
        for i in self.rows.clone() {
            let row = &mut galley.rows[i];
            let new = lines[i].layout.as_ref().unwrap();
            row.row = Arc::clone(&new.rows[0].row);
            galley.mesh_bounds |= row.visuals.mesh_bounds.translate(row.pos.to_vec2());
            galley.num_vertices += new.num_vertices;
            galley.num_indices += new.num_indices;
        }
        self.spare = Some(std::mem::replace(&mut self.galley, next));
    }
}

/// egui's String buffer scans from byte zero for both ends of a deletion
/// (even an empty selection) and again for the insertion. Start at the
/// caret's line instead and follow consecutive mutations within one pass.
pub(super) struct Buffer {
    pub text: String,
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
        text.clone_into(&mut self.text);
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

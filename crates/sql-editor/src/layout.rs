//! Keep one TextEdit over the real buffer, including selections, IME and undo.
//! Only rows in the viewport get glyph meshes. For all other rows, egui needs
//! character counts and positions to map cursors, so share blank monospace
//! metrics between lines of the same length. The Galley job always contains
//! the complete original text, including all UTF-8 and line endings.
use crate::{
    PADDING,
    brackets::Brackets,
    syntax::{self, Colors},
};
use database::Engine;
use egui::{Galley, Rect, Ui, text::LayoutJob};
use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, OnceLock, Weak, mpsc},
    time::Duration,
};

const EXTRA_ROWS: usize = 6;
const LARGE_BLOCK: usize = 64 * 1024;

#[cfg(test)]
mod tests;

struct Line {
    bytes: Range<usize>,
    chars: usize,
    tabs: bool,
}

struct Cached {
    /// egui drops this tiny layout on atlas, font or DPI changes. Checking
    /// it also protects tabs that weren't visible during a font reset.
    probe: Arc<Galley>,
    galley: Arc<Galley>,
    rows: Range<usize>,
    dark: bool,
    colored: bool,
}

pub(super) struct Document {
    job: Arc<LayoutJob>,
    lines: Vec<Line>,
    cache: Option<Cached>,
    analysis: Option<Analysis>,
}

impl Document {
    pub(super) fn sync(
        cache: &mut Option<Self>,
        index: &mut Brackets,
        engine: Engine,
        text: &str,
    ) -> bool {
        if cache.as_ref().is_some_and(|doc| doc.job.text == text) {
            return false;
        }
        if cache.is_none() {
            *index = Brackets::default();
        }
        let old = cache.as_ref().map_or("", |doc| doc.job.text.as_str());
        index.update(engine, old, text);
        let mut start = 0;
        let lines = text
            .split('\n')
            .map(|line| {
                let bytes = start..start + line.len();
                start = bytes.end + 1;
                Line {
                    bytes,
                    chars: line.chars().count(),
                    tabs: line.contains('\t'),
                }
            })
            .collect();
        *cache = Some(Self {
            job: Arc::new(syntax::plain(text.to_owned(), false)),
            lines,
            cache: None,
            analysis: None,
        });
        true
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
            && Arc::ptr_eq(&c.probe, &probe)
            && c.dark == dark
            && c.colored == ready
            && c.rows.start <= visible.start
            && c.rows.end >= visible.end
        {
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
                .iter()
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
                        fonts.layout_job(job)
                    } else if line.tabs {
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
                    }
                })
                .collect()
        });
        let galley = Arc::new(Galley::concat(Arc::clone(&self.job), &galleys, pixels));
        self.cache = Some(Cached {
            probe,
            galley: Arc::clone(&galley),
            dark,
            rows,
            colored: ready,
        });
        galley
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

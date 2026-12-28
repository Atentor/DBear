//! TextEdit copies the whole script for undo and clones all selected glyphs,
//! even on a pointer-only redraw. Between interactions reuse the native
//! geometry and paint just the selected lines in the viewport.
use super::{Arc, Document, Galley, Rect, Ui};
use egui::{
    Event, EventFilter, Id, Pos2, Sense, WidgetAtomResponse,
    output::IMEOutput,
    text::{CCursor, CCursorRange},
    text_edit::{TextEditOutput, TextEditState},
    text_selection::visuals::{paint_text_cursor, paint_text_selection},
};

pub(super) struct Passive {
    range: CCursorRange,
    viewport: Rect,
    rect: Rect,
    clip: Rect,
    pos: Pos2,
    ime: IMEOutput,
    since: f64,
    painted: Option<Arc<Galley>>,
}

impl Document {
    pub(crate) fn remember_view(&mut self, ui: &Ui, viewport: Rect, out: &TextEditOutput) {
        let Some(cache) = &mut self.cache else { return };
        // Retain the spare row positions, not a second full script.
        if let Some(spare) = cache.spare.as_mut().and_then(Arc::get_mut) {
            spare.job = Arc::clone(&self.job);
        }
        cache.passive = None;
        // A native selection changes the galley. Leave preedit text,
        // unfocused tabs, accessibility and short scripts to TextEdit.
        if !out.response.has_focus()
            || !Arc::ptr_eq(&cache.galley.job, &out.galley.job)
            || cache.rows.len() == self.lines.len()
            || ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))))
        {
            return;
        }
        let Some(range) = out.state.cursor.char_range() else {
            return;
        };
        if !range.is_empty() && Arc::ptr_eq(&cache.galley, &out.galley) {
            return;
        }
        let Some(ime) = ui.output(|o| o.ime) else {
            return;
        };
        cache.passive = Some(Passive {
            range,
            viewport,
            rect: out.response.rect,
            clip: out.text_clip_rect,
            pos: out.galley_pos,
            ime,
            since: ui.input(|i| i.time),
            painted: None,
        });
    }

    pub(crate) fn passive_view(
        &mut self,
        ui: &mut Ui,
        id: Id,
        viewport: Rect,
        range: CCursorRange,
    ) -> Option<TextEditOutput> {
        let primary = self.layout_cursor(range.primary);
        let cache = self.cache.as_mut()?;
        let saved = cache.passive.as_mut()?;
        if saved.range != range
            || saved.viewport != viewport
            || saved.rect.min != ui.next_widget_position()
            || !ui.is_enabled()
            || !ui.is_rect_visible(saved.rect)
            || !ui.memory(|m| m.has_focus(id))
            || !ui.input(|i| {
                !i.pointer.any_down()
                    && i.events.iter().all(|e| {
                        matches!(
                            e,
                            Event::PointerMoved(_)
                                | Event::MouseMoved(_)
                                | Event::PointerGone
                                | Event::Key { pressed: false, .. }
                        )
                    })
            })
        {
            return None;
        }
        let state = TextEditState::load(ui.ctx(), id)?;
        if state.cursor.char_range() != Some(range) {
            return None;
        }
        let galley = saved.painted.get_or_insert_with(|| {
            let mut galley = Arc::clone(&cache.galley);
            if range.is_empty() {
                return galley;
            }
            let start = self.lines[cache.rows.start].first_char;
            let end = self
                .lines
                .get(cache.rows.end)
                .map_or_else(|| galley.end().index.0, |l| l.first_char);
            let [a, b] = range
                .sorted_cursors()
                .map(|c| CCursor::new(c.index.0.clamp(start, end)));
            paint_text_selection(&mut galley, ui.visuals(), &CCursorRange::two(a, b), None);
            galley
        });
        let response = ui.interact(saved.rect, id, Sense::click_and_drag());
        ui.advance_cursor_after_rect(saved.rect);
        if response.hovered() {
            ui.set_cursor_icon(egui::CursorIcon::Text);
        }
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                EventFilter {
                    tab: true,
                    vertical_arrows: true,
                    horizontal_arrows: true,
                    escape: false,
                },
            )
        });
        let painter = ui.painter_at(saved.clip.expand(1.));
        painter.galley(saved.pos, Arc::clone(galley), ui.visuals().text_color());
        if ui.input(|i| i.focused) {
            let caret = galley
                .pos_from_layout_cursor(&primary)
                .translate(saved.pos.to_vec2());
            paint_text_cursor(ui, &painter, caret, ui.input(|i| i.time) - saved.since);
        }
        ui.output_mut(|o| o.ime = Some(saved.ime));
        Some(TextEditOutput {
            response: WidgetAtomResponse::empty(response),
            galley: Arc::clone(galley),
            galley_pos: saved.pos,
            text_clip_rect: saved.clip,
            state,
            cursor_range: Some(range),
        })
    }
}

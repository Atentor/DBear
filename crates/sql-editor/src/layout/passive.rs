//! TextEdit copies the whole script for undo and clones all selected glyphs,
//! even on a pointer-only redraw. Between interactions reuse the native
//! geometry and paint just the selected lines in the viewport. Cursor-only
//! gestures use the same persisted selection state as TextEdit.
use super::{Arc, Document, Galley, Rect, Ui, syntax, update_mesh_bounds};
use egui::{
    Event, EventFilter, Id, Key, Modifiers, OutputCommand, PointerButton, Pos2, Sense, Vec2,
    WidgetAtomResponse,
    emath::GuiRounding as _,
    output::IMEOutput,
    text::{CCursor, CCursorRange},
    text_edit::{TextEditOutput, TextEditState},
    text_selection::visuals::{paint_text_cursor, paint_text_selection},
};

fn select_all_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Key {
            key: Key::A,
            pressed: true,
            modifiers,
            ..
        } if modifiers.matches_logically(Modifiers::COMMAND)
    )
}

pub(super) struct Passive {
    focused: bool,
    range: Option<CCursorRange>,
    viewport_size: Vec2,
    galley_size: Vec2,
    origin: Pos2,
    rect: Rect,
    clip: Rect,
    ime: Option<IMEOutput>,
    since: f64,
    pub(super) painted: Option<Arc<Galley>>,
}

impl Document {
    pub(crate) fn remember_view(
        &mut self,
        ui: &Ui,
        origin: Pos2,
        viewport: Rect,
        out: &TextEditOutput,
    ) {
        let Some(cache) = &mut self.cache else { return };
        // Retain the spare row positions, not a second full script.
        if let Some(spare) = cache.spare.as_mut().and_then(Arc::get_mut) {
            spare.job = Arc::clone(&self.job);
        }
        cache.passive = None;
        // A native selection changes the galley. Leave preedit text,
        // accessibility and short scripts to TextEdit.
        if !Arc::ptr_eq(&cache.galley.job, &out.galley.job)
            || cache.rows.len() == self.lines.len()
            || ui.input(|i| i.events.iter().any(|e| matches!(e, Event::Ime(_))))
        {
            return;
        }
        let focused = out.response.has_focus();
        let range = out.state.cursor.char_range();
        let ime = ui.output(|o| o.ime);
        if focused
            && (ime.is_none()
                || range.is_none_or(|r| !r.is_empty() && Arc::ptr_eq(&cache.galley, &out.galley)))
        {
            return;
        }
        cache.passive = Some(Passive {
            focused,
            range,
            viewport_size: viewport.size(),
            galley_size: cache.galley.size(),
            origin,
            rect: out.response.rect,
            clip: out.text_clip_rect,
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
        let cache = self.cache.as_mut()?;
        let saved = cache.passive.as_mut()?;
        let focused = ui.memory(|m| m.has_focus(id));
        let delta = ui.next_widget_position() - saved.origin;
        let rect = saved.rect.translate(delta);
        let clip = saved.clip.translate(delta);
        let pos = clip.min.round_to_pixels(ui.pixels_per_point());
        let dragging_elsewhere = ui.ctx().dragged_id().is_some_and(|drag| drag != id);
        let editor_dragging = focused && ui.ctx().dragged_id() == Some(id);
        let editor_drag_end = focused && ui.ctx().drag_stopped_id() == Some(id);
        let editor_drag = editor_dragging || editor_drag_end;
        let select_all =
            focused && !editor_drag && ui.input(|i| i.events.iter().any(select_all_event));
        let copy =
            focused && !editor_drag && !select_all && ui.input(|i| i.events.contains(&Event::Copy));
        if saved.focused != focused
            || (focused && saved.range != Some(range))
            // Subtracting the scroll offset from both ends of the viewport
            // can change its computed size by a fraction of a physical pixel.
            || (saved.viewport_size - viewport.size()).abs().max_elem() * ui.pixels_per_point() > 0.5
            || cache.rows.len() == self.lines.len()
            || saved.galley_size != cache.galley.size()
            || !ui.is_enabled()
            || !ui.is_rect_visible(rect)
            || !ui.input(|i| {
                (!i.pointer.any_down() || dragging_elsewhere || editor_drag)
                    && i.events.iter().all(|e| {
                        matches!(
                            e,
                            Event::PointerMoved(_)
                                | Event::MouseMoved(_)
                                | Event::ModifiersChanged(_)
                                | Event::PointerGone
                                | Event::MouseWheel { .. }
                                | Event::Key { pressed: false, .. }
                        ) || (select_all && select_all_event(e))
                            || (copy && matches!(e, Event::Copy))
                            || (editor_drag && matches!(e,
                                Event::PointerButton {
                                    button: PointerButton::Primary, pressed: false, ..
                                }
                            ))
                    })
            })
        {
            return None;
        }
        let mut state = TextEditState::load(ui.ctx(), id)?;
        if state.cursor.char_range() != saved.range {
            return None;
        }
        let response = ui.interact(rect, id, Sense::click_and_drag());
        let select_all = select_all && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A));
        if select_all {
            state
                .cursor
                .set_char_range(Some(CCursorRange::select_all(&cache.galley)));
        } else if editor_drag && let Some(pointer) = response.interact_pointer_pos() {
            let at = cache.galley.cursor_from_pos(pointer - pos);
            state
                .cursor
                .pointer_interaction(ui, &response, at, &cache.galley, editor_dragging);
        }
        let selection = state
            .cursor
            .char_range()
            .map(|range| Self::clamp_indexed_range(&self.lines, range));
        let selected = focused && selection.is_some_and(|selection| selection != range);
        let range = if selected { selection.unwrap() } else { range };
        if selected {
            state.cursor.set_char_range(Some(range));
            state.clone().store(ui.ctx(), id);
            saved.range = Some(range);
            saved.painted = None;
            saved.since = ui.input(|i| i.time);
        }
        if (select_all || editor_drag_end) && !range.is_empty() {
            ui.ctx().send_cmd(OutputCommand::TextSelectionSettled(
                range.slice_str(&self.job.text).to_owned(),
            ));
        }
        if copy {
            ui.input_mut(|i| i.events.retain(|event| !matches!(event, Event::Copy)));
            if !range.is_empty() {
                ui.copy_text(range.slice_str(&self.job.text).to_owned());
            }
        }
        let offset = cache.galley.rows[cache.rows.start].pos.to_vec2();
        let galley = saved.painted.get_or_insert_with(|| {
            let lines = &self.lines[cache.rows.clone()];
            let first = &lines[0];
            let last = lines.last().unwrap();
            let last_char = last.first_char + last.chars;
            let [a, b] = range.sorted_cursors();
            let selected = focused && a.index.0 != b.index.0;
            let mut text = self.job.text[first.bytes.start..last.bytes.end].to_owned();
            let mut rows: Vec<_> = lines
                .iter()
                .map(|l| Arc::clone(l.layout.as_ref().unwrap()))
                .collect();
            // egui paints a selected newline when the range continues into
            // another row. A trailing empty row supplies its endpoint.
            let newline = selected && b.index.0 > last_char && cache.rows.end < self.lines.len();
            let font = &self.job.sections[0].format.font_id;
            if newline {
                text.push('\n');
                rows.push(
                    ui.fonts_mut(|f| f.layout_job(syntax::plain(String::new(), cache.dark, font))),
                );
            }
            let job = syntax::plain(text, cache.dark, font);
            let mut galley = Arc::new(Galley::concat(Arc::new(job), &rows, ui.pixels_per_point()));
            if selected {
                let [a, b] = [a, b].map(|c| {
                    CCursor::new(
                        c.index
                            .0
                            .clamp(first.first_char, last_char + usize::from(newline))
                            - first.first_char,
                    )
                });
                paint_text_selection(&mut galley, ui.visuals(), &CCursorRange::two(a, b), None);
            }
            // Use the native row positions even deep into a fractional-DPI
            // document. Include any selected whitespace in the paint bounds.
            let paint = Arc::make_mut(&mut galley);
            for (row, global) in paint
                .rows
                .iter_mut()
                .zip(&cache.galley.rows[cache.rows.start..])
            {
                row.pos = global.pos - offset;
            }
            update_mesh_bounds(paint, 0..paint.rows.len());
            galley
        });
        ui.advance_cursor_after_rect(rect);
        if response.hovered() {
            ui.set_cursor_icon(egui::CursorIcon::Text);
        }
        let painter = ui.painter_at(clip.expand(1.));
        painter.galley(pos + offset, Arc::clone(galley), ui.visuals().text_color());
        if focused {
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
            let primary = Self::indexed_cursor(&self.lines, range.primary);
            let caret = cache
                .galley
                .pos_from_layout_cursor(&primary)
                .translate(pos.to_vec2())
                .expand(1.5);
            if selected {
                ui.scroll_to_rect(caret, None);
            }
            if ui.input(|i| i.focused) {
                paint_text_cursor(ui, &painter, caret, ui.input(|i| i.time) - saved.since);
            }
            if let Some(mut ime) = saved.ime {
                let transform = ui
                    .ctx()
                    .layer_transform_to_global(ui.layer_id())
                    .unwrap_or_default();
                ime.rect = transform * clip;
                ime.cursor_rect = transform * caret;
                ui.output_mut(|o| o.ime = Some(ime));
            }
        }
        Some(TextEditOutput {
            response: WidgetAtomResponse::empty(response),
            galley: Arc::clone(&cache.galley),
            galley_pos: pos,
            text_clip_rect: clip,
            state,
            cursor_range: saved.range,
        })
    }
}

use crate::{
    FONT_SIZE, SqlEditor,
    completion::{Completion, Kind},
};
use database::Catalog;
use egui::{
    Align2, Event, EventFilter, FontId, Frame, Key, LayerId, Popup, PopupKind, Rect, ScrollArea,
    Sense, Stroke, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditOutput,
    vec2,
};
use theme::{Icon, Palette};

const ROW: f32 = 26.;
const VISIBLE: usize = 8;

pub(super) fn anchor(out: &TextEditOutput, cursor: CCursorRange) -> Rect {
    out.galley
        .pos_from_cursor(cursor.primary)
        .translate(out.galley_pos.to_vec2())
}

#[derive(Default)]
pub(super) struct Input {
    pub typed_bytes: usize,
    pub block_space: bool,
    pub on_popup: bool,
    pub scroll: bool,
    pub resumed: Option<bool>,
    manual: bool,
    typing: bool,
    accept: bool,
    movement: isize,
}

impl SqlEditor {
    // Consume only the popup's keys, leaving modified shortcuts to the editor/app.
    pub(super) fn completion_input(&mut self, ui: &Ui, can_focus: bool) -> Input {
        let mut keys = Input {
            scroll: std::mem::take(&mut self.reveal_cursor),
            manual: std::mem::take(&mut self.tools.manual_completion),
            ..Default::default()
        };
        if !can_focus || !ui.memory(|m| m.has_focus(self.id)) {
            self.dismiss_completion();
            return keys;
        }
        let layer = LayerId::new(PopupKind::Popup.order(), self.id.with("completion"));
        keys.on_popup = self.completion.is_some()
            && ui
                .ctx()
                .pointer_interact_pos()
                .and_then(|pos| ui.ctx().layer_id_at(pos))
                == Some(layer);
        ui.input_mut(|input| {
            if input.pointer.any_pressed() && !keys.on_popup {
                self.dismiss_completion();
            }
            let mut simple_text = true;
            input.events.retain(|event| {
                if matches!(
                    event,
                    Event::Paste(_)
                        | Event::Cut
                        | Event::Ime(_)
                        | Event::PointerButton { pressed: true, .. }
                ) {
                    simple_text = false;
                }
                if let Event::Text(text) = event {
                    keys.typing = true;
                    keys.block_space |= self.auto_pairs && text.contains(' ');
                    if self.auto_indent || self.auto_pairs {
                        keys.typed_bytes += text.len();
                    }
                }
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = event
                else {
                    return true;
                };
                if matches!(key, Key::Backspace | Key::Delete) {
                    keys.typing = true;
                }
                if matches!(
                    key,
                    Key::ArrowLeft
                        | Key::ArrowRight
                        | Key::ArrowUp
                        | Key::ArrowDown
                        | Key::Home
                        | Key::End
                        | Key::Delete
                        | Key::Backspace
                ) {
                    simple_text = false;
                }
                if *key == Key::Escape && modifiers.is_none() && self.completion.is_none() {
                    self.dismiss_completion();
                    if self.block_fields.take().is_some() {
                        return false;
                    }
                }
                if self.completion.is_none() || !modifiers.is_none() {
                    return true;
                }
                match key {
                    Key::Escape => self.dismiss_completion(),
                    Key::ArrowDown => keys.movement += 1,
                    Key::ArrowUp => keys.movement -= 1,
                    Key::Tab | Key::Enter => keys.accept = true,
                    _ => return true,
                }
                false
            });
            keys.block_space &= simple_text;
        });
        keys
    }

    pub(super) fn show_completion(
        &mut self,
        ui: &Ui,
        out: TextEditOutput,
        keys: Input,
        previous: CCursorRange,
        catalog: Option<&Catalog>,
    ) {
        if !out.response.has_focus() || !self.selection.is_empty() {
            self.dismiss_completion();
            return;
        }
        let typing = out.response.changed() && keys.typing;
        let now = ui.input(|i| i.time);
        if keys.manual || out.response.changed() || previous != self.selection {
            self.dismiss_completion();
        }
        if typing
            && !keys.manual
            && (self.text.len() > 64 * 1024
                || catalog.is_some_and(|c| {
                    c.schemas.iter().map(|s| s.objects.len()).sum::<usize>() > 4096
                }))
        {
            self.complete_after = Some(now + 0.1);
        }
        let mut refresh = keys.manual
            || typing
            || (keys.resumed.is_some()
                && !keys.accept
                && previous == self.selection
                && !out.response.changed());
        if let Some(due) = self.complete_after {
            if now < due {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs_f64(due - now));
                return;
            }
            self.complete_after = None;
            refresh = true;
        }
        if refresh {
            let manual = keys.manual || keys.resumed.unwrap_or(false);
            if self.auto_pairs && !manual && self.at_block_opener() {
                return;
            }
            self.completion = self.suggest(catalog, manual);
        }
        let disconnected;
        let status = match catalog {
            _ if !self.demand.completing() => None,
            None if self.connecting => Some("Conectando…"),
            None => {
                let bindings = shortcuts::bindings(ui.ctx());
                Some(match bindings.query_refresh_hint() {
                    "" => "Desconectado. Clique em Atualizar para reconectar.",
                    key => {
                        disconnected = format!("Desconectado. Pressione {key} para reconectar.");
                        disconnected.as_str()
                    }
                })
            }
            Some(_) if self.catalog_failed => {
                Some("Catálogo indisponível. Atualize no Explorador.")
            }
            Some(_) => Some("Carregando catálogo…"),
        };
        if self.completion.is_none() && status.is_none() {
            return;
        }
        let caret = anchor(&out, self.selection);
        if !refresh && !keys.scroll && !caret.intersects(out.text_clip_rect) {
            self.dismiss_completion();
            return;
        }
        let Some(list) = &mut self.completion else {
            completion_popup(ui, &out, caret).show(|ui| {
                ui.weak(status.unwrap());
            });
            return;
        };
        if keys.movement != 0 {
            list.manual = true;
        }
        list.selected =
            (list.selected as isize + keys.movement).rem_euclid(list.items.len() as isize) as usize;
        let clicked = !keys.accept
            && list.popup(
                ui,
                &out,
                caret,
                refresh || keys.scroll || keys.movement != 0,
                status,
            );
        if keys.accept || clicked {
            self.accept(ui, out, catalog);
        }
    }

    pub(super) fn lock_completion_keys(&self, ui: &Ui) {
        if self.completion.is_some() || self.block_fields.is_some() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    self.id,
                    EventFilter {
                        escape: true,
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                    },
                )
            });
        }
    }

    fn suggest(&mut self, catalog: Option<&Catalog>, manual: bool) -> Option<Completion> {
        // A middle-click paste can update the text after the last layout.
        let (start, cursor) = if let Some(doc) = &self.highlighted
            && doc.matches(&self.text)
        {
            let cursor = doc.cursor_byte(self.selection.primary.index.0);
            (self.brackets.completion_start(self.engine, cursor), cursor)
        } else {
            (0, self.cursor_byte())
        };
        let mut list = Completion::suggest_with(
            self.engine,
            self.oracle_legacy,
            &self.text[start..],
            cursor - start,
            catalog,
            manual,
            &mut self.demand,
        )?;
        list.replace.start += start;
        list.replace.end += start;
        Some(list)
    }

    fn accept(&mut self, ui: &Ui, out: TextEditOutput, catalog: Option<&Catalog>) {
        let list = self.completion.take().unwrap();
        self.demand.dismiss_completion();
        let item = &list.items[list.selected];
        let mut state = out.state;
        // Keep Tab/Enter or a click as one undoable edit, separate from typing.
        let mut undo = state.undoer();
        undo.add_undo(&(self.selection, self.text.as_str().to_owned()));
        state.set_undoer(undo);
        let end = list.replace.start + item.insert.len();
        self.text.replace_range(list.replace, &item.insert);
        crate::layout::Document::sync_editor(
            &mut self.highlighted,
            &mut self.brackets,
            self.engine,
            &self.text,
            &mut self.tools.bookmarks,
        );
        self.text_changed();
        self.selection = CCursorRange::one(CCursor::new(self.text[..end].chars().count()));
        state.cursor.set_char_range(Some(self.selection));
        state.store(ui.ctx(), self.id);
        self.reveal_cursor = true;
        if item.kind == Kind::Keyword
            && !(self.auto_pairs && self.expand_block(ui.ctx(), 0))
            && self.auto_indent
        {
            self.try_indent(ui.ctx(), 0);
        }
        if item.insert.ends_with('.') {
            self.completion = self.suggest(catalog, false);
        }
        ui.ctx().request_discard("layout after SQL completion");
    }
}

fn completion_popup(ui: &Ui, out: &TextEditOutput, caret: Rect) -> Popup<'static> {
    let p = Palette::for_ui(ui);
    let frame = Frame::NONE
        .fill(p.surface)
        .inner_margin(4)
        .corner_radius(6)
        .stroke(Stroke::new(1., p.line));
    Popup::from_response(&out.response)
        .id(out.response.id.with("completion"))
        .anchor(caret)
        .gap(3.)
        .frame(frame)
        .style(ui.style().as_ref().clone())
}

impl Completion {
    fn popup(
        &mut self,
        ui: &Ui,
        out: &TextEditOutput,
        caret: Rect,
        reveal: bool,
        status: Option<&str>,
    ) -> bool {
        let width = (ui.ctx().content_rect().width() - 24.).clamp(100., 370.);
        let p = Palette::for_ui(ui);
        let font = theme::editor_text_font(ui, FONT_SIZE);
        let row_height = ROW + (font.size - FONT_SIZE).max(0.0);
        let mut clicked = false;
        completion_popup(ui, out, caret).width(width).show(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.;
            let height = self.items.len().min(VISIBLE) as f32 * row_height;
            ui.set_height(
                height
                    + if self.limited || status.is_some() {
                        20.
                    } else {
                        0.
                    },
            );
            let mut scroll = ScrollArea::vertical()
                .animated(false)
                .max_height(height)
                .min_scrolled_height(0.);
            if reveal {
                scroll = scroll.vertical_scroll_offset(
                    self.selected.saturating_sub(VISIBLE - 1) as f32 * row_height,
                );
            }
            let icons = ui.fonts(|f| f.families().contains(&theme::icon_font(14.).family));
            scroll.show_rows(ui, row_height, self.items.len(), |ui, rows| {
                for i in rows {
                    let item = &self.items[i];
                    let (rect, response) = ui.allocate_exact_size(
                        vec2(ui.available_width(), row_height),
                        Sense::click(),
                    );
                    if response.hovered() && ui.input(|input| input.pointer.is_moving()) {
                        self.selected = i;
                    }
                    if response.clicked() {
                        self.selected = i;
                        clicked = true;
                    }
                    if i == self.selected {
                        ui.painter().rect_filled(rect, 4., p.tint);
                    }
                    let icon = match item.kind {
                        Kind::Table => Icon::Table2,
                        Kind::View => Icon::Layers,
                        Kind::Column => Icon::Columns2,
                        Kind::Keyword => Icon::SquareTerminal,
                        Kind::Function => Icon::SquareFunction,
                        Kind::Schema => Icon::Database,
                        Kind::Alias => Icon::Braces,
                    };
                    if icons {
                        ui.painter().text(
                            rect.left_center() + vec2(15., 0.),
                            Align2::CENTER_CENTER,
                            char::from(icon),
                            theme::icon_font(14.),
                            p.accent,
                        );
                    }
                    let mut main = rect.shrink2(vec2(8., 0.));
                    if icons {
                        main.min.x += 21.;
                    }
                    let mut detail = main;
                    detail.min.x += detail.width() * 0.58;
                    let label = ui.painter_at(detail).text(
                        detail.right_center(),
                        Align2::RIGHT_CENTER,
                        &item.detail,
                        FontId::proportional(12.),
                        p.muted,
                    );
                    main.max.x = label.left().max(detail.left()) - 10.;
                    let title = ui.painter_at(main).text(
                        main.left_center(),
                        Align2::LEFT_CENTER,
                        &item.insert,
                        font.clone(),
                        p.text,
                    );
                    if title.width() > main.width() || label.width() > detail.width() {
                        response.on_hover_text(format!("{}\n{}", item.insert, item.detail));
                    }
                }
            });
            if let Some(status) = status {
                ui.weak(status);
            } else if self.limited {
                let keys = shortcuts::bindings(ui.ctx());
                let key = keys.hint(shortcuts::Action::Complete);
                let tip = if key.is_empty() {
                    "Digite mais para filtrar as sugestões".to_owned()
                } else {
                    format!("Digite mais ou use {key} para ver todas")
                };
                ui.add(egui::Label::new(egui::RichText::new(tip).weak().size(11.)).truncate());
            }
        });
        clicked
    }
}

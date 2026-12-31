use super::{Command, Id, Panel, Tools};
use egui::{
    Align, Button, EventFilter, Key, Layout, Modifiers, RichText, Stroke, TextEdit, Ui, UiBuilder,
    text::CCursorRange, text_edit::TextEditState, vec2,
};
use shortcuts::{Action, bindings};
use theme::{Icon, Palette};

fn field(ui: &mut Ui, id: Id, text: &mut String, hint: &str, width: f32, focus: bool) -> bool {
    if focus {
        ui.memory_mut(|m| m.request_focus(id));
        let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(CCursorRange::select_all_str(text)));
        state.store(ui.ctx(), id);
    }
    let response = ui.add(
        TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .desired_width(width.max(12.))
            .margin(egui::Margin::symmetric(6, 4))
            .event_filter(EventFilter {
                tab: true,
                escape: true,
                horizontal_arrows: true,
                ..Default::default()
            }),
    );
    if focus {
        response.request_focus();
    }
    response.changed()
}

fn tool(ui: &mut Ui, icon: Icon, hint: &str, selected: bool) -> bool {
    let p = Palette::for_ui(ui);
    let icon = theme::icon(icon, 15., if selected { p.accent } else { p.muted });
    let mut button = Button::new(icon).frame_when_inactive(selected);
    if selected {
        button = button.fill(p.tint);
    }
    ui.add_sized([25., 24.], button)
        .on_hover_text(hint)
        .clicked()
}

impl Tools {
    pub(super) fn line_target(&self, text: &str) -> Option<usize> {
        let (line, col) = self
            .line
            .trim()
            .split_once(':')
            .unwrap_or((&self.line, "1"));
        let line = line.trim().parse::<usize>().ok()?.checked_sub(1)?;
        let col = col.trim().parse::<usize>().ok()?.checked_sub(1)?;
        let mut lines = text.split('\n');
        let mut offset = 0;
        for _ in 0..line {
            offset += lines.next()?.chars().count() + 1;
        }
        let len = lines.next()?.trim_end_matches('\r').chars().count();
        Some(offset + col.min(len))
    }

    pub(super) fn bar(
        &mut self,
        ui: &mut Ui,
        id: Id,
        panel: Panel,
        focus: bool,
        changed: &mut bool,
        text: &str,
    ) -> Option<Command> {
        let p = Palette::for_ui(ui);
        let expanded = panel == Panel::Replace;
        let height = if expanded { 66. } else { 36. };
        let (_, rect) = ui.allocate_space(vec2(ui.available_width(), height));
        ui.painter().rect_filled(rect, 0., p.subtle);
        ui.painter().line_segment(
            [rect.left_bottom(), rect.right_bottom()],
            Stroke::new(1., p.line),
        );
        let mut bar = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(vec2(6., 5.)))
                .layout(Layout::top_down(Align::Min)),
        );
        bar.shrink_clip_rect(rect);
        bar.spacing_mut().item_spacing = vec2(3., 4.);
        bar.spacing_mut().interact_size = vec2(22., 24.);
        bar.spacing_mut().button_padding.x = 4.;
        let mut action = None;
        let find = id.with("find");
        let replacement = id.with("replacement");
        let tab = expanded
            && ui.memory(|m| m.has_focus(find) || m.has_focus(replacement))
            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab));
        let to_replace = tab && ui.memory(|m| m.has_focus(find));
        if panel == Panel::Line {
            bar.horizontal(|ui| {
                ui.label("Ir para linha");
                field(
                    ui,
                    id.with("line"),
                    &mut self.line,
                    "Linha:coluna",
                    96.,
                    focus,
                );
                let valid = self.line_target(text).is_some();
                if ui.add_enabled(valid, Button::new("Ir")).clicked() {
                    action = Some(Command::Go);
                }
                if !valid {
                    ui.colored_label(p.danger, "Linha inválida");
                } else if ui.available_width() > 150. {
                    ui.colored_label(p.muted, "Linha ou linha:coluna");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if tool(ui, Icon::X, "Fechar  ·  Esc", false) {
                        action = Some(Command::Close);
                    }
                });
            });
            return action;
        }
        let width = bar.available_width();
        let narrow = width < 420.;
        let mut input_width = 0.;
        let s = &mut self.search;
        let keys = bindings(ui.ctx());
        bar.horizontal(|ui| {
            let icon = if expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            if tool(
                ui,
                icon,
                &keys.tooltip(Action::Replace, "Mostrar ou ocultar substituição"),
                false,
            ) {
                self.panel = Some(if expanded {
                    Panel::Find
                } else {
                    Panel::Replace
                });
                ui.memory_mut(|m| m.request_focus(find));
            }
            input_width =
                (width - 8. * 28. - 12. - if narrow { 44. } else { 72. }).clamp(40., 540.);
            *changed |= field(
                ui,
                find,
                &mut s.query,
                "Localizar",
                input_width,
                focus || (tab && !to_replace),
            );
            for (icon, hint, option) in [
                (
                    Icon::CaseSensitive,
                    "Diferenciar maiúsculas e minúsculas",
                    &mut s.case,
                ),
                (Icon::WholeWord, "Palavra inteira", &mut s.word),
                (Icon::Regex, "Expressão regular", &mut s.regex),
            ] {
                if tool(ui, icon, hint, *option) {
                    *option = !*option;
                    *changed = true;
                }
            }
            ui.add_enabled_ui(self.original.is_some(), |ui| {
                if tool(
                    ui,
                    Icon::TextSelect,
                    "Buscar apenas na seleção original",
                    s.scope.is_some(),
                ) {
                    s.scope = if s.scope.is_some() {
                        None
                    } else {
                        self.original.clone()
                    };
                    *changed = true;
                }
            })
            .response
            .on_disabled_hover_text("Selecione um trecho no script antes de abrir a busca.");
            if *changed && !focus && !ui.memory(|m| m.has_focus(find)) {
                ui.memory_mut(|m| m.request_focus(find));
            }
            let status = if s.error.is_some() {
                "Erro".into()
            } else if s.query.is_empty() {
                String::new()
            } else {
                format!("{}/{}", s.current.map_or(0, |i| i + 1), s.hits.len())
            };
            let color = if s.hits.is_empty() { p.danger } else { p.muted };
            let label = egui::Label::new(RichText::new(&status).color(color).size(12.)).truncate();
            ui.add_sized([if narrow { 38. } else { 66. }, 24.], label)
                .on_hover_text(s.error.as_ref().unwrap_or(&status));
            for (icon, label, command, back) in [
                (Icon::ArrowUp, "Anterior", Action::FindPrevious, true),
                (Icon::ArrowDown, "Próxima", Action::FindNext, false),
            ] {
                if tool(ui, icon, &keys.tooltip(command, label), false) {
                    action = Some(Command::Step(back));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tool(ui, Icon::X, "Fechar  ·  Esc", false) {
                    action = Some(Command::Close);
                }
            });
        });
        if expanded {
            bar.horizontal(|ui| {
                ui.add_space(29.);
                field(
                    ui,
                    replacement,
                    &mut s.replacement,
                    "Substituir por",
                    input_width,
                    to_replace,
                );
                ui.add_enabled_ui(!s.hits.is_empty(), |ui| {
                    if ui
                        .button("Substituir")
                        .on_hover_text(
                            keys.tooltip(
                                Action::ReplaceNext,
                                "Substituir ocorrência atual  ·  Enter",
                            ),
                        )
                        .clicked()
                    {
                        action = Some(Command::Replace(false));
                    }
                    if ui.button("Substituir tudo").clicked() {
                        action = Some(Command::Replace(true));
                    }
                });
                if let Some(n) = s.replaced
                    && ui.available_width() > 62.
                {
                    let text = if n == 1 {
                        "1 troca".into()
                    } else {
                        format!("{n} trocas")
                    };
                    ui.add(
                        egui::Label::new(RichText::new(text).color(p.accent).size(12.)).truncate(),
                    );
                }
            });
        }
        action
    }
}

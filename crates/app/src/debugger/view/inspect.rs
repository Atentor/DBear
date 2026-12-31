use super::*;
use egui::{Button, Grid, Label, TextEdit, vec2};

impl Debugger {
    pub(super) fn stack(&mut self, ui: &mut Ui) {
        let Some(pause) = &self.paused else {
            note(
                ui,
                "A pilha de chamadas aparece quando a execução é pausada.",
            );
            return;
        };
        let mut select = None;
        ScrollArea::vertical()
            .id_salt("debug-stack-rows")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                Frame::NONE.inner_margin(6).show(ui, |ui| {
                    for frame in &pause.stack {
                        let title =
                            format!("#{}   ·   L{}   {}", frame.level, frame.line, frame.title);
                        let current = frame.level == pause.selected;
                        let button = Button::selectable(current, &title)
                            .truncate()
                            .min_size(vec2(ui.available_width(), 26.));
                        if ui
                            .add_enabled(self.state == State::Paused, button)
                            .on_hover_text(&title)
                            .clicked()
                        {
                            if current {
                                self.reveal = true;
                            } else {
                                select = Some(frame.level);
                            }
                        }
                    }
                });
            });
        if let Some(level) = select {
            self.command(Command::SelectFrame(level));
        }
    }

    pub(super) fn points(&mut self, ui: &mut Ui) {
        if self.breakpoints.is_empty() {
            note(
                ui,
                &shortcuts::bindings(ui.ctx()).tooltip(
                    Action::DebugBreakpoint,
                    "Clique no número de uma linha para marcar um ponto de parada.",
                ),
            );
            return;
        }
        let mut remove = None;
        let editable = self.editable();
        ScrollArea::vertical()
            .id_salt("debug-points")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                for &point in &self.breakpoints {
                    let current = point.oid == self.source.oid;
                    let name = if current {
                        Some(&self.source.title)
                    } else if point.oid == self.target.oid {
                        self.routine.as_ref().map(|r| &r.source.title)
                    } else {
                        self.paused.as_ref().and_then(|pause| {
                            pause
                                .stack
                                .iter()
                                .find(|frame| frame.oid == point.oid)
                                .map(|frame| &frame.title)
                        })
                    };
                    let title = name
                        .cloned()
                        .unwrap_or_else(|| format!("OID {}", point.oid));
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled_ui(editable, |ui| {
                                ui::tool(ui, Icon::X, "Remover ponto de parada")
                            })
                            .inner
                        {
                            remove = Some(point);
                        }
                        let label = format!("Linha {}   ·   {title}", point.line);
                        if ui
                            .add_enabled(
                                current,
                                Button::selectable(self.view.cursor == Some(point), label)
                                    .truncate(),
                            )
                            .on_disabled_hover_text(
                                "Selecione esta rotina na pilha para ver a linha.",
                            )
                            .clicked()
                        {
                            self.view.cursor = Some(point);
                            self.view.scroll = true;
                        }
                    });
                }
            });
        if let Some(point) = remove {
            self.set_breakpoint(point, false);
        }
    }

    fn watch_input(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let enabled = self.editable();
        bar(ui, 37., 8., p.surface, |ui| {
            let hint = if self.engine == Engine::Oracle {
                "Nome, campo ou expressão numérica"
            } else {
                "Nome da variável"
            };
            let width = (ui.available_width() - 140.).clamp(65., 360.);
            let field = ui.add_enabled(
                enabled,
                TextEdit::singleline(&mut self.view.watch)
                    .id_salt("watch-input")
                    .desired_width(width)
                    .char_limit(256)
                    .hint_text(hint),
            );
            let raw = self.view.watch.trim();
            let name = match self.engine {
                Engine::Oracle if !raw.contains(['\'', '"']) => raw.to_uppercase(),
                _ => raw.to_owned(),
            };
            let valid = enabled
                && !name.is_empty()
                && name.len() <= 256
                && !name.chars().any(char::is_control)
                && self.watches.len() < 100
                && !self.watches.contains(&name);
            let submit = ui
                .add_enabled_ui(valid, |ui| action(ui, Icon::Plus, "Monitorar", Kind::Plain))
                .inner
                .on_disabled_hover_text(
                    "Informe um nome novo, com até 256 bytes. Limite de 100 variáveis.",
                )
                .clicked();
            if valid
                && (submit || field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                self.view.watch.clear();
                self.watch(name, true);
                field.request_focus();
            }
            self.view.track_input(&field);
        });
    }

    pub(super) fn variables(&mut self, ui: &mut Ui, watch: bool) {
        if watch {
            self.watch_input(ui);
        }
        let variables = self.paused.as_ref().map_or(&[][..], |p| &p.variables[..]);
        if watch && self.watches.is_empty() {
            note(
                ui,
                if self.engine == Engine::Oracle {
                    "Informe um nome, campo de registro ou uma expressão numérica como TOTAL * 2."
                } else {
                    "Informe o nome da variável ou clique no ícone de olho em Variáveis."
                },
            );
            return;
        }
        if !watch && variables.is_empty() {
            let hint = if self.paused.is_some() {
                "Nenhuma variável disponível neste nível da pilha. Use Monitorar para procurar por nome."
            } else {
                "Os valores locais aparecem quando a execução é pausada."
            };
            note(ui, hint);
            return;
        }
        let mut change = None;
        let count = if watch {
            self.watches.len()
        } else {
            variables.len()
        };
        let header_font = theme::grid_font(ui, bold(13.));
        let body_font = theme::grid_font(ui, egui::FontId::proportional(13.));
        let value_font = theme::grid_font(ui, theme::script_font());
        let row_height = ui.fonts_mut(|fonts| {
            let text_height = fonts
                .row_height(&header_font)
                .max(fonts.row_height(&body_font))
                .max(fonts.row_height(&value_font));
            ui::ACTION_HEIGHT.max(text_height + 4.)
        });
        let column_scale = (body_font.size / 13.).max(1.);
        ScrollArea::both()
            .id_salt(("debug-vars", watch))
            .auto_shrink([false; 2])
            .show_rows(ui, row_height, count + 1, |ui, rows| {
                Frame::NONE
                    .inner_margin(egui::Margin::symmetric(7, 0))
                    .show(ui, |ui| {
                        Grid::new(("variables", watch))
                            .start_row(rows.start)
                            .min_row_height(row_height)
                            .striped(true)
                            .max_col_width(400. * column_scale)
                            .spacing(vec2(14., ui.spacing().item_spacing.y))
                            .show(ui, |ui| {
                                for row in rows {
                                    if row == 0 {
                                        heading(ui, ["", "Nome", "Tipo", "Valor"], &header_font);
                                        continue;
                                    }
                                    let i = row - 1;
                                    let (name, variable) = if watch {
                                        let name = &self.watches[i];
                                        (name, variables.iter().find(|v| v.name == *name))
                                    } else {
                                        (&variables[i].name, Some(&variables[i]))
                                    };
                                    let pinned = watch || self.watches.contains(name);
                                    let (icon, hint) = if pinned {
                                        (Icon::EyeOff, "Parar de monitorar")
                                    } else {
                                        (Icon::Eye, "Monitorar variável")
                                    };
                                    if ui
                                        .add_enabled_ui(self.editable(), |ui| {
                                            ui::tool(ui, icon, hint)
                                        })
                                        .inner
                                    {
                                        change = Some((name.clone(), !pinned));
                                    }
                                    ui.add(Label::new(RichText::new(name).font(body_font.clone())).truncate());
                                    ui.add(
                                        Label::new(
                                            RichText::new(variable.map_or("—", |v| &v.data_type))
                                                .font(body_font.clone()),
                                        )
                                        .truncate(),
                                    );
                                    if let Some(var) = variable {
                                        cell(ui, var.value.as_deref(), value_font.clone());
                                    } else {
                                        let text = if self.paused.is_some() && self.engine == Engine::Oracle && name.contains('(') {
                                            "Índice indisponível. O monitor aceita nomes e expressões aritméticas."
                                        } else if self.paused.is_some() {
                                            "Fora do escopo"
                                        } else {
                                            "Aguardando pausa"
                                        };
                                        ui.label(RichText::new(text).font(body_font.clone()).color(palette(ui).muted));
                                    }
                                    ui.end_row();
                                }
                            });
                    });
            });
        if let Some((name, add)) = change {
            self.watch(name, add);
        }
    }

    pub(super) fn messages_view(&self, ui: &mut Ui) {
        if self.error.is_none() && self.messages.is_empty() {
            note(ui, "Nenhuma mensagem do servidor.");
            return;
        }
        ScrollArea::vertical()
            .id_salt("debug-messages")
            .stick_to_bottom(true)
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                Frame::NONE.inner_margin(8).show(ui, |ui| {
                    for message in &self.messages {
                        ui.add(
                            Label::new(RichText::new(message).font(theme::script_font()))
                                .selectable(true)
                                .wrap(),
                        );
                    }
                    if let Some(error) = &self.error {
                        ui.add(
                            Label::new(RichText::new(error).color(palette(ui).danger))
                                .selectable(true)
                                .wrap(),
                        );
                    }
                });
            });
    }

    pub(super) fn results(&mut self, ui: &mut Ui) {
        let Some(out) = &self.output else {
            note(
                ui,
                if self.attach {
                    "A sessão de origem recebe o resultado da chamada."
                } else {
                    "O resultado aparece ao concluir a chamada."
                },
            );
            return;
        };
        if !out.summary.is_empty() {
            Frame::NONE.inner_margin(7).show(ui, |ui| {
                ui.add(Label::new(&out.summary).selectable(true).wrap());
            });
        }
        if !out.columns.is_empty() {
            let (rows, grid) = self.view.result.get_or_insert_with(|| {
                let rows = database::ResultSet {
                    columns: out.columns.clone(),
                    rows: out.rows.clone(),
                    ..Default::default()
                };
                (rows, data_grid::DataGrid::default())
            });
            grid.show(ui, rows);
        }
    }
}

fn heading<'a>(ui: &mut Ui, names: impl IntoIterator<Item = &'a str>, font: &egui::FontId) {
    for name in names {
        ui.add(
            Label::new(
                RichText::new(name)
                    .font(font.clone())
                    .color(palette(ui).muted),
            )
            .truncate(),
        );
    }
    ui.end_row();
}

fn cell(ui: &mut Ui, value: Option<&str>, font: egui::FontId) {
    let p = palette(ui);
    let (label, ink) = match value {
        None => ("NULL", p.muted),
        Some("") => ("''", p.muted),
        Some(text) => (text, p.text),
    };
    let response = ui.add(
        Label::new(RichText::new(label).font(font).color(ink))
            .selectable(true)
            .truncate(),
    );
    if let Some(text) = value {
        response.on_hover_text(text).context_menu(|ui| {
            if ui.button("Copiar valor").clicked() {
                ui.ctx().copy_text(text.to_owned());
                ui.close();
            }
        });
    }
}

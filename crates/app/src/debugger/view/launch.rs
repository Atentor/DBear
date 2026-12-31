use super::super::{Argument, ArgumentMode};
use super::*;
use database::debug::Parameter;
use egui::{FontId, Margin, TextEdit, vec2};

impl Debugger {
    fn impact(attach: bool, rollback: bool, engine: Engine) -> &'static str {
        if attach && engine == Engine::Oracle {
            "Use uma sessão de teste com DBMS_DEBUG habilitado na mesma instância. A aplicação de origem controla o resultado e a transação."
        } else if attach {
            "A próxima chamada desta rotina em qualquer sessão do banco poderá ficar em pausa. Parar libera a chamada. A transação e o resultado ficam sob controle da sessão de origem."
        } else if !rollback {
            "A execução pode gravar alterações definitivas no banco."
        } else if engine == Engine::Oracle {
            "O DBear solicita rollback ao final. COMMIT interno, DDL, transações autônomas e efeitos externos podem persistir."
        } else {
            "O DBear executa em uma transação e solicita rollback ao final. COMMIT interno falha. Sequências e efeitos externos podem persistir."
        }
    }

    pub(super) fn arguments_view(&mut self, ui: &mut Ui) {
        let Some(routine) = &self.routine else {
            note(ui, "Os parâmetros aparecem após a leitura da rotina.");
            return;
        };
        let p = palette(ui);
        let ready = self.state == State::Ready;
        ScrollArea::vertical()
            .id_salt("debug-arguments")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                Frame::NONE
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(12., 8.);
                        ui.horizontal_wrapped(|ui| {
                            if routine.can_attach {
                                ui.add_enabled_ui(ready && routine.invocation.is_some(), |ui| {
                                    ui.radio_value(&mut self.attach, false, "Executar aqui");
                                });
                                ui.add_enabled_ui(ready, |ui| {
                                    ui.radio_value(
                                        &mut self.attach,
                                        true,
                                        "Aguardar chamada externa",
                                    );
                                });
                            }
                            if self.engine == Engine::PostgreSql
                                && !self.attach
                                && routine.invocation.is_some()
                            {
                                ui.add_enabled_ui(ready, |ui| {
                                    ui.checkbox(&mut self.rollback, "Rollback ao final");
                                });
                            }
                        });
                        if let Some(error) = &self.error {
                            ui.colored_label(p.danger, error);
                        }
                        if self.attach && self.engine == Engine::Oracle {
                            ui.label(
                            "Identificador retornado por DBMS_DEBUG.INITIALIZE na sessão de origem",
                        );
                            let field = ui.add_enabled(
                                ready,
                                TextEdit::singleline(&mut *self.session_id)
                                    .id_salt("debug-session-id")
                                    .password(true)
                                    .char_limit(256)
                                    .desired_width(360.),
                            );
                            self.view.track_input(&field);
                        } else if !routine.diagnostic.is_empty() {
                            ui.colored_label(p.warning, &routine.diagnostic);
                        }
                        if self.attach
                            || (routine.invocation.is_some()
                                && (!self.rollback
                                    || self.engine == Engine::PostgreSql
                                    || routine.diagnostic.is_empty()))
                        {
                            let color = if self.attach || !self.rollback {
                                p.warning
                            } else {
                                p.muted
                            };
                            ui.label(
                                RichText::new(Self::impact(
                                    self.attach,
                                    self.rollback,
                                    self.engine,
                                ))
                                .size(12.)
                                .color(color),
                            );
                        }
                        if self.attach || routine.invocation.is_none() {
                            return;
                        }
                        ui.separator();
                        if routine.invocation.as_ref().is_some_and(|s| !s.is_empty()) {
                            if !routine.templates.is_empty() {
                                ui.add_enabled_ui(ready,|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        egui::ComboBox::from_id_salt("debug-template")
                                            .width(ui.available_width().clamp(120.,350.))
                                            .selected_text(self.view.template.and_then(|i|routine.templates.get(i)).map_or("Membro ou sobrecarga",|v|v.0.as_str()))
                                            .show_ui(ui,|ui|{
                                                for (i,(signature,_)) in routine.templates.iter().enumerate(){
                                                    ui.selectable_value(&mut self.view.template,Some(i),signature);
                                                }
                                            });
                                        if let Some((_,sql))=self.view.template.and_then(|i|routine.templates.get(i))
                                            && ui.button("Substituir bloco").clicked() {
                                                self.invocation.clone_from(sql);
                                            }
                                    });
                                });
                                ui.weak("Preencha as variáveis no bloco. O bind :dbear_cursor exibe uma prévia de um SYS_REFCURSOR de saída.");
                            }
                            ui.label("Bloco PL/SQL para chamar a rotina, sem a barra final (/)");
                            let field = ui.add_enabled(
                                ready,
                                TextEdit::multiline(&mut self.invocation)
                                    .id_salt("debug-invocation")
                                    .code_editor()
                                    .font(theme::script_text_font(ui))
                                    .desired_rows(4)
                                    .desired_width(f32::INFINITY),
                            );
                            self.view.track_input(&field);
                        } else if routine.parameters.is_empty() {
                            ui.colored_label(p.muted, "Esta rotina não recebe parâmetros.");
                        } else {
                            let width = ui.available_width();
                            let narrow = width
                                < if self.engine == Engine::Oracle {
                                    530.
                                } else {
                                    380.
                                };
                            let label_width = (width * 0.32).min(260.);
                            let mut inputs = self.arguments.iter_mut();
                            for (i, param) in routine.parameters.iter().enumerate() {
                                let name = if param.name.is_empty() {
                                    format!("Parâmetro {}", i + 1)
                                } else {
                                    param.name.clone()
                                };
                                let details = format!("  ·  {} {}", param.mode, param.data_type);
                                let mut label = egui::text::LayoutJob::default();
                                label.append(
                                    &name,
                                    0.,
                                    egui::TextFormat::simple(bold(13.), p.text),
                                );
                                label.append(
                                    &details,
                                    0.,
                                    egui::TextFormat::simple(FontId::proportional(12.), p.muted),
                                );
                                let label = egui::Label::new(label);
                                let inline_label = if narrow {
                                    ui.add(label.wrap());
                                    None
                                } else {
                                    Some(label)
                                };
                                ui.horizontal(|ui| {
                                    if let Some(label) = inline_label {
                                        ui.allocate_ui_with_layout(
                                            vec2(label_width, 0.),
                                            Layout::left_to_right(Align::Center),
                                            |ui| {
                                                ui.set_width(label_width);
                                                ui.add(label.truncate())
                                                    .on_hover_text(format!("{name}{details}"));
                                            },
                                        );
                                    }
                                    if param.input
                                        && let Some(arg) = inputs.next()
                                    {
                                        ui.push_id(("debug-arg", self.target.oid, i), |ui| {
                                            ui.add_enabled_ui(ready, |ui| {
                                                if let Some(field) =
                                                    input(ui, self.engine, param, arg)
                                                {
                                                    self.view.track_input(&field);
                                                }
                                            });
                                        });
                                    } else {
                                        ui.weak("Saída");
                                    }
                                });
                            }
                        }
                    });
            });
    }

    pub(super) fn confirm_launch(&mut self, ui: &Ui) {
        let title = match (self.attach, self.production) {
            (true, true) => "Aguardar chamada em produção?",
            (true, false) => "Aguardar chamada externa?",
            (false, true) => "Depurar em produção?",
            (false, false) => "Executar rotina?",
        };
        let response = ui::dialog(ui.ctx(), ui.scope_id().with("debug-confirm"), 478., |ui| {
            let p = palette(ui);
            ui.label(RichText::new(title).font(bold(19.)));
            ScrollArea::vertical()
                .max_height(ui::dialog_body_height(ui.ctx()))
                .show(ui, |ui| {
                    ui.label(&self.destination);
                    ui.label(RichText::new(&self.source.title).font(bold(14.)));
                    ui.colored_label(
                        p.warning,
                        Self::impact(self.attach, self.rollback, self.engine),
                    );
                    if !self.attach && !self.invocation.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&self.invocation).font(theme::script_text_font(ui)),
                            )
                            .wrap(),
                        );
                    }
                });
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (icon, label) = if self.attach {
                    (Icon::Link2, "Aguardar")
                } else {
                    (Icon::BugPlay, "Depurar")
                };
                let accept = ui
                    .add_enabled_ui(self.state == State::Ready, |ui| {
                        action(ui, icon, label, Kind::Primary)
                    })
                    .inner
                    .clicked();
                if action(ui, Icon::X, "Voltar", Kind::Plain).clicked() {
                    ui.close();
                }
                accept
            })
            .inner
        });
        if response.inner {
            self.start();
        } else if response.should_close() {
            self.confirm = false;
        }
    }
}

fn input(
    ui: &mut Ui,
    engine: Engine,
    param: &Parameter,
    arg: &mut Argument,
) -> Option<egui::Response> {
    use ArgumentMode::*;
    let oracle = engine == Engine::Oracle;
    if oracle {
        let label = |mode| match mode {
            Literal => "Literal",
            Expression => "Expressão",
            Null => "NULL",
            Default => "Padrão",
        };
        egui::ComboBox::from_id_salt("modo")
            .selected_text(label(arg.mode))
            .width(100.)
            .show_ui(ui, |ui| {
                for mode in [Literal, Expression, Null, Default] {
                    if mode != Default || param.defaulted {
                        ui.selectable_value(&mut arg.mode, mode, label(mode));
                    }
                }
            });
        if arg.mode == Default {
            ui.weak("Definido pela rotina");
            return None;
        }
        if arg.mode == Null {
            return None;
        }
    }
    let hint = match (arg.mode, param.data_type.as_str()) {
        (Null, _) => "NULL",
        (Expression, _) => "Expressão SQL ou PL/SQL",
        (_, "DATE") if oracle => "AAAA-MM-DD ou AAAA-MM-DD HH:MM:SS",
        (_, ty) if oracle && ty.starts_with("TIMESTAMP") => "AAAA-MM-DD HH:MM:SS[.fração]",
        (_, "BOOLEAN" | "PL/SQL BOOLEAN") if oracle => "TRUE ou FALSE",
        _ => "Valor sem aspas SQL",
    };
    let width = ui.available_width() - if oracle { 0. } else { 64. };
    let field = ui.add_enabled(
        arg.mode != Null,
        TextEdit::singleline(&mut arg.value)
            .font(theme::script_text_font(ui))
            .hint_text(hint)
            .margin(Margin::symmetric(8, 5))
            .desired_width((width - 16.).clamp(24., 560.)),
    );
    if !oracle {
        let mut null = arg.mode == Null;
        if ui.checkbox(&mut null, "NULL").changed() {
            arg.mode = if null { Null } else { Literal };
        }
    }
    Some(field)
}

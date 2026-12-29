use super::super::{Argument, ArgumentMode};
use super::*;
use database::debug::Parameter;
use egui::TextEdit;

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
        let returns_values = self.routine_returns_values(routine);
        ScrollArea::vertical()
            .id_salt("debug-arguments")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                Frame::NONE.inner_margin(9).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if routine.can_attach {
                            ui.add_enabled_ui(ready && routine.invocation.is_some(), |ui| {
                                ui.radio_value(&mut self.attach, false, "Executar aqui");
                            });
                            ui.add_enabled_ui(ready, |ui| {
                                ui.radio_value(&mut self.attach, true, "Aguardar chamada externa");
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
                        ui.add_enabled(
                            ready,
                            TextEdit::singleline(&mut *self.session_id)
                                .id_salt("debug-session-id")
                                .password(true)
                                .char_limit(256)
                                .desired_width(360.),
                        );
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
                            RichText::new(Self::impact(self.attach, self.rollback, self.engine))
                                .color(color),
                        );
                    }
                    if self.attach || routine.invocation.is_none() {
                        return;
                    }
                    ui.add_space(3.);
                    if routine.invocation.as_ref().is_some_and(|s| !s.is_empty()) {
                        ui.label("Bloco PL/SQL para chamar a rotina, sem a barra final (/)");
                        ui.add_enabled(
                            ready,
                            TextEdit::multiline(&mut self.invocation)
                                .id_salt("debug-invocation")
                                .code_editor()
                                .font(theme::script_font())
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        );
                    } else if routine.parameters.is_empty() {
                        ui.colored_label(p.muted, "Esta rotina não recebe parâmetros.");
                    } else {
                        let mut inputs = self.arguments.iter_mut();
                        for (i, param) in routine.parameters.iter().enumerate() {
                            let name = if param.name.is_empty() {
                                format!("Parâmetro {}", i + 1)
                            } else {
                                param.name.clone()
                            };
                            let label = format!("{name}  ·  {} {}", param.mode, param.data_type);
                            let width = ui.available_width();
                            let narrow = width < 510.;
                            if narrow {
                                ui.label(&label);
                            }
                            ui.horizontal(|ui| {
                                if !narrow {
                                    ui.add_sized(
                                        [(width * 0.37).min(345.), 26.],
                                        egui::Label::new(&label).truncate().halign(Align::Min),
                                    )
                                    .on_hover_text(&label);
                                }
                                if param.input
                                    && let Some(arg) = inputs.next()
                                {
                                    ui.push_id(("debug-arg", self.target.oid, i), |ui| {
                                        ui.add_enabled_ui(ready, |ui| {
                                            input(ui, self.engine, param, arg);
                                        });
                                    });
                                } else {
                                    ui.colored_label(p.muted, "Saída");
                                }
                            });
                        }
                    }
                    if returns_values && let Some(test) = &mut self.test {
                        ui.separator();
                        ui.add_enabled_ui(ready, |ui| {
                            ui.checkbox(
                                &mut test.check_result,
                                "Conferir a primeira célula do resultado",
                            );
                            if test.check_result {
                                ui.checkbox(&mut test.expected_null, "Esperar NULL");
                                if !test.expected_null {
                                    ui.label("Valor esperado (comparação de texto)");
                                    ui.add(
                                        TextEdit::multiline(&mut *test.expected)
                                            .id_salt("debug-test-expected")
                                            .font(theme::script_font())
                                            .desired_rows(1)
                                            .desired_width(420.),
                                    );
                                }
                            }
                        });
                    }
                });
            });
    }

    pub(super) fn confirm_launch(&mut self, ui: &Ui) {
        let title = match (self.attach, self.production) {
            (true, true) => "Aguardar chamada em produção?",
            (true, false) => "Aguardar chamada externa?",
            (false, true) => "Depurar em produção?",
            (false, false) if self.test.is_some() => "Executar teste?",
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
                                RichText::new(&self.invocation).font(theme::script_font()),
                            )
                            .wrap(),
                        );
                    }
                });
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (icon, label) = if self.attach {
                    (Icon::Link2, "Aguardar")
                } else if self.test.is_some() {
                    (Icon::BugPlay, "Testar")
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

fn input(ui: &mut Ui, engine: Engine, param: &Parameter, arg: &mut Argument) {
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
            return;
        }
        if arg.mode == Null {
            return;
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
    let width = ui.available_width() - if oracle { 0. } else { 88. };
    ui.add_enabled(
        arg.mode != Null,
        TextEdit::singleline(&mut arg.value)
            .font(theme::script_font())
            .hint_text(hint)
            .desired_width(width.clamp(64., 590.)),
    );
    if !oracle {
        let mut null = arg.mode == Null;
        if ui.checkbox(&mut null, "NULL").changed() {
            arg.mode = if null { Null } else { Literal };
        }
    }
}

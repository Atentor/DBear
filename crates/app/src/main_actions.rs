use super::short;
use crate::model::{App, ChooseAction, Tab, Transaction, TxRequest};
use egui::{Popup, RichText, Role, ScrollArea, Ui, WidgetInfo, vec2};
use shortcuts::{Action, bindings};
use theme::Icon;
use ui::{Kind, action, bar, palette, spacer};

impl App {
    pub(super) fn main_actions(&mut self, ui: &mut Ui, height: f32) {
        let colors = palette(ui);
        let keys = bindings(ui.ctx());
        bar(ui, height, 4., colors.subtle, |ui| {
            let text_growth = (height - super::WORKSPACE_BAR_HEIGHT).max(0.);
            let wide = ui.available_width() >= 700. + text_growth * 20.;
            ui.spacing_mut().interact_size.y = ui::ACTION_HEIGHT + text_growth;
            ui.spacing_mut().item_spacing = vec2(1., 0.);

            let hint = if self.sidebar {
                "Ocultar Explorador"
            } else {
                "Mostrar Explorador"
            };
            if button(
                ui,
                Icon::PanelLeft,
                None,
                &keys.tooltip(Action::ToggleExplorer, hint),
                true,
                Kind::Plain,
            ) {
                self.sidebar = !self.sidebar;
            }
            spacer(ui);

            let tab = self.tab();
            let can_cancel = tab.is_some_and(|tab| tab.running() || tab.debug_active());
            let can_run = !can_cancel && tab.is_some_and(|tab| tab.sql_tab() && !tab.grid.dirty());
            let inline_script = tab.is_some_and(Tab::object_script_page);
            let object_editor = tab.is_some_and(|tab| {
                tab.oracle_editor.is_some() && (tab.object.is_none() || inline_script)
            });
            let can_compile = object_editor && self.can_recompile_oracle_object();
            let can_apply = inline_script && self.can_apply_object_script();
            let (icon, label, hint, kind) = if object_editor {
                (
                    Icon::Play,
                    "Recompilar",
                    "Recompilar a definição inteira no Oracle",
                    if can_compile {
                        Kind::Primary
                    } else {
                        Kind::Plain
                    },
                )
            } else if can_cancel {
                (
                    Icon::Square,
                    "Cancelar",
                    "Cancelar operação",
                    Kind::DangerFilled,
                )
            } else if inline_script {
                (
                    Icon::Play,
                    "Aplicar",
                    "Aplicar a definição do objeto",
                    if can_apply {
                        Kind::Primary
                    } else {
                        Kind::Plain
                    },
                )
            } else {
                (
                    Icon::Play,
                    "Executar",
                    "Executar comando ou seleção",
                    if can_run { Kind::Primary } else { Kind::Plain },
                )
            };
            if button(
                ui,
                icon,
                (wide || object_editor).then_some(label),
                &keys.tooltip(
                    if can_cancel {
                        Action::Cancel
                    } else {
                        Action::Execute
                    },
                    hint,
                ),
                can_run || can_cancel || can_compile || can_apply,
                kind,
            ) {
                if can_cancel {
                    self.cancel();
                } else {
                    self.execute(false);
                }
            }
            if !object_editor
                && !inline_script
                && button(
                    ui,
                    Icon::ListVideo,
                    None,
                    &keys.tooltip(Action::ExecuteScript, "Executar script completo"),
                    can_run,
                    Kind::Plain,
                )
            {
                self.execute(true);
            }
            if button(
                ui,
                Icon::Search,
                None,
                &keys.tooltip(Action::Find, "Localizar e substituir no SQL"),
                self.tab().is_some_and(Tab::script_editor),
                Kind::Plain,
            ) && let Some(tab) = self.tab_mut()
            {
                tab.editor.open_search();
            }
            if let Some(tab) = self.tab_mut().filter(|tab| tab.script_editor()) {
                let too_large = tab.editor.indent_too_large();
                let pending = tab.editor.indent_pending();
                let hint = if pending {
                    "Indentando script… Pressione Esc para cancelar"
                } else if too_large {
                    "Selecione até 4 MiB de SQL para indentar"
                } else {
                    "Indentar seleção ou script inteiro"
                };
                if button(
                    ui,
                    if pending { Icon::Clock } else { Icon::Wand },
                    None,
                    &keys.tooltip(Action::FormatSql, hint),
                    !pending && !too_large && !tab.running() && !tab.editor.text.is_empty(),
                    Kind::Plain,
                ) {
                    tab.editor.request_indent();
                }
            }
            self.sql_history(ui);
            if !object_editor || inline_script {
                self.transaction_actions(ui);
            }
            if self.tab().is_some_and(Tab::sql_tab) {
                self.sql_buttons(ui);
            }
            spacer(ui);

            if button(
                ui,
                Icon::RefreshCw,
                None,
                &self.refresh_tooltip("Atualizar seção ou catálogo"),
                true,
                Kind::Plain,
            ) {
                self.refresh_current_view();
            }
            if button(
                ui,
                Icon::Activity,
                None,
                &keys.tooltip(Action::Sessions, "Gerenciador de sessões"),
                true,
                Kind::Plain,
            ) {
                self.show_sessions();
            }
            let target = self
                .selected
                .or_else(|| self.tab().and_then(|tab| tab.connection));
            if let Some(conn) = self.connection(target)
                && conn.profile.engine == database::Engine::Oracle
                && button(
                    ui,
                    Icon::FileWarning,
                    None,
                    "Objetos inválidos do Oracle",
                    true,
                    Kind::Plain,
                )
            {
                self.open_invalid_objects(conn.id);
            }
            if button(
                ui,
                Icon::CopyX,
                None,
                &keys.tooltip(Action::CloseAll, "Fechar todas as abas"),
                self.tabs.iter().any(|tab| !tab.pinned),
                Kind::Plain,
            ) {
                self.close_all_tabs(false);
            }
        });
    }

    fn sql_buttons(&mut self, ui: &mut Ui) {
        let keys = bindings(ui.ctx());
        let step = ui::ACTION_HEIGHT + ui.spacing().item_spacing.x;
        let divider = 9. + ui.spacing().item_spacing.x;
        // Keep room for refresh, sessions, Oracle diagnostics and close-all.
        let tail = 4. * step + divider;
        if ui.available_width() < tail + divider + step {
            return;
        }
        spacer(ui);
        if ui.available_width() >= tail + 5. * step + divider {
            let ready = !self.script_pending();
            if button(
                ui,
                Icon::FolderOpen,
                None,
                &keys.tooltip(Action::OpenFile, "Abrir arquivo SQL"),
                ready,
                Kind::Plain,
            ) {
                self.open_file();
            }
            let save = if self.tab().is_some_and(|tab| tab.grid.dirty()) {
                "Salvar script SQL em arquivo".to_owned()
            } else {
                keys.tooltip(Action::Save, "Salvar script SQL em arquivo")
            };
            if button(ui, Icon::Save, None, &save, ready, Kind::Plain) {
                self.save_file(false);
            }
            spacer(ui);
        }
        let Some(tab) = self.tab_mut() else { return };
        let groups: &[&[(Icon, Action)]] = &[
            &[
                (Icon::Replace, Action::Replace),
                (Icon::TextSelect, Action::SelectStatement),
            ],
            &[
                (Icon::MessageSquareCode, Action::LineComment),
                (Icon::CopyPlus, Action::Duplicate),
            ],
            &[
                (Icon::IndentDecrease, Action::Outdent),
                (Icon::IndentIncrease, Action::Indent),
            ],
            &[
                (Icon::CaseUpper, Action::Uppercase),
                (Icon::CaseLower, Action::Lowercase),
            ],
            &[(Icon::Bookmark, Action::ToggleBookmark)],
        ];
        for (index, group) in groups.iter().enumerate() {
            let gap = if index == 0 { 0. } else { divider };
            if ui.available_width() < tail + gap + step * (group.len() + 1) as f32 {
                break;
            }
            if index > 0 {
                spacer(ui);
            }
            for &(icon, cmd) in *group {
                if button(
                    ui,
                    icon,
                    None,
                    &keys.tooltip(cmd, cmd.label()),
                    true,
                    Kind::Plain,
                ) {
                    tab.editor.request_tool(cmd);
                }
            }
        }
        let label = "Mais ferramentas do editor SQL";
        let response = action(ui, Icon::Ellipsis, "", Kind::Plain).on_hover_text(label);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        Popup::menu(&response).show(|ui| {
            tab.editor.tools_menu(ui);
        });
    }

    fn sql_history(&mut self, ui: &mut Ui) {
        let Some(tab) = self.tab().filter(|tab| tab.sql_tab()) else {
            return;
        };
        let conn = tab.connection;
        let muted = palette(ui).muted;
        let mut reopen = None;
        let mut history_tools = false;
        let label = "Histórico desta conexão";
        let response = action(ui, Icon::History, "", Kind::Plain)
            .on_hover_text(bindings(ui.ctx()).tooltip(Action::History, label));
        response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
        Popup::menu(&response)
            .id(super::key_dispatch::history_id(tab))
            .show(|ui| {
                ui.set_width(350.);
                ui.spacing_mut().item_spacing.y = 4.;
                ui.label(RichText::new(label).strong());
                if ui.button("Pesquisar, favoritos e retenção…").clicked() {
                    history_tools = true;
                    ui.close();
                }
                let mut entries = self
                    .history
                    .iter()
                    .filter(|item| item.connection == conn)
                    .peekable();
                if entries.peek().is_none() {
                    ui.colored_label(
                        muted,
                        "Nenhuma consulta executada nesta sessão do aplicativo.",
                    );
                }
                ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                    for entry in entries {
                        let sql = &entry.sql;
                        ui.label(RichText::new(entry.caption()).color(muted).size(11.));
                        let line = short(
                            &sql.split_whitespace()
                                .take(49)
                                .map(|word| short(word, 49))
                                .collect::<Vec<_>>()
                                .join(" "),
                            48,
                        );
                        if ui
                            .button(line)
                            .on_hover_ui(|ui| {
                                ui.label(short(sql, 480));
                            })
                            .clicked()
                        {
                            reopen = Some(sql.clone());
                            ui.close();
                        }
                    }
                });
            });
        if history_tools {
            self.open_history_tools();
        } else if let Some(sql) = reopen {
            self.new_tab(None, sql, conn);
        }
    }

    pub(super) fn explorer_connection_actions(&mut self, ui: &mut Ui) {
        let profile = self.connection(self.selected);
        let live = profile.and_then(|conn| conn.live.as_ref());
        let connecting = profile.is_some_and(|conn| conn.connecting.is_some());
        let (icon, hint) = if live.is_some() {
            (Icon::Unplug, "Desconectar perfil selecionado")
        } else if connecting {
            (Icon::Plug, "Conectando ao perfil selecionado…")
        } else {
            (Icon::Plug, "Conectar ao banco")
        };
        if button(ui, icon, None, hint, !connecting, Kind::Plain) {
            match profile.map(|conn| conn.id) {
                Some(id) if live.is_some() => self.request_disconnect(id),
                Some(id) => self.use_profile(id, ChooseAction::Connect),
                None => self.choose(ChooseAction::Connect),
            }
        }
        if button(
            ui,
            Icon::DatabasePlus,
            None,
            &bindings(ui.ctx()).tooltip(Action::NewConnection, "Nova conexão"),
            true,
            Kind::Plain,
        ) {
            self.login(None);
        }
    }

    fn transaction_actions(&mut self, ui: &mut Ui) {
        if self.tab().is_some_and(|tab| tab.debugger.is_some()) {
            return;
        }
        let Some(conn) = self.connection(self.tab().map_or(self.selected, |tab| tab.connection))
        else {
            return;
        };
        let Some(live) = &conn.live else { return };
        let state = live.activity.transaction;
        let show_review = self.tab().is_some_and(Tab::sql_tab)
            && state != Transaction::Idle
            && ui.available_width() >= 610.;
        if show_review
            && ui
                .button("Savepoints")
                .on_hover_text("Transação, sessões e pontos de salvamento")
                .clicked()
        {
            self.open_transaction_review();
            return;
        }
        if conn.profile.autocommit && state == Transaction::Idle {
            return;
        }
        let id = conn.id;
        let ready = self.transaction_ready(conn);
        spacer(ui);
        if state == Transaction::Unknown {
            if button(
                ui,
                Icon::CircleHelp,
                None,
                "Verificar estado da transação",
                ready,
                Kind::Plain,
            ) {
                self.request_transaction(id, TxRequest::Inspect);
            }
        } else {
            let can_commit = state.allows(TxRequest::Commit);
            let can_rollback = state.allows(TxRequest::Rollback);
            if button(
                ui,
                Icon::Check,
                None,
                &bindings(ui.ctx())
                    .tooltip(Action::Commit, "Commit · Confirmar a transação da conexão"),
                ready && can_commit,
                if can_commit {
                    Kind::Primary
                } else {
                    Kind::Plain
                },
            ) {
                self.request_transaction(id, TxRequest::Commit);
            }
            if button(
                ui,
                Icon::Undo2,
                None,
                &bindings(ui.ctx()).tooltip(
                    Action::Rollback,
                    "Rollback · Reverter a transação da conexão",
                ),
                ready && can_rollback,
                if can_rollback {
                    Kind::DangerFilled
                } else {
                    Kind::Plain
                },
            ) {
                self.request_transaction(id, TxRequest::Rollback);
            }
        }
    }
}

fn button(
    ui: &mut Ui,
    icon: Icon,
    label: Option<&str>,
    hint: &str,
    enabled: bool,
    kind: Kind,
) -> bool {
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            action(ui, icon, label.unwrap_or_default(), kind)
        })
        .inner;
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, hint));
    response
        .on_hover_text(hint)
        .on_disabled_hover_text(hint)
        .clicked()
}

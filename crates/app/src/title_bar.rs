use crate::model::{App, Dialog, Tab};
use egui::menu::{MenuBar, MenuButton};
use egui::{Button, Frame, Panel, RichText, Ui, ViewportCommand, vec2};
use ui::palette;

const HEIGHT: f32 = 32.;

impl App {
    pub(super) fn window_ui(&mut self, ui: &mut Ui) {
        Panel::top("title-bar")
            .exact_size(HEIGHT)
            .frame(Frame::NONE.fill(palette(ui).bg))
            .show_separator_line(true)
            .show(ui, |ui| self.title_menus(ui));
        self.workspace_ui(ui);
    }

    fn title_menus(&mut self, ui: &mut Ui) {
        ui.spacing_mut().interact_size.y = HEIGHT;
        MenuBar::new()
            .style(|style: &mut egui::Style| {
                egui::menu::menu_style(style);
                style.spacing.button_padding.x = 8.;
                style.spacing.item_spacing.x = 0.;
            })
            .config(
                egui::menu::MenuConfig::new().style(|style: &mut egui::Style| {
                    egui::menu::menu_style(style);
                    style.spacing.interact_size.y = 26.;
                    style.spacing.button_padding = vec2(8., 4.);
                }),
            )
            .ui(ui, |ui| {
                MenuButton::new("Arquivo").ui(ui, |ui| self.file_menu(ui));
                MenuButton::new("Exibir").ui(ui, |ui| self.view_menu(ui));
                MenuButton::new("Consulta").ui(ui, |ui| self.query_menu(ui));
                MenuButton::new("Ajuda").ui(ui, |ui| {
                    if item(ui, "Atalhos de teclado", "", true) {
                        self.dialog = Some(Dialog::Shortcuts);
                    }
                    if let Some(info) = &self.renderer_info {
                        ui.separator();
                        ui.label(RichText::new("Renderização").strong());
                        ui.label(info.as_str());
                    }
                });
            });
    }

    fn file_menu(&mut self, ui: &mut Ui) {
        if item(ui, "Nova conexão", "Ctrl+Shift+N", true) {
            self.login(None);
        }
        if item(ui, "Nova consulta", "Ctrl+N", true) {
            self.new_tab(None, String::new(), self.selected);
        }
        if item(ui, "Abrir arquivo SQL…", "Ctrl+O", !self.script_pending()) {
            self.open_file();
        }
        ui.separator();
        let tab = self.tab();
        let can_save = tab.is_some_and(Tab::can_save);
        let can_save_as = tab.is_some_and(Tab::script_editor) && !self.script_pending();
        let save_label = if tab.is_some_and(Tab::object_script_page) {
            "Aplicar alterações do objeto"
        } else if tab.is_some_and(|t| t.object.is_none() && t.oracle_editor.is_some()) {
            "Salvar cópia do script…"
        } else {
            "Salvar"
        };
        if item(ui, save_label, "Ctrl+S", can_save) {
            self.save_active();
        }
        if item(ui, "Salvar script como…", "Ctrl+Shift+S", can_save_as) {
            self.save_file(true);
        }
        if item(ui, "Fechar aba", "Ctrl+W", self.active.is_some())
            && let Some(id) = self.active
        {
            self.close_tab(id, false);
        }
        ui.separator();
        if item(ui, "Sair", "Alt+F4", true) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        if item(ui, "Início", "", self.active.is_some()) {
            self.activate(None);
        }
        let explorer = if self.sidebar {
            "Ocultar explorador"
        } else {
            "Mostrar explorador"
        };
        if item(ui, explorer, "Ctrl+B", true) {
            self.sidebar = !self.sidebar;
        }
        if item(ui, "Próxima aba", "Ctrl+Tab", !self.tabs.is_empty()) {
            self.cycle_tabs(false);
        }
        if item(ui, "Atualizar seção ou catálogo", "F5", true) {
            self.refresh_current_view();
        }
        ui.separator();
        if item(
            ui,
            if self.dark {
                "Tema claro"
            } else {
                "Tema escuro"
            },
            "",
            true,
        ) {
            self.toggle_theme(ui.ctx());
        }
    }

    fn query_menu(&mut self, ui: &mut Ui) {
        if self.tab().is_some_and(Tab::object_script_page)
            && !self.tab().is_some_and(|t| t.oracle_editor.is_some())
        {
            if item(
                ui,
                "Aplicar alterações do objeto",
                "Ctrl+Enter",
                self.can_apply_object_script(),
            ) {
                self.apply_object_script(None);
            }
        } else if self.tab().is_some_and(|t| {
            t.oracle_editor.is_some() && (t.object.is_none() || t.object_script_page())
        }) {
            if item(
                ui,
                "Recompilar objeto",
                "Ctrl+Enter",
                self.can_recompile_oracle_object(),
            ) {
                self.recompile_oracle_object();
            }
            return;
        } else {
            let can_run = self.tab().is_some_and(|t| t.sql_tab() && !t.running());
            if item(ui, "Executar comando ou seleção", "Ctrl+Enter", can_run) {
                self.execute(false);
            }
            if item(ui, "Executar script completo", "Ctrl+Shift+Enter", can_run) {
                self.execute(true);
            }
        }
        let can_cancel = self.tab().is_some_and(|t| t.running() || t.debug_active());
        if item(ui, "Cancelar operação", "Ctrl+.", can_cancel) {
            self.cancel();
        }
    }
}

fn item(ui: &mut Ui, label: &str, shortcut: &str, enabled: bool) -> bool {
    let button = Button::new(label).shortcut_text(shortcut);
    if ui.add_enabled(enabled, button).clicked() {
        ui.close();
        true
    } else {
        false
    }
}

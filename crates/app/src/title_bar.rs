use crate::model::{App, Dialog, Tab};
use egui::menu::{MenuBar, MenuButton};
use egui::{
    Align, Button, Color32, CursorIcon, Frame, Layout, Margin, Panel, PointerButton, Rect,
    ResizeDirection, RichText, Role, Sense, Ui, ViewportCommand, WidgetInfo, pos2, vec2,
};
use shortcuts::{Action, bindings};
use theme::{Icon, bold};
use ui::{bar, glyph, palette};

const HEIGHT: f32 = 32.;
const FRAME_INSET: i8 = 4;

impl App {
    pub(super) fn window_ui(&mut self, ui: &mut Ui) {
        let (maximized, fullscreen) = ui.input(|i| {
            (
                i.viewport().maximized == Some(true),
                i.viewport().fullscreen == Some(true),
            )
        });
        // AppKit handles edge resizing for resizable borderless NSWindows.
        // winit's programmatic drag_resize_window is unavailable on macOS.
        let inset = if cfg!(target_os = "macos") || maximized || fullscreen {
            0
        } else {
            FRAME_INSET
        };
        let border = palette(ui).bg;
        if inset > 0 {
            resize_handles(ui, ui.available_rect_before_wrap());
        }
        Frame::new()
            .fill(border)
            .inner_margin(Margin::same(inset))
            .show(ui, |ui| {
                self.title_bar(ui, maximized);
                self.workspace_ui(ui);
            });
    }

    fn title_bar(&mut self, ui: &mut Ui, maximized: bool) {
        let p = palette(ui);
        let text_height = ui
            .text_style_height(&egui::TextStyle::Button)
            .max(ui::text_line_height(ui, bold(13.)));
        let height = HEIGHT.max(text_height + 10.);
        let compact = height > HEIGHT && {
            let menu_font = egui::TextStyle::Button.resolve(ui.style());
            let measure = |label: &str, font| {
                ui.painter()
                    .layout_no_wrap(label.into(), font, p.text)
                    .size()
                    .x
            };
            let menus = ["Arquivo", "Exibir", "Consulta", "Preferências", "Ajuda"]
                .iter()
                .map(|label| measure(label, menu_font.clone()))
                .sum::<f32>();
            let title = measure("DBear", bold(13.));
            menus + title + 5. * 16. + 3. * 44. + 49. > ui.available_width()
        };
        let caption_width = if compact { 36. } else { 44. };
        Panel::top("title-bar")
            .exact_size(height)
            .frame(Frame::NONE.fill(p.bg))
            .show_separator_line(true)
            .show(ui, |ui| {
                bar(ui, height, 0., p.bg, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.;
                    ui.spacing_mut().interact_size.y = height;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        caption_button(
                            ui,
                            caption_width,
                            Icon::X,
                            "Fechar",
                            ViewportCommand::Close,
                        );
                        let (icon, label) = if maximized {
                            (Icon::Copy, "Restaurar")
                        } else {
                            (Icon::Square, "Maximizar")
                        };
                        caption_button(
                            ui,
                            caption_width,
                            icon,
                            label,
                            ViewportCommand::Maximized(!maximized),
                        );
                        caption_button(
                            ui,
                            caption_width,
                            Icon::Minus,
                            "Minimizar",
                            ViewportCommand::Minimized(true),
                        );

                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add_space(8.);
                            let (logo, _) =
                                ui.allocate_exact_size(vec2(20., height), Sense::hover());
                            self.logo.paint(ui, logo.center(), 20.);
                            ui.add_space(6.);
                            ui.label(RichText::new("DBear").font(bold(13.)));
                            ui.add_space(if compact { 8. } else { 15. });
                            self.title_menus(ui, maximized, compact);
                        });
                    });
                });
            });
    }

    fn title_menus(&mut self, ui: &mut Ui, maximized: bool, compact: bool) {
        MenuBar::new()
            .style(move |style: &mut egui::Style| {
                egui::menu::menu_style(style);
                let widgets = &mut style.visuals.widgets;
                for state in [&mut widgets.hovered, &mut widgets.active, &mut widgets.open] {
                    state.corner_radius = egui::CornerRadius::ZERO;
                }
                style.spacing.button_padding.x = if compact { 2. } else { 8. };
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
                MenuButton::new("Preferências").ui(ui, |ui| {
                    if item(ui, "Configurações", "", true) {
                        self.dialog = Some(Dialog::Settings {
                            auto_indent: self.auto_indent,
                            auto_pairs: self.auto_pairs,
                        });
                    }
                    if item(ui, "Fontes", "", true) {
                        self.dialog = Some(Dialog::Fonts(self.fonts, theme::FontArea::General));
                    }
                    if item(
                        ui,
                        "Atalhos",
                        bindings(ui.ctx()).hint(Action::Preferences),
                        true,
                    ) {
                        self.open_shortcuts();
                    }
                });
                MenuButton::new("Ajuda").ui(ui, |ui| {
                    if item(ui, "Assistente de configuração", "", true) {
                        self.open_setup();
                    }
                    if item(ui, "Primeiros passos", "", true) {
                        self.dialog = Some(Dialog::GettingStarted);
                    }
                    if item(ui, "Relatar bug ou enviar sugestão", "", true) {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(
                            "https://github.com/Atentor/DBear/issues",
                        ));
                    }
                    ui.separator();
                    if item(ui, "Sobre o DBear", "", true) {
                        self.dialog = Some(Dialog::About);
                    }
                    if item(ui, "Créditos", "", true) {
                        self.dialog = Some(Dialog::Credits);
                    }
                });
                let drag = ui.interact(
                    ui.available_rect_before_wrap(),
                    ui.scope_id().with("drag-window"),
                    Sense::click_and_drag() - Sense::FOCUSABLE,
                );
                if drag.double_clicked() {
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                } else if drag.drag_started_by(PointerButton::Primary) {
                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                }
            });
    }

    fn file_menu(&mut self, ui: &mut Ui) {
        let keys = bindings(ui.ctx());
        if item(ui, "Nova conexão", keys.hint(Action::NewConnection), true) {
            self.login(None);
        }
        if item(ui, "Nova consulta", keys.hint(Action::NewQuery), true) {
            self.new_tab(None, String::new(), self.selected);
        }
        if item(
            ui,
            "Abrir arquivo SQL…",
            keys.hint(Action::OpenFile),
            !self.script_pending(),
        ) {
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
        if item(ui, save_label, keys.hint(Action::Save), can_save) {
            self.save_active();
        }
        if item(
            ui,
            "Salvar script como…",
            keys.hint(Action::SaveAs),
            can_save_as,
        ) {
            self.save_file(true);
        }
        if item(
            ui,
            "Fechar aba",
            keys.hint(Action::CloseTab),
            self.active.is_some(),
        ) && let Some(id) = self.active
        {
            self.close_tab(id, false);
        }
        ui.separator();
        let quit_key = if cfg!(target_os = "macos") {
            "Cmd+Q"
        } else {
            "Alt+F4"
        };
        if item(ui, "Sair", quit_key, true) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn view_menu(&mut self, ui: &mut Ui) {
        let keys = bindings(ui.ctx());
        if item(ui, "Início", keys.hint(Action::Home), self.active.is_some()) {
            self.activate(None);
        }
        let explorer = if self.sidebar {
            "Ocultar explorador"
        } else {
            "Mostrar explorador"
        };
        if item(ui, explorer, keys.hint(Action::ToggleExplorer), true) {
            self.sidebar = !self.sidebar;
        }
        if item(
            ui,
            "Próxima aba",
            keys.hint(Action::NextTab),
            !self.tabs.is_empty(),
        ) {
            self.cycle_tabs(false);
        }
        if item(
            ui,
            "Aba anterior",
            keys.hint(Action::PreviousTab),
            !self.tabs.is_empty(),
        ) {
            self.cycle_tabs(true);
        }
        if item(ui, "Tela cheia", keys.hint(Action::Fullscreen), true) {
            super::key_dispatch::toggle_fullscreen(ui.ctx());
        }
        if item(
            ui,
            "Atualizar seção ou catálogo",
            self.refresh_hint(&keys),
            true,
        ) {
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
            keys.hint(Action::ToggleTheme),
            true,
        ) {
            self.toggle_theme(ui.ctx());
        }
    }

    fn query_menu(&mut self, ui: &mut Ui) {
        let keys = bindings(ui.ctx());
        if item(
            ui,
            "Importar ou transferir para a grade…",
            "",
            self.can_transfer(),
        ) {
            self.begin_transfer();
        }
        let profile = self.tab().and_then(|t| t.connection).or(self.selected);
        let connected = self.connection(profile).is_some_and(|c| c.live.is_some());
        let pending = self.ledger.pending();
        let inventory = if pending == 0 {
            "Inventário de conexões…".to_owned()
        } else {
            format!("Inventário de conexões · {pending} pendências…")
        };
        if item(ui, &inventory, "", true) {
            self.dialog = Some(Dialog::Fleet);
        }
        if item(ui, "Comparar resultados e ambientes…", "", true) {
            self.start_comparison();
        }
        if item(ui, "Central DBA…", "", profile.is_some())
            && let Some(id) = profile
        {
            self.open_admin(id);
        }
        if item(ui, "Nova aba em sessão própria", "", connected)
            && let Some(id) = profile
        {
            self.independent_query(id);
        }
        if item(
            ui,
            "Plano da seleção…",
            "",
            self.tab().is_some_and(|t| {
                t.sql_tab() && t.connection.is_some() && connected && !t.running()
            }),
        ) {
            self.explain_selection();
        }
        ui.separator();
        self.sql_workbench_menu(ui);
        if let Some(tab) = self.tab_mut().filter(|tab| tab.script_editor()) {
            ui.menu_button("Ferramentas do editor", |ui| tab.editor.tools_menu(ui));
            ui.separator();
        }
        if self.tab().is_some_and(Tab::object_script_page)
            && !self.tab().is_some_and(|t| t.oracle_editor.is_some())
        {
            if item(
                ui,
                "Aplicar alterações do objeto",
                keys.hint(Action::Execute),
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
                keys.hint(Action::Execute),
                self.can_recompile_oracle_object(),
            ) {
                self.recompile_oracle_object();
            }
            return;
        } else {
            let can_run = self.tab().is_some_and(|t| t.sql_tab() && !t.running());
            if item(
                ui,
                "Executar comando ou seleção",
                keys.hint(Action::Execute),
                can_run,
            ) {
                self.execute(false);
            }
            if item(
                ui,
                "Executar script completo",
                keys.hint(Action::ExecuteScript),
                can_run,
            ) {
                self.execute(true);
            }
            if item(
                ui,
                Action::ExecuteSelectionOrScript.label(),
                keys.hint(Action::ExecuteSelectionOrScript),
                can_run,
            ) {
                self.execute_selection_or_script();
            }
        }
        let can_cancel = self.tab().is_some_and(|t| t.running() || t.debug_active());
        if item(
            ui,
            "Cancelar operação",
            keys.hint(Action::Cancel),
            can_cancel,
        ) {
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

fn caption_button(ui: &mut Ui, width: f32, icon: Icon, label: &str, command: ViewportCommand) {
    let p = palette(ui);
    let height = ui.spacing().interact_size.y;
    let response = ui.add(Button::new("").frame(false).min_size(vec2(width, height)));
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let hovered = response.hovered() || response.has_focus();
    let close = matches!(command, ViewportCommand::Close);
    let fill = if close {
        Color32::from_rgb(191, 43, 45)
    } else {
        p.hover
    };
    if hovered {
        ui.painter().rect_filled(response.rect, 0., fill);
    }
    let ink = if close && hovered {
        Color32::WHITE
    } else {
        p.text
    };
    glyph(ui, response.rect.center(), icon, 14., ink);
    if response.on_hover_text(label).clicked() {
        ui.ctx().send_viewport_cmd(command);
    }
}

fn resize_handles(ui: &Ui, rect: Rect) {
    use CursorIcon::{ResizeHorizontal, ResizeNeSw, ResizeNwSe, ResizeVertical};
    use ResizeDirection::{East, North, NorthEast, NorthWest, South, SouthEast, SouthWest, West};

    let inner = rect.shrink(f32::from(FRAME_INSET));
    let x = [rect.left(), inner.left(), inner.right(), rect.right()];
    let y = [rect.top(), inner.top(), inner.bottom(), rect.bottom()];
    for (col, row, direction, cursor) in [
        (0, 0, NorthWest, ResizeNwSe),
        (1, 0, North, ResizeVertical),
        (2, 0, NorthEast, ResizeNeSw),
        (0, 1, West, ResizeHorizontal),
        (2, 1, East, ResizeHorizontal),
        (0, 2, SouthWest, ResizeNeSw),
        (1, 2, South, ResizeVertical),
        (2, 2, SouthEast, ResizeNwSe),
    ] {
        let handle = Rect::from_min_max(pos2(x[col], y[row]), pos2(x[col + 1], y[row + 1]));
        let response = ui.interact(
            handle,
            ui.scope_id().with(("resize-window", col, row)),
            Sense::drag() - Sense::FOCUSABLE,
        );
        if response
            .on_hover_and_drag_cursor(cursor)
            .drag_started_by(PointerButton::Primary)
        {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::BeginResize(direction));
        }
    }
}

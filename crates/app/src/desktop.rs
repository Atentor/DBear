use crate::{home::SHORTCUTS, model::*};
use database::TlsMode;
use egui::{
    Align, CentralPanel, Frame, Key, Layout, Margin, Modifiers, Panel, RichText, ScrollArea, Sense,
    Ui, ViewportCommand, vec2,
};
use theme::{Icon, bold};
use ui::{Kind, action, bar, glyph, palette, text, tool};

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll();
        if !self.exit
            && ctx.input(|i| i.viewport().close_requested())
            && self.tabs.iter().any(|t| t.dirty() || t.running())
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Exit);
        }
        if self.dialog.is_some() || ctx.memory(|m| m.top_modal_layer().is_some()) {
            return;
        }
        let pressed = |modifiers, key| ctx.input_mut(|i| i.consume_key(modifiers, key));
        let ctrl = Modifiers::COMMAND;
        let shift = ctrl | Modifiers::SHIFT;
        if pressed(shift, Key::N) {
            self.login(None);
        } else if pressed(ctrl, Key::N) {
            self.new_tab(None, String::new(), self.selected);
        } else if pressed(shift, Key::Tab) {
            self.cycle_tabs(true);
        } else if pressed(ctrl, Key::Tab) {
            self.cycle_tabs(false);
        } else if pressed(ctrl, Key::O) {
            self.open_file();
        } else if pressed(shift, Key::S) {
            self.save_file(true);
        } else if pressed(ctrl, Key::S) {
            self.save_file(false);
        } else if pressed(ctrl, Key::W) {
            if let Some(id) = self.active {
                self.close_tab(id, false);
            }
        } else if pressed(shift, Key::Enter) {
            self.execute(true);
        } else if pressed(ctrl, Key::Enter) {
            self.execute(false);
        } else if pressed(ctrl, Key::Period) {
            self.cancel();
        } else if pressed(ctrl, Key::B) {
            self.sidebar = !self.sidebar;
        } else if pressed(Modifiers::NONE, Key::F5)
            && let Some(id) = self.selected
        {
            self.refresh(id);
        }
    }
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.shell(ui);
    }
}

enum Nav {
    Login(Id),
    New(Id),
    Disconnect(Id),
    Forget(Id),
    Refresh(Id),
    Preview(Id, explorer::Preview),
}

impl App {
    pub fn shell(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        ui.spacing_mut().item_spacing = vec2(0., 0.);
        Panel::top("header")
            .frame(Frame::NONE.fill(p.surface))
            .exact_size(56.)
            .show_separator_line(true)
            .show(ui, |ui| {
                bar(ui, 56., 16., p.surface, |ui| {
                    let compact = ui.available_width() < 850.;
                    let (r, _) = ui.allocate_exact_size(vec2(195., 38.), Sense::hover());
                    ui::logo(ui, r.left_center() + vec2(16., 0.), 32.);
                    let brand = text(
                        ui,
                        r.left_center() + vec2(42., -1.),
                        "RestGO",
                        bold(18.),
                        p.text,
                    );
                    text(
                        ui,
                        brand.right_center() + vec2(4., 0.),
                        "DBAdmin",
                        bold(18.),
                        p.accent,
                    );
                    ui::spacer(ui);
                    if tool(ui, Icon::PanelLeft, "Alternar explorador  ·  Ctrl+B") {
                        self.sidebar = !self.sidebar;
                    }
                    if action(ui, Icon::SquarePlus, "Nova consulta", Kind::Plain)
                        .on_hover_text("Ctrl+N")
                        .clicked()
                    {
                        self.new_tab(None, String::new(), self.selected);
                    }
                    if action(
                        ui,
                        Icon::FolderOpen,
                        if compact { "" } else { "Abrir" },
                        Kind::Plain,
                    )
                    .on_hover_text("Abrir SQL  ·  Ctrl+O")
                    .clicked()
                    {
                        self.open_file();
                    }
                    if self.active.is_some()
                        && action(
                            ui,
                            Icon::Save,
                            if compact { "" } else { "Salvar" },
                            Kind::Plain,
                        )
                        .on_hover_text("Ctrl+S  ·  Salvar como com Ctrl+Shift+S")
                        .clicked()
                    {
                        self.save_file(false);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if tool(
                            ui,
                            if self.dark { Icon::Sun } else { Icon::Moon },
                            "Alternar tema",
                        ) {
                            self.dark = !self.dark;
                            theme::apply(ui.ctx(), self.dark);
                            self.persist();
                        }
                        if tool(ui, Icon::Keyboard, "Atalhos de teclado") {
                            self.dialog = Some(Dialog::Shortcuts);
                        }
                        ui::spacer(ui);
                        if action(ui, Icon::DatabasePlus, "Nova conexão", Kind::Outline)
                            .on_hover_text("Ctrl+Shift+N")
                            .clicked()
                        {
                            self.login(None);
                        }
                    });
                });
            });
        Panel::bottom("status")
            .exact_size(29.)
            .frame(Frame::NONE.fill(p.subtle))
            .show_separator_line(true)
            .show(ui, |ui| self.status(ui));
        if let Some(msg) = self.notice.clone() {
            Panel::top("notice")
                .frame(
                    Frame::NONE
                        .fill(p.bg)
                        .inner_margin(Margin::symmetric(12, 4)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        if tool(ui, Icon::X, "Fechar aviso") {
                            self.notice = None;
                        }
                        ui.add(egui::Label::new(RichText::new(&msg).color(p.danger)).truncate())
                            .on_hover_text(&msg);
                    });
                });
        }
        if self.sidebar {
            Panel::left("explorer")
                .default_size(272.)
                .resizable(true)
                .size_range(210.0..=(ui.available_width() * 0.42).max(210.))
                .frame(Frame::NONE.fill(p.subtle))
                .show_separator_line(true)
                .show(ui, |ui| self.navigator(ui));
        }
        CentralPanel::default()
            .frame(Frame::NONE.fill(p.surface))
            .show(ui, |ui| {
                self.tabstrip(ui);
                if self.active.is_some() {
                    self.workspace(ui);
                } else {
                    self.home(ui);
                }
            });
        self.dialogs(ui.ctx());
    }

    fn status(&self, ui: &mut Ui) {
        let p = palette(ui);
        bar(ui, 29., 14., p.subtle, |ui| {
            let label = |ui: &mut Ui, s: &str| ui.label(RichText::new(s).color(p.muted).size(12.5));
            let conn = self.connection(self.tab().map_or(self.selected, |t| t.connection));
            let (r, _) = ui.allocate_exact_size(vec2(12., 12.), Sense::hover());
            let live = conn.and_then(|c| c.live.as_ref());
            ui.painter().circle_filled(
                r.center(),
                3.8,
                if live.is_some() { p.accent } else { p.muted },
            );
            if let Some(l) = live {
                label(ui, &format!("PostgreSQL {}", l.info.version));
                ui::spacer(ui);
                let db = format!("{} @ {}", l.info.user, l.info.database);
                label(ui, &short(&db, 34)).on_hover_text(db);
                ui::spacer(ui);
                if conn.unwrap().profile.tls == TlsMode::VerifyFull {
                    ui.label(theme::icon(Icon::Lock, 13., p.accent));
                    label(ui, "TLS");
                } else {
                    ui.label(RichText::new("Sem TLS").color(p.warning).size(12.));
                }
                if ui.available_width() > 420. {
                    ui::spacer(ui);
                    label(ui, "Sessão compartilhada").on_hover_text(
                        "As abas desta conexão compartilham transações, SET e tabelas temporárias.",
                    );
                }
            } else {
                label(ui, "Desconectado");
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(tab) = self.tab() {
                    label(ui, "SQL");
                    ui::spacer(ui);
                    label(ui, "UTF-8");
                    ui::spacer(ui);
                    let (line, col) = tab.editor.cursor();
                    label(ui, &format!("Ln {line}, Col {col}"));
                } else {
                    label(ui, "PostgreSQL");
                    ui.label(theme::icon(Icon::Database, 14., p.muted));
                }
            });
        });
    }

    fn navigator(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let mut nav = None;
        bar(ui, 46., 14., p.subtle, |ui| {
            ui.label(RichText::new("Explorador").font(bold(16.)));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if !self.connections.is_empty() && tool(ui, Icon::Plus, "Nova conexão") {
                    self.login(None);
                }
                if self
                    .connection(self.selected)
                    .is_some_and(|c| c.live.is_some())
                    && tool(ui, Icon::RefreshCw, "Atualizar catálogo  ·  F5")
                {
                    nav = self.selected.map(Nav::Refresh);
                }
            });
        });
        Frame::NONE
            .inner_margin(Margin::symmetric(12, 1))
            .show(ui, |ui| {
                Frame::NONE
                    .inner_margin(Margin::symmetric(8, 4))
                    .fill(p.surface)
                    .corner_radius(6)
                    .stroke((1., p.line))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.;
                            ui.label(theme::icon(Icon::Search, 15., p.muted));
                            ui.add(
                                egui::TextEdit::singleline(&mut self.filter)
                                    .frame(Frame::NONE)
                                    .desired_width((ui.available_width() - 18.).max(40.))
                                    .hint_text("Buscar objetos…"),
                            );
                            if !self.filter.is_empty()
                                && ui
                                    .add(
                                        egui::Button::new(theme::icon(Icon::X, 12., p.muted))
                                            .frame(false)
                                            .min_size(vec2(13., 18.)),
                                    )
                                    .clicked()
                            {
                                self.filter.clear();
                            }
                        });
                    });
            });
        ui.add_space(10.);
        ScrollArea::vertical()
            .id_salt("profiles")
            .auto_shrink([false, false])
            .content_margin(Margin::symmetric(10, 0))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                if self.connections.is_empty() {
                    ui.add_space(18.);
                    ui.vertical_centered(|ui| {
                        ui.label(theme::icon(Icon::Database, 28., p.muted));
                        ui.add_space(9.);
                        ui.label(
                            RichText::new("Nenhuma conexão")
                                .font(bold(14.))
                                .color(p.text),
                        );
                        ui.add_space(4.);
                        ui.label(
                            RichText::new(
                                "Adicione um banco para explorar\nseus schemas e tabelas.",
                            )
                            .size(13.)
                            .color(p.muted),
                        );
                        ui.add_space(12.);
                        if action(ui, Icon::Plus, "Adicionar conexão", Kind::Outline).clicked() {
                            self.login(None);
                        }
                    });
                }
                for conn in &mut self.connections {
                    let id = conn.id;
                    let selected = self.selected == Some(id);
                    let live = conn.live.is_some();
                    let (r, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 36.), Sense::click());
                    if selected || resp.hovered() {
                        ui.painter()
                            .rect_filled(r, 6, if selected { p.tint } else { p.hover });
                    }
                    let pt = r.left_center();
                    glyph(
                        ui,
                        pt + vec2(11., 0.),
                        if conn.open {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        },
                        14.,
                        p.muted,
                    );
                    glyph(
                        ui,
                        pt + vec2(32., 0.),
                        Icon::Database,
                        17.,
                        if live { p.accent } else { p.muted },
                    );
                    let paint = ui.painter_at(r.shrink2(vec2(23., 0.)));
                    paint.text(
                        pt + vec2(48., -1.),
                        egui::Align2::LEFT_CENTER,
                        &conn.profile.name,
                        bold(14.),
                        if selected { p.accent } else { p.text },
                    );
                    ui.painter().circle_filled(
                        r.right_center() - vec2(10., 0.),
                        3.5,
                        if live {
                            p.accent
                        } else {
                            p.muted.gamma_multiply(0.45)
                        },
                    );
                    if resp.clicked() {
                        if live {
                            self.selected = Some(id);
                            conn.open = !conn.open;
                        } else {
                            nav = Some(Nav::Login(id));
                        }
                    }
                    resp.context_menu(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        if live {
                            for (name, cmd) in [
                                ("Nova consulta", Nav::New(id)),
                                ("Atualizar catálogo", Nav::Refresh(id)),
                                ("Desconectar", Nav::Disconnect(id)),
                            ] {
                                if ui.button(name).clicked() {
                                    nav = Some(cmd);
                                    ui.close();
                                }
                            }
                        } else {
                            if ui.button("Editar e conectar").clicked() {
                                nav = Some(Nav::Login(id));
                                ui.close();
                            }
                            if ui.button("Remover perfil").clicked() {
                                nav = Some(Nav::Forget(id));
                                ui.close();
                            }
                        }
                    });
                    resp.on_hover_text(format!(
                        "{}\n{}@{}:{} / {}",
                        conn.profile.name,
                        conn.profile.user,
                        conn.profile.host,
                        conn.profile.port,
                        conn.profile.database
                    ));
                    if conn.open
                        && let Some(live) = &mut conn.live
                    {
                        bar(ui, 34., 5., p.subtle, |ui| {
                            if action(ui, Icon::SquarePlus, "Consulta", Kind::Plain)
                                .on_hover_text("Nova consulta")
                                .clicked()
                            {
                                nav = Some(Nav::New(id));
                            }
                            if tool(ui, Icon::RefreshCw, "Atualizar catálogo") {
                                nav = Some(Nav::Refresh(id));
                            }
                            if tool(ui, Icon::Unplug, "Desconectar") {
                                nav = Some(Nav::Disconnect(id));
                            }
                            if live.loading {
                                ui.spinner();
                            }
                        });
                        ui.push_id(id, |ui| {
                            if !live.loading
                                && let Some(preview) =
                                    live.tree.show(ui, &live.catalog, &self.filter)
                            {
                                nav = Some(Nav::Preview(id, preview));
                            }
                        });
                    }
                    ui.add_space(4.);
                }
            });
        if let Some(nav) = nav {
            match nav {
                Nav::Login(id) => self.login(Some(id)),
                Nav::New(id) => self.new_tab(None, String::new(), Some(id)),
                Nav::Refresh(id) => self.refresh(id),
                Nav::Preview(id, preview) => {
                    self.new_tab(Some(preview.title), preview.sql, Some(id));
                    self.execute(true);
                }
                Nav::Disconnect(id) => {
                    if self
                        .connection(Some(id))
                        .and_then(|c| c.live.as_ref())
                        .is_some_and(Live::busy)
                    {
                        self.notice = Some(
                            "Aguarde a operação ou cancele a consulta antes de desconectar.".into(),
                        );
                    } else {
                        self.dialog = Some(Dialog::Disconnect(id));
                    }
                }
                Nav::Forget(id) => self.dialog = Some(Dialog::Forget(id)),
            }
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.dialog.as_ref() else {
            return;
        };
        let (title, message, confirm) = match dialog {
            Dialog::Login(_) => {
                self.poll_login(ctx);
                return;
            }
            Dialog::Discard(_) => (
                "Fechar consulta?",
                "O script tem alterações não salvas.",
                "Descartar",
            ),
            Dialog::Disconnect(_) => (
                "Desconectar do banco?",
                "As transações abertas nesta conexão serão revertidas. Os scripts permanecerão abertos.",
                "Desconectar",
            ),
            Dialog::Forget(_) => (
                "Remover perfil?",
                "Esta ação remove somente o perfil local. As abas vinculadas ficarão sem conexão.",
                "Remover",
            ),
            Dialog::Exit => (
                "Sair do RestGO DBAdmin?",
                "Há scripts alterados ou consultas em execução. Ao sair, as edições não salvas serão perdidas e as sessões serão encerradas.",
                "Sair",
            ),
            Dialog::Shortcuts => ("Atalhos de teclado", "", "Fechar"),
        };
        let mut accept = false;
        let modal = egui::Modal::new(egui::Id::unique("confirm"))
            .frame(Frame::popup(&ctx.global_style()).inner_margin(22))
            .show(ctx, |ui| {
                ui.set_width(378.);
                ui.spacing_mut().item_spacing = vec2(6., 10.);
                ui.label(RichText::new(title).font(bold(20.)));
                if message.is_empty() {
                    for (name, keys) in SHORTCUTS {
                        ui.horizontal(|ui| {
                            ui.label(name);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(keys).color(palette(ui).accent));
                            });
                        });
                    }
                } else {
                    ui.label(message);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if !message.is_empty() && ui.button("Cancelar").clicked() {
                        ui.close();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        accept = action(
                            ui,
                            if message.is_empty() {
                                Icon::Check
                            } else {
                                Icon::AlertTriangle
                            },
                            confirm,
                            if message.is_empty() {
                                Kind::Primary
                            } else {
                                Kind::Danger
                            },
                        )
                        .clicked();
                    });
                });
            });
        if accept {
            match self.dialog.take().unwrap() {
                Dialog::Discard(id) => self.close_tab(id, true),
                Dialog::Disconnect(id) => {
                    if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                        c.live = None;
                        c.open = false;
                    }
                }
                Dialog::Forget(id) => {
                    self.connections.retain(|c| c.id != id);
                    if self.selected == Some(id) {
                        self.selected = None;
                    }
                    for tab in &mut self.tabs {
                        if tab.connection == Some(id) {
                            tab.connection = None;
                        }
                    }
                    self.history
                        .retain(|(connection, _)| *connection != Some(id));
                    self.persist();
                }
                Dialog::Exit => {
                    self.exit = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                _ => {}
            }
        } else if modal.should_close() {
            self.dialog = None;
        }
    }
}

pub fn short(s: &str, limit: usize) -> String {
    if s.chars().count() > limit {
        format!(
            "{}…",
            s.chars().take(limit.saturating_sub(1)).collect::<String>()
        )
    } else {
        s.to_owned()
    }
}

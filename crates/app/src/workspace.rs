use crate::{desktop::short, model::*};
use egui::{
    Align, Align2, Color32, FontId, Frame, Layout, Panel, Rect, RichText, ScrollArea, Sense, Ui,
    vec2,
};
use theme::{Icon, bold};
use ui::{Kind, action, bar, glyph, palette, text, tool};

impl App {
    pub fn tabstrip(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let mut activate = None;
        let mut close = None;
        let mut add = false;
        let reveal = std::mem::take(&mut self.reveal_tab);
        bar(ui, 40., 0., p.bg, |ui| {
            let height = ui.available_height();
            ui.spacing_mut().item_spacing.x = 0.;
            ScrollArea::horizontal()
                .id_salt("tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .auto_shrink([true, false])
                .max_width((ui.available_width() - 80.).max(120.))
                .show(ui, |ui| {
                    ui.set_height(height);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.;
                        for entry in std::iter::once(None).chain(self.tabs.iter().map(Some)) {
                            let id = entry.map(|t| t.id);
                            let active = id == self.active;
                            let full = entry.map_or("Início", |t| &t.name);
                            let title = short(full, 22);
                            let w = ui
                                .painter()
                                .layout_no_wrap(title.clone(), bold(14.), p.text)
                                .size()
                                .x
                                + if id.is_some() { 79. } else { 53. };
                            let (rect, resp) =
                                ui.allocate_exact_size(vec2(w, height), Sense::click());
                            if active || resp.hovered() {
                                ui.painter().rect_filled(
                                    rect,
                                    0,
                                    if active { p.surface } else { p.hover },
                                );
                            }
                            if active {
                                let underline = Rect::from_min_size(rect.left_top(), vec2(w, 2.5));
                                ui.painter().rect_filled(underline, 0, p.accent);
                                if reveal {
                                    resp.scroll_to_me(None);
                                }
                            }
                            let at = rect.left_center();
                            glyph(
                                ui,
                                at + vec2(19., 0.),
                                if id.is_none() {
                                    Icon::House
                                } else {
                                    Icon::FileCode
                                },
                                16.,
                                if active { p.accent } else { p.muted },
                            );
                            text(
                                ui,
                                at + vec2(34., 0.),
                                &title,
                                bold(14.),
                                if active { p.text } else { p.muted },
                            );
                            ui::rule(ui, rect.right_top(), rect.right_bottom());
                            if resp.clicked() {
                                activate = Some(id);
                            }
                            if let Some(tab) = entry {
                                let at = rect.right_center() - vec2(17., 0.);
                                let hit = ui.interact(
                                    Rect::from_center_size(at, vec2(22., 22.)),
                                    ui.make_persistent_id(("close", tab.id)),
                                    Sense::click(),
                                );
                                if hit.hovered() {
                                    ui.painter().rect_filled(hit.rect, 4, p.hover);
                                }
                                if tab.running() || (tab.dirty() && !hit.hovered()) {
                                    ui.painter().circle_filled(
                                        at,
                                        3.5,
                                        if tab.running() { p.accent } else { p.muted },
                                    );
                                } else {
                                    glyph(ui, at, Icon::X, 14., p.muted);
                                }
                                if hit.on_hover_text("Fechar consulta").clicked()
                                    || resp.middle_clicked()
                                {
                                    close = id;
                                }
                                let db = self
                                    .connection(tab.connection)
                                    .map_or("Sem conexão", |c| c.profile.name.as_str());
                                resp.on_hover_text(format!("{full}  ·  {db}"));
                            }
                        }
                    });
                });
            add = tool(ui, Icon::Plus, "Nova consulta  ·  Ctrl+N");
            if self.tabs.len() > 1 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add_space(8.);
                    ui.menu_button(theme::icon(Icon::ChevronDown, 15., p.muted), |ui| {
                        ui.set_width(290.);
                        ScrollArea::vertical().max_height(340.).show(ui, |ui| {
                            if ui
                                .selectable_label(self.active.is_none(), "Início")
                                .clicked()
                            {
                                activate = Some(None);
                                ui.close();
                            }
                            for tab in &self.tabs {
                                let name = self
                                    .connection(tab.connection)
                                    .map_or("Sem conexão", |c| &c.profile.name);
                                let entry =
                                    format!("{}  ·  {}", short(&tab.name, 24), short(name, 20));
                                if ui
                                    .selectable_label(self.active == Some(tab.id), entry)
                                    .clicked()
                                {
                                    activate = Some(Some(tab.id));
                                    ui.close();
                                }
                            }
                        });
                    })
                    .response
                    .on_hover_text("Abas abertas  ·  Ctrl+Tab");
                });
            }
        });
        if let Some(id) = activate {
            self.activate(id);
        }
        if let Some(id) = close {
            self.close_tab(id, false);
        }
        if add {
            self.new_tab(None, String::new(), self.selected);
        }
    }

    pub fn workspace(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let tab = self.tab().unwrap();
        let running = tab.running();
        let conn = tab.connection;
        let live = self.connection(conn).and_then(|c| c.live.as_ref());
        let busy = live.is_some_and(Live::busy);
        let connected = live.is_some();
        let mut target = conn;
        let mut run = None;
        let mut login = false;
        let mut reopen = None;
        bar(ui, 48., 10., p.surface, |ui| {
            let compact = ui.available_width() < 635.;
            ui.add_enabled_ui(!running, |ui| {
                let name = self
                    .connection(conn)
                    .map_or("Escolher conexão", |c| c.profile.name.as_str());
                egui::ComboBox::from_id_salt("target")
                    .width(if compact { 142. } else { 190. })
                    .truncate()
                    .selected_text(short(name, if compact { 15 } else { 22 }))
                    .show_ui(ui, |ui| {
                        for c in &self.connections {
                            let title = format!(
                                "{}  ·  {}",
                                c.profile.name,
                                if c.live.is_some() {
                                    "Conectado"
                                } else {
                                    "Desconectado"
                                }
                            );
                            ui.selectable_value(&mut target, Some(c.id), title)
                                .on_hover_text(format!(
                                    "{} / {}",
                                    c.profile.host, c.profile.database
                                ));
                        }
                        if ui.button("Nova conexão…").clicked() {
                            login = true;
                            ui.close();
                        }
                    });
            });
            ui::spacer(ui);
            if running {
                if action(ui, Icon::Square, "Cancelar", Kind::Danger)
                    .on_hover_text("Ctrl+.")
                    .clicked()
                {
                    self.cancel();
                }
            } else if connected {
                ui.add_enabled_ui(!busy, |ui| {
                    if action(ui, Icon::Play, "Executar", Kind::Primary)
                        .on_hover_text("Executar comando ou seleção  ·  Ctrl+Enter")
                        .clicked()
                    {
                        run = Some(false);
                    }
                    if action(
                        ui,
                        Icon::ListVideo,
                        if compact { "" } else { "Executar script" },
                        Kind::Plain,
                    )
                    .on_hover_text("Executar todo o script  ·  Ctrl+Shift+Enter")
                    .clicked()
                    {
                        run = Some(true);
                    }
                });
            } else if action(
                ui,
                Icon::Plug,
                if conn.is_some() {
                    "Reconectar"
                } else {
                    "Conectar"
                },
                Kind::Primary,
            )
            .clicked()
            {
                login = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(theme::icon(Icon::History, 16., p.muted), |ui| {
                    ui.set_width(350.);
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.label(RichText::new("Histórico desta conexão").font(bold(14.)));
                    let mut count = 0;
                    ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                        for (_, sql) in self.history.iter().filter(|(c, _)| *c == conn) {
                            count += 1;
                            let line =
                                short(&sql.split_whitespace().collect::<Vec<_>>().join(" "), 48);
                            if ui.button(line).on_hover_text(short(sql, 480)).clicked() {
                                reopen = Some(sql.clone());
                                ui.close();
                            }
                        }
                        if count == 0 {
                            ui.colored_label(
                                p.muted,
                                "Nenhuma consulta executada nesta sessão do aplicativo.",
                            );
                        }
                    });
                })
                .response
                .on_hover_text("Histórico desta conexão");
            });
        });
        if target != conn {
            let tab = self.tab_mut().unwrap();
            tab.connection = target;
            tab.output = Output::Idle;
            self.selected = target;
            login = self.connection(target).is_some_and(|c| c.live.is_none());
        }
        if login {
            self.login(target);
        }
        if let Some(all) = run {
            self.execute(all);
        }
        if let Some(sql) = reopen {
            self.new_tab(None, sql, conn);
        }
        let tab = self.tab_mut().unwrap();
        let h = ui.available_height();
        let panel = Panel::bottom(if tab.collapsed {
            "results-collapsed"
        } else {
            "results"
        })
        .frame(Frame::NONE.fill(p.surface))
        .show_separator_line(true);
        let panel = if tab.collapsed {
            panel.exact_size(40.).resizable(false)
        } else {
            panel
                .resizable(true)
                .default_size((h * 0.46).max(130.))
                .size_range(105.0..=(h - 86.).max(110.))
        };
        panel.show(ui, |ui| {
            ui.set_min_height(ui.available_height());
            ui.push_id(tab.id, |ui| tab.results(ui));
        });
        let area = ui.available_rect_before_wrap();
        ui::rule(ui, area.left_top(), area.right_top());
        tab.editor.show(ui);
    }
}

impl Tab {
    fn results(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        bar(ui, 40., 9., p.subtle, |ui| {
            let compact = ui.available_width() < 610.;
            if action(
                ui,
                Icon::Table2,
                "Resultados",
                if self.messages {
                    Kind::Plain
                } else {
                    Kind::Selected
                },
            )
            .clicked()
            {
                self.messages = false;
                self.collapsed = false;
            }
            if action(
                ui,
                Icon::SquareTerminal,
                if compact { "" } else { "Mensagens" },
                if self.messages {
                    Kind::Selected
                } else {
                    Kind::Plain
                },
            )
            .on_hover_text("Mensagens")
            .clicked()
            {
                self.messages = true;
                self.collapsed = false;
            }
            if let Output::Finished(result) = &self.output
                && result.sets.len() > 1
            {
                let before = self.set;
                egui::ComboBox::from_id_salt("result-set")
                    .width(72.)
                    .selected_text(format!("# {}", self.set + 1))
                    .show_ui(ui, |ui| {
                        for n in 0..result.sets.len() {
                            ui.selectable_value(&mut self.set, n, format!("Resultado {}", n + 1));
                        }
                    });
                if before != self.set {
                    self.grid = Default::default();
                    self.messages = false;
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if tool(
                    ui,
                    if self.collapsed {
                        Icon::ChevronUp
                    } else {
                        Icon::ChevronDown
                    },
                    "Recolher ou expandir",
                ) {
                    self.collapsed = !self.collapsed;
                }
                if let Output::Finished(result) = &self.output {
                    ui.label(
                        RichText::new(format!("{:.1} ms", result.elapsed.as_secs_f64() * 1000.))
                            .size(12.5)
                            .color(p.muted),
                    );
                    if let Some(set) = result.sets.get(self.set)
                        && ui.available_width() > 85.
                    {
                        ui::spacer(ui);
                        ui.label(
                            RichText::new(format!("{} linhas", set.rows.len()))
                                .size(12.5)
                                .color(p.muted),
                        );
                    }
                }
            });
        });
        if self.collapsed {
            return;
        }
        match &self.output {
            Output::Idle => placeholder(
                ui,
                Icon::SquareTerminal,
                "Nenhum resultado ainda",
                "Execute um comando com Ctrl + Enter",
                p.muted,
            ),
            Output::Running(start) => {
                ui.ctx().request_repaint_after_secs(0.1);
                placeholder(
                    ui,
                    Icon::Clock,
                    "Consulta em execução",
                    &format!("{:.1} s", start.elapsed().as_secs_f32()),
                    p.accent,
                );
            }
            Output::Error(err) => {
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .content_margin(18)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Erro na consulta")
                                .font(bold(16.))
                                .color(p.danger),
                        );
                        ui.add_space(8.);
                        ui.label(RichText::new(err).monospace());
                    });
            }
            Output::Finished(result) => {
                if result.truncated {
                    bar(ui, 28., 10., p.subtle, |ui| {
                        ui.label(RichText::new("Resultado parcial. Use LIMIT ou filtre a consulta.").size(13.).color(p.warning))
                            .on_hover_text("Limite por script de 1.000 linhas, 100 resultados e aproximadamente 16 MiB.");
                    });
                }
                if self.messages || result.sets.is_empty() {
                    let s = format!(
                        "{} linhas reportadas pelo PostgreSQL  ·  {} resultado(s)",
                        result.affected,
                        result.sets.len()
                    );
                    placeholder(ui, Icon::CircleCheck, "Execução concluída", &s, p.accent);
                } else if let Some(set) = result.sets.get(self.set) {
                    ui.push_id(self.set, |ui| self.grid.show(ui, set));
                }
            }
        }
    }
}

fn placeholder(ui: &mut Ui, icon: Icon, title: &str, hint: &str, color: Color32) {
    let r = ui.available_rect_before_wrap();
    let at = r.center();
    if r.height() > 95. {
        glyph(ui, at - vec2(0., 28.), icon, 24., color);
    }
    ui.painter().text(
        at + vec2(0., 4.),
        Align2::CENTER_CENTER,
        title,
        bold(15.),
        palette(ui).text,
    );
    ui.painter().text(
        at + vec2(0., 26.),
        Align2::CENTER_CENTER,
        hint,
        FontId::proportional(13.),
        palette(ui).muted,
    );
}

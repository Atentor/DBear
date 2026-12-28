use crate::{desktop::short, model::*};
use egui::{
    Align, Align2, Color32, FontId, Frame, Layout, Panel, Rect, RichText, ScrollArea, Sense, Ui,
    vec2,
};
use theme::{Icon, bold};
use ui::{Kind, action, bar, glyph, palette, tool};

const RESULTS_HEADER_HEIGHT: f32 = 32.;

pub(crate) fn show_all_button(ui: &mut Ui) -> bool {
    let label = if ui.available_width() >= 128. {
        "Exibir todos"
    } else {
        ""
    };
    let id = ui.make_persistent_id("confirm-read-all");
    if action(ui, Icon::ChevronsDown, label, Kind::Plain)
        .on_hover_text("Carregar em lotes, respeitando os limites de memória das grades.")
        .clicked()
    {
        ui.data_mut(|data| data.insert_temp(id, true));
    }
    if !ui.data(|data| data.get_temp::<bool>(id).unwrap_or_default()) {
        return false;
    }
    let mut read = false;
    let modal = ui::dialog(ui.ctx(), id, 430., |ui| {
        ui.label(RichText::new("Carregar todas as linhas?").font(bold(19.)));
        ui.label(format!(
            "Resultados grandes podem demorar. A leitura para ao atingir {} MiB nesta consulta ou {} MiB no conjunto das grades.",
            database::ReadBudget::query_limit() >> 20,
            database::ReadBudget::total_limit() >> 20,
        ));
        ui.label(
            "Para gerar um arquivo, use Exportar CSV. Você pode interromper a leitura com Ctrl+.",
        );
        ui.separator();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            read = action(ui, Icon::ChevronsDown, "Carregar", Kind::Primary).clicked();
            if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                ui.close();
            }
        });
    });
    if modal.should_close() || read {
        ui.data_mut(|data| data.remove::<bool>(id));
    }
    read
}

// Equal slots prevent fragments of adjacent tabs when scrolling to the active query.
fn tab_width(available: f32, count: usize) -> (f32, bool) {
    let slots = ((available / 116.).floor() as usize).max(1);
    let visible = count.clamp(1, slots);
    ((available / visible as f32).min(210.), count > slots)
}

fn tab_button(
    ui: &mut Ui,
    tab: Option<&Tab>,
    active: bool,
    height: f32,
    limit: f32,
    fixed: bool,
) -> egui::Response {
    let p = palette(ui);
    let compact_home = tab.is_none() && limit < 60.;
    let label = tab.map_or("Início", |tab| tab.name.as_str());
    let color = if active { p.text } else { p.muted };
    let mut job = egui::text::LayoutJob::simple_singleline(label.into(), bold(13.), color);
    let padding = if tab.is_some() { 62. } else { 42. };
    job.wrap = egui::text::TextWrapping::truncate_at_width((limit - padding).max(1.));
    let title = ui.painter().layout_job(job);
    let w = if fixed {
        limit
    } else {
        (title.size().x.ceil() + padding).min(limit)
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    if active {
        ui.painter().rect_filled(rect, 0, p.surface);
        let underline = Rect::from_min_size(rect.left_bottom() - vec2(0., 2.), vec2(w, 2.));
        ui.painter().rect_filled(underline, 0, p.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 0, p.hover);
    }
    let at = rect.left_center();
    glyph(
        ui,
        if compact_home {
            rect.center()
        } else {
            at + vec2(15., 0.)
        },
        tab.map_or(Icon::House, |t| {
            t.object
                .as_ref()
                .map(|o| o.spec.icon)
                .or_else(|| t.design.as_ref().map(|d| d.icon()))
                .or_else(|| t.sessions.as_ref().map(|_| Icon::Activity))
                .or_else(|| t.debugger.as_ref().map(|_| Icon::Bug))
                .unwrap_or(Icon::FileCode)
        }),
        14.,
        if active { p.accent } else { p.muted },
    );
    if !compact_home {
        ui.painter()
            .galley(at + vec2(27., -title.size().y * 0.5), title, color);
    }
    ui::rule(
        ui,
        rect.right_top() + vec2(0., 11.),
        rect.right_bottom() - vec2(0., 11.),
    );
    resp
}

impl App {
    pub fn tabstrip(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let mut activate = None;
        let mut close = None;
        let mut add = false;
        // The header lays out its right-hand tools first. Use only the remaining
        // rectangle and switch back to left-to-right for the tabs.
        bar(ui, ui.available_height(), 0., p.bg, |ui| {
            let height = ui.available_height();
            ui.spacing_mut().item_spacing.x = 0.;
            let list = self.tabs.len() > 1;
            let area = ui.available_width() - 32.;
            let home_width = if list && area < 360. { 36. } else { 78. };
            let home = tab_button(ui, None, self.active.is_none(), height, home_width, true);
            if home.on_hover_text("Início").clicked() {
                activate = Some(None);
            }
            let width = (area - home_width).max(1.);
            let (limit, overflow) = tab_width(width, self.tabs.len());
            let width_id = ui.make_persistent_id("tab-strip-width");
            let resized = ui.data_mut(|data| {
                let previous = data.get_temp::<f32>(width_id);
                data.insert_temp(width_id, width);
                previous != Some(width)
            });
            let reveal = std::mem::take(&mut self.reveal_tab) || resized;
            ScrollArea::horizontal()
                .id_salt("tabs")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .auto_shrink([true, false])
                .max_width(width)
                .animated(false)
                .show(ui, |ui| {
                    ui.set_height(height);
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.;
                        let mut visible = 0..self.tabs.len();
                        if overflow {
                            let origin = ui.next_widget_position();
                            let clip = ui.clip_rect();
                            let count = self.tabs.len();
                            visible.start =
                                (((clip.left() - origin.x) / limit).floor() as usize).min(count);
                            visible.end = (((clip.right() - origin.x) / limit).ceil() as usize)
                                .min(count)
                                .max(visible.start);
                            if reveal
                                && let Some(i) =
                                    self.tabs.iter().position(|t| Some(t.id) == self.active)
                            {
                                ui.scroll_to_rect(
                                    Rect::from_min_size(
                                        origin + vec2(i as f32 * limit, 0.),
                                        vec2(limit, height),
                                    ),
                                    None,
                                );
                            }
                            ui.add_space(visible.start as f32 * limit);
                            ui.skip_ahead_auto_ids(visible.start);
                        }
                        for tab in &self.tabs[visible.clone()] {
                            let active = Some(tab.id) == self.active;
                            let resp = tab_button(ui, Some(tab), active, height, limit, overflow);
                            if active && reveal && !overflow {
                                resp.scroll_to_me(None);
                            }
                            if resp.clicked() {
                                activate = Some(Some(tab.id));
                            }
                            let rect = resp.rect;
                            let at = rect.right_center() - vec2(14., 0.);
                            let hit = ui.interact(
                                Rect::from_center_size(at, vec2(22., height)),
                                ui.make_persistent_id(("close", tab.id)),
                                Sense::click(),
                            );
                            if hit.hovered() {
                                ui.painter().rect_filled(hit.rect, 0, p.hover);
                            }
                            if tab.running()
                                || (!hit.hovered()
                                    && (tab.dirty_indicator(active) || tab.debug_active()))
                            {
                                ui.painter().circle_filled(
                                    at,
                                    3.5,
                                    if tab.running() || tab.debug_active() {
                                        p.accent
                                    } else {
                                        p.muted
                                    },
                                );
                            } else {
                                glyph(ui, at, Icon::X, 14., p.muted);
                            }
                            if hit.on_hover_text("Fechar aba  ·  Ctrl+W").clicked()
                                || resp.middle_clicked()
                            {
                                close = Some(tab.id);
                            }
                            let db = self
                                .connection(tab.connection)
                                .map_or("Sem conexão", |c| c.profile.name.as_str());
                            let path = tab.object.as_ref().map_or(&tab.name, |o| &o.spec.path);
                            resp.on_hover_ui(|ui| {
                                ui.label(format!("{db}  ·  {path}"));
                            });
                        }
                        if overflow {
                            ui.add_space((self.tabs.len() - visible.end) as f32 * limit);
                        }
                    });
                });
            add = tool(ui, Icon::Plus, "Nova consulta  ·  Ctrl+N");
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

    pub(crate) fn open_tabs_menu(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let mut activate = None;
        ui.menu_button(theme::icon(Icon::ChevronDown, 15., p.muted), |ui| {
            ui.set_style(ui.ctx().global_style());
            ui.set_width(290.);
            if ui
                .selectable_label(self.active.is_none(), "Início")
                .clicked()
            {
                activate = Some(None);
                ui.close();
            }
            let row_height = ui.spacing().interact_size.y;
            ScrollArea::vertical()
                .id_salt("entries")
                .max_height(310.)
                .show_rows(ui, row_height, self.tabs.len(), |ui, rows| {
                    for tab in &self.tabs[rows] {
                        let name = self
                            .connection(tab.connection)
                            .map_or("Sem conexão", |c| &c.profile.name);
                        let entry = format!("{}  ·  {}", short(&tab.name, 24), short(name, 20));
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
        if let Some(id) = activate {
            self.activate(id);
        }
    }

    pub fn workspace(&mut self, ui: &mut Ui) {
        if let Some(tab) = self.tab_mut()
            && let Some(debugger) = &mut tab.debugger
        {
            ui.push_id(("debugger", tab.id), |ui| debugger.show(ui));
            return;
        }
        if self.tab().is_some_and(|tab| tab.sessions.is_some()) {
            self.sessions_workspace(ui);
            return;
        }
        // A cancellation request is not a terminal result. Keep displaying
        // the worker's phase until the server confirms the actual outcome.
        if let Some(tab) = self.tab()
            && let Some(live) = self
                .connection(tab.connection)
                .and_then(|c| c.live.as_ref())
            && (live.running == Some(tab.id) || live.designing == Some(tab.id))
            && let Some(status) = live.session.operation_status()
        {
            let can_stop = tab.saving == Some(Saving::Sent) && status.can_cancel;
            bar(ui, 32., 7., palette(ui).subtle, |ui| {
                if can_stop
                    && action(ui, Icon::Square, "Cancelar", Kind::Danger)
                        .on_hover_text("Ctrl+.")
                        .clicked()
                {
                    self.cancel();
                }
                ui.add(egui::Label::new(&status.message).truncate())
                    .on_hover_text(&status.message);
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(200));
        }
        if self.tab().is_some_and(|tab| tab.design.is_some()) {
            self.design_workspace(ui);
            return;
        }
        if self.tab().is_some_and(|tab| tab.object.is_some()) {
            let tab = self.tab_mut().unwrap();
            if let Some((title, log)) = &tab.maintenance_log {
                let mut close = false;
                Panel::bottom("maintenance-messages")
                    .default_size(180.)
                    .size_range(75.0..=(ui.available_height() * 0.65).max(75.))
                    .resizable(true)
                    .show(ui, |ui| {
                        bar(ui, 32., 8., palette(ui).subtle, |ui| {
                            ui.label(
                                RichText::new(format!("{title}  ·  Mensagens")).font(bold(13.)),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                close = tool(ui, Icon::X, "Fechar mensagens");
                                if tool(ui, Icon::Copy, "Copiar mensagens") {
                                    ui.ctx().copy_text(log.clone());
                                }
                            });
                        });
                        show_notices(ui, tab.id, log);
                    });
                if close {
                    tab.maintenance_log = None;
                }
            }
            self.object_workspace(ui);
            return;
        }
        let p = palette(ui);
        let tab = self.tab().unwrap();
        let running = tab.running();
        let saving = tab.saving == Some(Saving::Sent);
        let pending = tab.grid.dirty();
        let conn = tab.connection;
        let profile = self.connection(conn);
        let destination = profile.map_or_else(String::new, |c| {
            format!(
                "{}  /  {}  /  {}",
                c.profile.name, c.profile.database, c.profile.user
            )
        });
        let busy = self
            .tabs
            .iter()
            .any(|t| t.connection == conn && t.occupies_editor());
        let can_run =
            profile.is_some_and(|c| c.live.is_some() || c.profile.credential_id.is_some());
        let mut target = conn;
        let mut run = None;
        let mut login = false;
        let mut connect = false;
        let mut reopen = None;
        bar(ui, 36., 7., p.surface, |ui| {
            let compact = ui.available_width() < 510.;
            ui.add_enabled_ui(!running && !pending, |ui| {
                let name = self
                    .connection(conn)
                    .map_or("Escolher conexão", |c| c.profile.name.as_str());
                egui::ComboBox::from_id_salt("target")
                    .width(if compact { 136. } else { 172. })
                    .truncate()
                    .selected_text(short(name, if compact { 15 } else { 22 }))
                    .show_ui(ui, |ui| {
                        for c in &self.connections {
                            let title = format!(
                                "{}  ·  {}  ·  {}",
                                c.profile.name,
                                profile_driver(&c.profile),
                                if c.live.is_some() {
                                    "Conectado"
                                } else if c.connecting.is_some() {
                                    "Conectando…"
                                } else {
                                    "Desconectado"
                                }
                            );
                            if ui
                                .selectable_value(&mut target, Some(c.id), title)
                                .on_hover_text(format!(
                                    "{} / {} {}",
                                    c.profile.host,
                                    target_kind(&c.profile),
                                    c.profile.database
                                ))
                                .clicked()
                            {
                                connect = true;
                            }
                        }
                        if ui.button("Nova conexão…").clicked() {
                            login = true;
                            ui.close();
                        }
                    });
            });
            ui::spacer(ui);
            if saving {
                ui::busy(ui);
            } else if running {
                if action(ui, Icon::Square, "Cancelar", Kind::Danger)
                    .on_hover_text("Ctrl+.")
                    .clicked()
                {
                    self.cancel();
                }
            } else if can_run {
                ui.add_enabled_ui(!busy, |ui| {
                    if action(ui, Icon::Play, "Executar", Kind::Primary)
                        .on_hover_ui(|ui| {
                            ui.set_max_width(430.);
                            ui.label("Executar comando ou seleção  ·  Ctrl+Enter");
                            if let Some(tab) = self.tab() {
                                let sql = tab.editor.current_sql();
                                if !sql.is_empty() {
                                    ui.separator();
                                    ui.monospace(short(&sql, 420));
                                }
                            }
                        })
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
                connect = true;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.menu_button(theme::icon(Icon::History, 16., p.muted), |ui| {
                    ui.set_width(350.);
                    ui.spacing_mut().item_spacing.y = 4.;
                    ui.label(RichText::new("Histórico desta conexão").font(bold(14.)));
                    let mut count = 0;
                    ScrollArea::vertical().max_height(320.).show(ui, |ui| {
                        for entry in self.history.iter().filter(|item| item.connection == conn) {
                            let sql = &entry.sql;
                            ui.label(RichText::new(entry.caption()).color(p.muted).size(11.));
                            count += 1;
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
                if let Some(tab) = self.tab_mut() {
                    if ui.available_width() >= 60. {
                        ui.menu_button(theme::icon(Icon::TextCursorInput, 16., p.muted), |ui| {
                            tab.editor.tools_menu(ui);
                        })
                        .response
                        .on_hover_text("Ferramentas do editor SQL");
                    }
                    if tool(
                        ui,
                        Icon::Search,
                        "Localizar e substituir  ·  Ctrl+F / Ctrl+H",
                    ) {
                        tab.editor.open_search();
                    }
                }
            });
        });
        if login {
            self.login(None);
        } else if connect {
            if let Some(id) = target {
                self.use_profile(id, ChooseAction::Tab);
            } else {
                self.choose(ChooseAction::Tab);
            }
        }
        if let Some(all) = run {
            self.execute(all);
        }
        if let Some(sql) = reopen {
            self.new_tab(None, sql, conn);
        }
        // The toolbar can change the active tab or its target in this frame.
        // The Explorer may have a different profile selected.
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| Some(t.id) == self.active)
            .unwrap();
        let profile = self
            .connections
            .iter()
            .find(|c| Some(c.id) == tab.connection);
        let (engine, legacy) = profile
            .map(|c| (c.profile.engine, c.profile.oracle_legacy))
            .unwrap_or_default();
        tab.editor.set_dialect(engine, legacy);
        let catalog = profile
            .and_then(|c| c.live.as_ref())
            .map(|live| &live.catalog);
        let h = ui.available_height();
        // The results grid renders first and has its own Ctrl+F row filter.
        if tab.editor.has_focus(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        {
            tab.editor.open_search();
        }
        let collapsed = tab.collapsed;
        let panel = Panel::bottom(if collapsed {
            "results-collapsed"
        } else {
            "results"
        })
        .frame(Frame::NONE.fill(p.surface))
        .show_separator_line(true);
        let panel = if collapsed {
            panel.exact_size(RESULTS_HEADER_HEIGHT).resizable(false)
        } else {
            panel
                .resizable(true)
                .default_size(
                    self.layout
                        .results_height
                        .unwrap_or_else(|| (h * 0.46).max(130.)),
                )
                .size_range(105.0..=(h - 86.).max(110.))
        };
        let results = panel.show(ui, |ui| {
            ui.set_min_height(ui.available_height());
            ui.push_id(tab.id, |ui| tab.results(ui, &destination));
        });
        if !collapsed {
            self.layout.results_height = Some(results.response.rect.height());
        }
        let area = ui.available_rect_before_wrap();
        ui::rule(ui, area.left_top(), area.right_top());
        if let Some(link) = tab.editor.show_with_catalog(ui, catalog)
            && let (Some(profile), Some(catalog)) = (profile, catalog)
        {
            use explorer::Target;
            use sql_editor::ObjectLink;
            let target = match link {
                ObjectLink::Schema(schema) => Target::Schema(schema),
                ObjectLink::Object(schema, obj) => Target::Object(schema, obj),
                ObjectLink::Column(schema, obj, col) => Target::Column(schema, obj, col),
            };
            if let Some(action) = target.open(catalog) {
                self.object_action(ui.ctx(), profile.id, action);
            }
        } else if let Some(request) = tab.editor.take_catalog_request()
            && let Some(id) = tab.connection
        {
            self.editor_metadata(id, request);
        }
    }
}

impl Tab {
    fn results(&mut self, ui: &mut Ui, destination: &str) {
        let p = palette(ui);
        let mut show_all = false;
        bar(ui, RESULTS_HEADER_HEIGHT, 6., p.subtle, |ui| {
            let compact = ui.available_width() < 515.;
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
                    let more = result.cursor.is_some() || self.fetch.is_some();
                    if !more || ui.available_width() > 315. {
                        ui.label(
                            RichText::new(milliseconds(result.elapsed))
                                .size(12.5)
                                .color(p.muted),
                        );
                    }
                    if let Some(set) = result.sets.get(self.set)
                        && ui.available_width() > if more { 185. } else { 85. }
                    {
                        ui::spacer(ui);
                        let n = set.rows.len();
                        let count = if more {
                            format!("{n} linhas carregadas")
                        } else {
                            format!("{n} linhas")
                        };
                        ui.label(RichText::new(count).size(12.5).color(p.muted));
                    }
                    if more {
                        if self.fetch.is_some() {
                            ui::busy(ui);
                        } else {
                            show_all = show_all_button(ui);
                            if show_all {
                                self.messages = false;
                                self.collapsed = false;
                            }
                        }
                    }
                }
            });
        });
        if self.collapsed {
            return;
        }
        match &mut self.output {
            Output::Idle => placeholder(
                ui,
                Icon::SquareTerminal,
                "Nenhum resultado ainda",
                "Execute um comando com Ctrl + Enter",
                p.muted,
            ),
            Output::Waiting { .. } => placeholder(
                ui,
                Icon::Clock,
                "Preparando conexão",
                "Aguardando o banco para enviar a consulta",
                p.accent,
            ),
            Output::Running(start) => {
                // A provider response wakes the window immediately. The
                // timer is only needed when the visible second changes.
                let elapsed = start.elapsed();
                let seconds = elapsed.as_secs();
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(seconds + 1) - elapsed);
                placeholder(
                    ui,
                    Icon::Clock,
                    "Consulta em execução",
                    &format!("{seconds} s"),
                    p.accent,
                );
            }
            Output::Error(err) => {
                ScrollArea::vertical()
                    .auto_shrink([false; 2])
                    .content_margin(12)
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Erro na consulta")
                                .font(bold(16.))
                                .color(p.danger),
                        );
                        ui.add_space(8.);
                        ui.label(RichText::new(err.as_str()).monospace());
                    });
            }
            Output::Finished(result) => {
                if result.truncated {
                    bar(ui, 28., 10., p.subtle, |ui| {
                        ui.label(
                            RichText::new(
                                "Resultado parcial. Confira as mensagens ou restrinja a consulta.",
                            )
                            .size(13.)
                            .color(p.warning),
                        );
                    });
                }
                if self.messages || result.sets.is_empty() {
                    if !result.notices.is_empty() {
                        show_notices(ui, self.id, &result.notices);
                        return;
                    }
                    let s = format!(
                        "{} linhas reportadas pelo servidor  ·  {} resultado(s)",
                        result.affected,
                        result.sets.len()
                    );
                    placeholder(ui, Icon::CircleCheck, "Execução concluída", &s, p.accent);
                } else if let Some(set) = result.sets.get_mut(self.set) {
                    ui.push_id(self.set, |ui| {
                        self.grid.interactive(
                            ui,
                            set,
                            result.grid.as_ref(),
                            self.saving.is_some(),
                            destination,
                        )
                    });
                    if (show_all || self.grid.near_end())
                        && (show_all || ui.ctx().memory(|m| m.top_modal_layer().is_none()))
                        && result.cursor.is_some()
                        && self.fetch.is_none()
                        && self.saving.is_none()
                    {
                        self.fetch = Some(if show_all { Fetch::All } else { Fetch::Next });
                        ui.ctx().request_repaint();
                    }
                }
            }
        }
    }
}

fn show_notices(ui: &mut Ui, id: Id, log: &str) {
    ScrollArea::vertical()
        .id_salt(("server-messages", id))
        .auto_shrink([false; 2])
        .content_margin(10)
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(log).monospace())
                    .wrap()
                    .selectable(true),
            );
        });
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

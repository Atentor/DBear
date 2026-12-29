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
    let modal = ui::dialog_for_ui(ui, id, 430., |ui| {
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
    tab: &Tab,
    accent: Option<u32>,
    active: bool,
    height: f32,
    limit: f32,
    fixed: bool,
) -> (egui::Response, egui::Response) {
    let p = theme::Palette::for_profile(ui.visuals().dark_mode, accent);
    let color = if active { p.text } else { p.muted };
    let mut job = egui::text::LayoutJob::simple_singleline(tab.name.clone(), bold(13.), color);
    let padding = 62.;
    job.wrap = egui::text::TextWrapping::truncate_at_width((limit - padding).max(1.));
    let title = ui.painter().layout_job(job);
    let w = if fixed {
        limit
    } else {
        (title.size().x.ceil() + padding).min(limit)
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    let close_at = rect.right_center() - vec2(14., 0.);
    let close = ui.interact(
        Rect::from_center_size(close_at, vec2(22., height)),
        ui.make_persistent_id(("close", tab.id)),
        Sense::click(),
    );
    let close_hovered = close.hovered();
    if resp.hovered() || close_hovered {
        ui.painter().rect_filled(rect, 0, p.hover);
    } else if active {
        ui.painter().rect_filled(rect, 0, p.surface);
    }
    if active {
        let underline = Rect::from_min_size(rect.left_bottom() - vec2(0., 2.), vec2(w, 2.));
        ui.painter().rect_filled(underline, 0, p.accent);
    }
    let at = rect.left_center();
    glyph(
        ui,
        at + vec2(15., 0.),
        tab.object
            .as_ref()
            .map(|o| o.spec.icon)
            .or_else(|| tab.design.as_ref().map(|d| d.icon()))
            .or_else(|| tab.sessions.as_ref().map(|_| Icon::Activity))
            .or_else(|| tab.invalid_objects.as_ref().map(|_| Icon::FileWarning))
            .or_else(|| tab.debugger.as_ref().map(|_| Icon::Bug))
            .unwrap_or(Icon::FileCode),
        14.,
        if active || accent.is_some() {
            p.accent
        } else {
            p.muted
        },
    );
    ui.painter()
        .galley(at + vec2(27., -title.size().y * 0.5), title, color);
    let show_changes = if tab.sql_tab() {
        tab.grid.dirty()
    } else {
        tab.dirty_indicator(active)
    };
    if tab.running()
        || tab.recompiling_oracle_object()
        || (!close_hovered && (show_changes || tab.debug_active()))
    {
        ui.painter().circle_filled(
            close_at,
            3.5,
            if tab.running() || tab.recompiling_oracle_object() || tab.debug_active() {
                p.accent
            } else {
                p.muted
            },
        );
    } else {
        glyph(
            ui,
            close_at,
            Icon::X,
            14.,
            if close_hovered { p.text } else { p.muted },
        );
    }
    ui::rule(
        ui,
        rect.right_top() + vec2(0., 11.),
        rect.right_bottom() - vec2(0., 11.),
    );
    (resp, close.on_hover_text("Fechar aba  ·  Ctrl+W"))
}

impl App {
    pub fn tabstrip(&mut self, ui: &mut Ui) {
        let p = palette(ui);
        let mut activate = None;
        let mut close = None;
        let mut add = false;
        // The open-tabs menu is placed first on the right. Lay out the tabs
        // from left to right in the remaining space.
        bar(ui, ui.available_height(), 0., p.bg, |ui| {
            let height = ui.available_height();
            ui.spacing_mut().item_spacing.x = 0.;
            let width = (ui.available_width() - 32.).max(1.);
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
                            let accent = self.profile_accent(tab.connection);
                            let (resp, close_button) =
                                tab_button(ui, tab, accent, active, height, limit, overflow);
                            if active && reveal && !overflow {
                                resp.scroll_to_me(None);
                            }
                            if resp.clicked() {
                                activate = Some(tab.id);
                            }
                            if close_button.clicked() || resp.middle_clicked() {
                                close = Some(tab.id);
                            }
                            let path = tab.object.as_ref().map_or(&tab.name, |o| &o.spec.path);
                            resp.on_hover_ui(|ui| {
                                if let Some(c) = self.connection(tab.connection) {
                                    ui.label(format!(
                                        "{}  ·  {}  ·  {path}",
                                        c.profile.name,
                                        c.context_label()
                                    ));
                                } else {
                                    ui.label(format!("Sem conexão  ·  {path}"));
                                }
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
            self.activate(Some(id));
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
            let row_height = ui.spacing().interact_size.y;
            ScrollArea::vertical()
                .id_salt("entries")
                .max_height(310.)
                .show_rows(ui, row_height, self.tabs.len(), |ui, rows| {
                    for tab in &self.tabs[rows] {
                        let connection = self.connection(tab.connection);
                        let name = connection.map_or("Sem conexão", |c| &c.profile.name);
                        let entry = format!("{}  ·  {}", short(&tab.name, 24), short(name, 20));
                        let accent = connection.and_then(|c| c.profile.accent);
                        let p = theme::Palette::for_profile(ui.visuals().dark_mode, accent);
                        let color = if accent.is_some() { p.accent } else { p.text };
                        if ui
                            .selectable_label(
                                self.active == Some(tab.id),
                                RichText::new(entry).color(color),
                            )
                            .clicked()
                        {
                            activate = Some(tab.id);
                            ui.close();
                        }
                    }
                });
        })
        .response
        .on_hover_text("Abas abertas  ·  Ctrl+Tab");
        if let Some(id) = activate {
            self.activate(Some(id));
        }
    }

    pub fn workspace(&mut self, ui: &mut Ui) {
        if self.tab().is_some_and(|tab| tab.invalid_objects.is_some()) {
            self.invalid_objects_workspace(ui);
            return;
        }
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
        if self.tab().is_some_and(|tab| tab.oracle_editor.is_some()) {
            self.oracle_object_toolbar(ui);
        }
        let p = palette(ui);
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
        let editor_enabled = self.dialog.is_none();
        let h = ui.available_height();
        // The results grid renders first and has its own Ctrl+F row filter.
        if editor_enabled
            && tab.editor.has_focus(ui.ctx())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
        {
            tab.editor.open_search();
        }
        if tab.oracle_editor.is_none() {
            let destination = profile.map_or_else(String::new, |c| {
                format!("{}  /  {}", c.profile.name, c.context_label())
            });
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
                ui.push_id(tab.id, |ui| {
                    tab.results(
                        ui,
                        &destination,
                        engine == database::Engine::Oracle && !legacy,
                    )
                });
            });
            if !collapsed {
                self.layout.results_height = Some(results.response.rect.height());
            }
        }
        let link = ui
            .add_enabled_ui(editor_enabled, |ui| {
                tab.editor.show_with_catalog(ui, catalog)
            })
            .inner;
        if let Some(link) = link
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
    fn results(&mut self, ui: &mut Ui, destination: &str, native_oracle: bool) {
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
            if native_oracle {
                let label = if ui.available_width() >= 540. {
                    "LOBs sob demanda"
                } else {
                    "LOBs"
                };
                ui.checkbox(&mut self.defer_lobs, label)
                    .on_hover_text("Na próxima consulta desta aba, adiar a leitura de CLOB, NCLOB e BLOB. Carregue os valores para editar ou exportar.");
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
                        let elapsed = self
                            .query_progress
                            .as_ref()
                            .and_then(|progress| progress.elapsed())
                            .unwrap_or(result.elapsed);
                        let time = ui.label(
                            RichText::new(milliseconds(elapsed))
                                .size(12.5)
                                .color(p.muted),
                        );
                        if let Some(progress) = &self.query_progress {
                            time.on_hover_ui(|ui| {
                                ui.label(progress.details(result.elapsed));
                            });
                        }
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
                        } else if result.pending_lobs.is_none() {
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
                if let Some(progress) = &mut self.query_progress
                    && let Some(set) = progress.preview()
                {
                    bar(ui, 28., 10., p.subtle, |ui| {
                        ui.label(RichText::new("Verificando colunas…").color(p.muted));
                        if let Some(elapsed) = progress.elapsed() {
                            ui.label(
                                RichText::new(milliseconds(elapsed))
                                    .size(12.5)
                                    .color(p.muted),
                            )
                            .on_hover_ui(|ui| {
                                ui.label(progress.details(std::time::Duration::ZERO));
                            });
                        }
                    });
                    // No editing or cursor controls before the final result.
                    ui.push_id(self.set, |ui| self.grid.show(ui, set));
                    progress.grid_drawn(ui);
                    return;
                }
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
                        if let Some(handle) = &result.pending_lobs {
                            bar(ui, 32., 8., p.subtle, |ui| {
                                if matches!(self.fetch, Some(Fetch::Lobs | Fetch::LoadingLobs)) {
                                    ui::busy(ui);
                                    ui.label("Carregando LOBs…");
                                } else if handle.lease.is_closed() {
                                    ui.label("Prévia incompleta. Execute a consulta novamente para carregar os LOBs.");
                                } else {
                                    ui.add_enabled_ui(self.fetch.is_none(), |ui| {
                                        if action(ui, Icon::ChevronsDown, "Carregar LOBs", Kind::Plain).clicked() {
                                            self.fetch = Some(Fetch::Lobs);
                                            ui.ctx().request_repaint();
                                        }
                                    });
                                    ui.add(egui::Label::new("Prévia · Carregue os valores para editar ou exportar.").truncate());
                                }
                            });
                            self.grid.show(ui, set);
                        } else {
                            self.grid.interactive(
                                ui,
                                set,
                                result.grid.as_ref(),
                                self.saving.is_some(),
                                destination,
                            );
                        }
                    });
                    if let Some(progress) = &mut self.query_progress {
                        progress.grid_drawn(ui);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, CornerRadius, Event, RawInput, Shape, pos2};

    #[test]
    fn edited_query_tab_keeps_close_icon_and_highlights_on_hover() {
        for dark in [true, false] {
            let ctx = Context::default();
            let mut app = App::new(&ctx, Ok(settings::Settings::default()));
            theme::apply(&ctx, dark);
            app.new_tab(Some("Consulta".into()), String::new(), None);
            app.tab_mut().unwrap().editor.text = "SELECT 1".into();
            let tab = app.tab().unwrap();
            let p = theme::Palette::new(dark);

            let frame = |events, active| {
                let mut rect = Rect::NOTHING;
                let out = ctx.run_ui(
                    RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(400., 200.))),
                        events,
                        ..Default::default()
                    },
                    |ui| rect = tab_button(ui, tab, None, active, 32., 180., true).0.rect,
                );
                (rect, out)
            };
            for active in [true, false] {
                let (rect, out) = frame(vec![Event::PointerGone], active);
                let close_at = rect.right_center() - vec2(14., 0.);
                assert!(!out.shapes.iter().any(|painted| matches!(
                    &painted.shape,
                    Shape::Circle(dot) if dot.center == close_at && dot.radius == 3.5
                )));
                out.drop_without_applying_deltas();

                for pointer in [rect.center(), close_at] {
                    let (_, out) = frame(vec![Event::PointerMoved(pointer)], active);
                    let mut fills = out
                        .shapes
                        .iter()
                        .filter_map(|painted| match &painted.shape {
                            Shape::Rect(fill) => Some(fill),
                            _ => None,
                        });
                    assert!(fills.clone().any(|fill| fill.rect == rect
                        && fill.fill == p.hover
                        && fill.corner_radius == CornerRadius::ZERO));
                    let below_close = pos2(close_at.x, rect.bottom() - 1.);
                    assert_eq!(
                        fills
                            .rfind(|fill| fill.rect.contains(below_close))
                            .unwrap()
                            .fill,
                        if active { p.accent } else { p.hover },
                    );
                    out.drop_without_applying_deltas();
                }
            }
        }
    }
}

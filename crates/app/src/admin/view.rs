use super::{
    Center, Connection, Engine, Intent, Report, ReportView, ResultSet,
    actions::Actions,
    browser::{self, Panel},
    navigation, sidebar,
};
use egui::{ComboBox, Frame, Label, Popup, RichText, ScrollArea, Ui, vec2};
use theme::Icon;
use ui::{Kind, action, palette, tool};

const SIDEBAR: f32 = 222.;
const ROOM: f32 = 866.;
const CONTENT_MARGIN: i8 = 18;

fn toggle(ui: &mut Ui, icon: Icon, label: &str, hint: &str, active: bool) -> bool {
    action(
        ui,
        icon,
        label,
        if active { Kind::Selected } else { Kind::Plain },
    )
    .on_hover_text(hint)
    .clicked()
}

impl Center {
    pub(super) fn show(&mut self, ui: &mut Ui, c: &Connection) -> Option<Intent> {
        if let Some(font) = ui.style_mut().text_styles.get_mut(&egui::TextStyle::Small) {
            font.size = 12.;
        }
        ui.spacing_mut().item_spacing = vec2(0., 0.);
        let width = ui.available_width();
        let rail = width >= ROOM && !self.browser.compact;
        let mut intent = None;
        let height = ui.available_height();
        ui.horizontal_top(|ui| {
            if rail {
                ui.allocate_ui_with_layout(
                    vec2(SIDEBAR, height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(SIDEBAR);
                        Frame::NONE
                            .inner_margin(egui::Margin::symmetric(10, 10))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing = vec2(8., 5.);
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new("Relatórios").font(theme::bold(15.)));
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if tool(ui, Icon::PanelLeft, "Recolher relatórios") {
                                                self.browser.compact = true;
                                            }
                                        },
                                    );
                                });
                                if let Some(r) =
                                    self.menu(ui, c.profile.engine, ui.available_height())
                                {
                                    self.visit(r, None);
                                    ui.ctx().request_repaint();
                                }
                            });
                    },
                );
                let (divider, _) = ui.allocate_exact_size(vec2(1., height), egui::Sense::hover());
                ui::rule(ui, divider.center_top(), divider.center_bottom());
            }
            let inner = ui.available_width();
            ui.allocate_ui_with_layout(
                vec2(inner, height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(inner);
                    let header = Frame::NONE
                        .inner_margin(egui::Margin::symmetric(CONTENT_MARGIN, 10))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing = vec2(8., 5.);
                            self.header(ui, c, rail, width >= ROOM, &mut intent);
                        });
                    ui::hline(ui, header.response.rect);
                    let controls = Frame::NONE
                        .inner_margin(egui::Margin::symmetric(CONTENT_MARGIN, 9))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing = vec2(8., 7.);
                            if !self.body_controls(ui, c, &mut intent) {
                                return None;
                            }
                            self.report_controls(ui, c, &mut intent)
                        });
                    if let Some(can_open) = controls.inner {
                        ui::hline(ui, controls.response.rect);
                        self.report_grid(ui, c, can_open, &mut intent);
                    }
                },
            );
        });
        if let Some(Intent::Visit(report, link)) = intent {
            self.visit(report, link);
            ui.ctx().request_repaint();
            return None;
        }
        intent
    }

    fn header(
        &mut self,
        ui: &mut Ui,
        c: &Connection,
        rail: bool,
        can_expand: bool,
        intent: &mut Option<Intent>,
    ) {
        let p = palette(ui);
        let width = ui.available_width();
        let compact = width < 650.;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            if !rail {
                let resp = action(ui, Icon::PanelLeft, "", Kind::Plain)
                    .on_hover_text("Pesquisar e abrir relatório");
                Popup::menu(&resp)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .show(|ui| {
                        ui.set_width(252.);
                        let h = ui.ctx().content_rect().height().min(620.) - 132.;
                        if can_expand
                            && action(ui, Icon::PanelLeft, "Fixar painel lateral", Kind::Plain)
                                .clicked()
                        {
                            self.browser.compact = false;
                            self.browser.reveal = true;
                            ui.close();
                        }
                        if let Some(report) = self.menu(ui, c.profile.engine, h) {
                            self.visit(report, None);
                            ui.close();
                            ui.ctx().request_repaint();
                        }
                    });
            }
            if self.browser.previous().is_some() || self.browser.next().is_some() {
                for (prev, icon, verb, label) in [
                    (true, Icon::ArrowLeft, "Voltar", self.browser.previous()),
                    (false, Icon::ArrowRight, "Avançar", self.browser.next()),
                ] {
                    if ui
                        .add_enabled_ui(label.is_some(), |ui| {
                            tool(
                                ui,
                                icon,
                                &format!("{verb} · {}", label.unwrap_or("Sem histórico")),
                            )
                        })
                        .inner
                    {
                        self.go(prev);
                        ui.ctx().request_repaint();
                    }
                }
            }
            if !compact {
                ui.label(theme::icon(sidebar::symbol(self.report), 17., p.accent));
            }
            let title = if compact {
                sidebar::title(self.report)
            } else {
                self.report.title()
            };
            ui.label(RichText::new(title).font(theme::bold(if compact { 14. } else { 16. })))
                .on_hover_text(self.report.title());
            if self.busy() || self.retrying {
                ui::busy(ui);
                if self.retrying && !compact {
                    ui.weak("Reconectando…");
                }
                if tool(ui, Icon::Square, "Cancelar coleta") {
                    self.stop();
                }
            } else if !self.report.restricted() || self.authorized {
                if action(
                    ui,
                    Icon::RefreshCw,
                    if compact { "" } else { "Atualizar" },
                    Kind::Plain,
                )
                .on_hover_text("Atualizar relatório")
                .clicked()
                {
                    self.request();
                    ui.ctx().request_repaint();
                }
                if self.report.repeatable() {
                    ComboBox::from_id_salt("every")
                        .width(80.)
                        .selected_text(if self.every == 0 {
                            "Manual".into()
                        } else {
                            format!("{} s", self.every)
                        })
                        .show_ui(ui, |ui| {
                            for n in [0, 5, 15, 30, 60] {
                                if ui
                                    .selectable_value(
                                        &mut self.every,
                                        n,
                                        if n == 0 {
                                            "Manual".to_string()
                                        } else {
                                            format!("{n} s")
                                        },
                                    )
                                    .changed()
                                {
                                    ui.ctx().request_repaint();
                                }
                            }
                        })
                        .response
                        .on_hover_text("Atualização automática enquanto esta aba estiver ativa");
                }
            }
            if action(
                ui,
                Icon::Users,
                if width >= 658. { "Sessões" } else { "" },
                Kind::Plain,
            )
            .on_hover_text("Abrir monitor de sessões")
            .clicked()
            {
                *intent = Some(Intent::Sessions(None));
            }
            if !self.sql.is_empty()
                && action(
                    ui,
                    Icon::Code,
                    if width >= 658. { "Ver SQL" } else { "" },
                    Kind::Plain,
                )
                .on_hover_text("Abrir SQL da coleta no editor")
                .clicked()
            {
                *intent = Some(Intent::Script(self.sql.clone()));
            }
            if self.data.is_some()
                && !self.report.restricted()
                && tool(
                    ui,
                    Icon::Columns2,
                    "Comparar resultados e ambientes · inclui todas as linhas da coleta",
                )
            {
                *intent = Some(Intent::Compare);
            }
            if self.data.is_some()
                && !self.report.restricted()
                && ui
                    .add_enabled_ui(self.can_export(), |ui| {
                        tool(
                            ui,
                            Icon::Download,
                            "Exportar linhas filtradas em CSV, TSV ou JSONL",
                        )
                    })
                    .inner
            {
                *intent = Some(Intent::Export(data_grid::CsvScope::Visible));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.;
            let full = c.context_label();
            if c.profile.production {
                ui.label(RichText::new("PROD").color(p.danger).font(theme::bold(11.)));
            }
            if c.profile.read_only {
                ui.label(theme::icon(Icon::Lock, 13., p.muted))
                    .on_hover_text("Perfil de consulta na IDE");
            }
            let reserve = if self.partial { 230. } else { 151. };
            let space = (ui.available_width() - reserve).clamp(88., 410.);
            ui.allocate_ui_with_layout(vec2(space, 18.), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(Label::new(RichText::new(&full).size(12.).color(p.accent)).truncate())
                    .on_hover_text(full);
            });
            if let Some(time) = self.updated {
                let seconds = time.elapsed().as_secs();
                let elapsed = self.elapsed.as_millis();
                ui.label(RichText::new(format!("Há {seconds} s  ·  {elapsed} ms")).size(12.).color(p.muted))
                    .on_hover_text("Idade e duração da última coleta");
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            }
            if self.data.is_some() && self.partial {
                let hint = "A lista pode estar incompleta. Consulte o SQL da coleta para ver o limite do servidor.";
                ui.label(RichText::new("Recorte").size(12.).color(p.warning)).on_hover_text(hint);
            }
        });
    }

    fn body_controls(&mut self, ui: &mut Ui, c: &Connection, intent: &mut Option<Intent>) -> bool {
        let p = palette(ui);
        let engine = c.profile.engine;
        if self.report.restricted() {
            ui.colored_label(p.warning,"Verifique o direito de uso dos packs Oracle neste servidor. A autorização vale nesta aba e sessão.");
            if ui
                .checkbox(
                    &mut self.authorized,
                    "Tenho autorização de licença e acesso para consultar este recurso",
                )
                .changed()
            {
                if self.authorized {
                    self.request();
                } else {
                    self.change(self.report);
                }
            }
            if !self.authorized {
                return false;
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(p.danger, error);
            if self.data.is_some() {
                ui.colored_label(
                    p.warning,
                    "Coleta anterior. Atualize antes de usar as ações.",
                );
            }
        }
        if self.report == Report::Backups {
            ui.horizontal_wrapped(|ui| {
                let conventional = engine != Engine::Oracle;
                if action(
                    ui,
                    Icon::DatabaseBackup,
                    if conventional {
                        "Gerar backup"
                    } else {
                        "Exportar Data Pump"
                    },
                    Kind::Selected,
                )
                .clicked()
                {
                    *intent = Some(Intent::Backup(false));
                }
                if !c.profile.read_only
                    && action(
                        ui,
                        Icon::ArchiveRestore,
                        if conventional {
                            "Restaurar backup"
                        } else {
                            "Importar Data Pump"
                        },
                        Kind::Plain,
                    )
                    .clicked()
                {
                    *intent = Some(Intent::Backup(true));
                }
            });
            ui.weak(Actions::hint(self.report, engine));
        }
        if engine == Engine::SqlServer
            && let Some(owner) = self.owner.as_ref()
            && let Some((label, sql)) = dbear_mssql::admin::detail(self.report, &owner.schema)
            && action(ui, Icon::FileCode, label, Kind::Plain)
                .on_hover_text("Abrir consulta de diagnóstico no editor para conferir e executar")
                .clicked()
        {
            *intent = Some(Intent::Script(sql));
        }
        if matches!(self.report, Report::Jobs | Report::Runs) {
            if let Some(next) = self.jobs.show(ui, engine, self.report) {
                *intent = Some(Intent::Visit(next, None));
                return false;
            }
            if !self.jobs.grid {
                return false;
            }
        }
        if self.data.is_none() {
            if self.busy() || self.refresh {
                ui.weak("Consultando o servidor em uma sessão auxiliar…");
            }
            return false;
        }
        if self.report == Report::Health {
            if let Some(next) = self.samples.health(ui) {
                *intent = Some(next);
            }
            if let Some(owner) = &self.owner {
                let max_height = (ui.available_height() - 150.).clamp(76., 260.);
                ScrollArea::vertical()
                    .id_salt("health-alerts")
                    .max_height(max_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        self.operations.show(
                            ui,
                            owner,
                            self.samples.last_health().and_then(|sample| sample.blocked),
                        )
                    });
            }
        }
        if self.report == Report::Inventory
            && action(
                ui,
                Icon::Fingerprint,
                "Conferir identidade do editor",
                Kind::Plain,
            )
            .on_hover_text("Abrir consulta de identidade na sessão do editor")
            .clicked()
        {
            *intent = Some(Intent::Script(self.sql.clone()));
        }
        if matches!(self.report, Report::Top | Report::Replica | Report::Audit) {
            ui.small(Actions::hint(self.report, engine));
        }
        if engine == Engine::SqlServer
            && matches!(
                self.report,
                Report::Health | Report::Tx | Report::Wait | Report::Progress
            )
        {
            ui.small("As DMVs limitam a visibilidade da atividade conforme as permissões do login. As taxas usam contadores acumulados da instância.");
        }
        if engine == Engine::MySql
            && matches!(
                self.report,
                Report::Health | Report::Tx | Report::Wait | Report::Progress
            )
        {
            ui.small("A atividade visível depende das permissões e da instrumentação do Performance Schema. Os bloqueadores informados são do InnoDB.");
        }
        if engine == Engine::PostgreSql
            && matches!(self.report, Report::Tx | Report::Wait | Report::Progress)
        {
            ui.small("A visibilidade da atividade de outras sessões depende das permissões do papel da coleta.");
        }
        true
    }
    fn report_controls(
        &mut self,
        ui: &mut Ui,
        c: &Connection,
        intent: &mut Option<Intent>,
    ) -> Option<bool> {
        let report = self.report;
        let engine = c.profile.engine;
        let busy = self.busy() || self.refresh || self.error.is_some();
        let set = self.data.as_ref()?;
        let owner = self.owner.as_ref()?;
        let p = palette(ui);
        ui.push_id((report, "filter"), |ui| self.grid.report_filter(ui, set));
        self.grid.report_status(ui);
        let busy = busy || !self.grid.report_ready();
        if let Some(identity) = self.browser.select.take()
            && let Some(i) = identity.find(set)
        {
            self.grid.select_report_row(i);
        }
        let selected = self.grid.selected_row().filter(|&n| n < set.rows.len());
        let can_act = Actions::available(report, engine, c.profile.read_only);
        let columns = navigation::open_columns(report, engine);
        let blocked = self.navigation.pending();
        if blocked {
            ui.horizontal(|ui| {
                ui::busy(ui);
                ui.label("Abrindo objeto…");
                if ui.button("Cancelar").clicked() {
                    self.navigation.cancel();
                }
            });
        }
        if selected.is_none() {
            self.actions.clear_selection();
            if self.browser.panel != Panel::Actions || self.actions.pending() == 0 {
                self.browser.panel = Panel::None;
            }
        }
        if !blocked && !busy && report != Report::Health {
            if selected.is_some()
                || self.actions.pending() > 0
                || can_act
                || !columns.is_empty()
                || matches!(report, Report::Tx | Report::Progress | Report::Top)
            {
                let bar = Selection {
                    report,
                    engine,
                    owner,
                    set,
                    row: selected,
                    can_act,
                    masked: self.grid.masked_count() > 0,
                    pending: self.actions.pending(),
                };
                bar.show(ui, &mut self.browser.panel, intent);
            }
            if self.browser.panel != Panel::None {
                let height = (ui.available_height() * 0.52).clamp(90., 240.);
                Frame::new()
                    .fill(p.subtle)
                    .corner_radius(5.)
                    .inner_margin(7.)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ScrollArea::vertical()
                            .id_salt(("selected-panel", report))
                            .max_height(height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| match self.browser.panel {
                                Panel::Details => {
                                    if let Some(row) = selected {
                                        details(
                                            ui,
                                            set,
                                            row,
                                            &self.grid,
                                            report,
                                            &self.source_columns,
                                        );
                                    }
                                }
                                Panel::Actions => {
                                    if let Some(sql) =
                                        self.actions.show(ui, c, report, set, selected, &self.grid)
                                    {
                                        *intent =
                                            Some(if sql.trim_start().starts_with("SELECT ") {
                                                Intent::Script(sql)
                                            } else {
                                                Intent::Prepare(sql)
                                            });
                                    }
                                }
                                Panel::None => {}
                            });
                    });
            }
        }
        if self.grid.report_ready() && (set.rows.is_empty() || self.grid.visible_count() == 0) {
            ui.vertical_centered(|ui| {
                ui.add_space(12.);
                ui.label(theme::icon(Icon::Inbox, 23., p.muted));
                if self.grid.has_report_filter() {
                    ui.weak("Nenhuma linha corresponde ao filtro.");
                    if ui.button("Limpar filtro").clicked() {
                        self.grid.set_report_filter(None, "", false);
                    }
                } else if set.rows.is_empty() {
                    ui.weak("Nenhum registro visível nesta coleta.");
                }
            });
        }
        Some(!busy && !blocked && self.grid.masked_count() == 0)
    }

    fn report_grid(
        &mut self,
        ui: &mut Ui,
        c: &Connection,
        can_open: bool,
        intent: &mut Option<Intent>,
    ) {
        let (Some(set), Some(owner)) = (&self.data, &self.owner) else {
            return;
        };
        let report = self.report;
        let engine = c.profile.engine;
        let open = if can_open {
            navigation::open_columns(report, engine)
        } else {
            &[]
        };
        ui.push_id(report, |ui| {
            self.grid.show_report(ui, set, open, |row, column| {
                if let Some((t, page)) = navigation::target(report, engine, set, row, owner)
                    .and_then(|t| t.for_cell(column))
                {
                    *intent = Some(Intent::Open(t, page));
                    true
                } else {
                    false
                }
            });
        });
        if let Some(data_grid::GridRequest::Export(scope)) = self.grid.take_request() {
            *intent = Some(Intent::Export(scope));
        }
    }
}
struct Selection<'a> {
    report: Report,
    engine: Engine,
    owner: &'a database::SessionContext,
    set: &'a ResultSet,
    row: Option<usize>,
    can_act: bool,
    masked: bool,
    pending: usize,
}
impl Selection<'_> {
    fn show(&self, ui: &mut Ui, panel: &mut Panel, intent: &mut Option<Intent>) {
        let p = palette(ui);
        let report = self.report;
        let engine = self.engine;
        let hint = Actions::hint(report, engine);
        let target = self
            .row
            .filter(|_| !self.masked)
            .and_then(|i| navigation::target(report, engine, self.set, i, self.owner));
        let wide = ui.available_width() >= 610.;
        let very_wide = ui.available_width() >= 745.;
        let caption = if self.pending == 0 {
            "Manutenção".to_owned()
        } else {
            format!("Manutenção ({})", self.pending)
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.;
            ui.set_min_height(28.);
            if self.row.is_none() && self.pending == 0 {
                let text = if self.masked {
                    "Há colunas mascaradas. Remova as máscaras em Exportar para usar os atalhos."
                } else if !navigation::open_columns(report, engine).is_empty() {
                    if self.can_act {
                        "Selecione uma linha para manutenção ou abra o nome com duplo clique."
                    } else {
                        "Duplo clique no nome para abrir o objeto."
                    }
                } else if self.can_act {
                    "Selecione uma linha para acessar as ações."
                } else if report == Report::Top {
                    "Selecione uma consulta para ver o SQL e as métricas."
                } else {
                    "Selecione uma linha para localizar a sessão."
                };
                ui.label(theme::icon(Icon::Info, 13., p.muted));
                ui.add(Label::new(RichText::new(text).size(12.).color(p.muted)).truncate())
                    .on_hover_text(hint);
                return;
            }
            if let Some(t) = target {
                let label = t.label();
                if action(
                    ui,
                    Icon::ExternalLink,
                    if wide { "Abrir objeto" } else { "Abrir" },
                    Kind::Selected,
                )
                .on_hover_text(format!("Abrir {label} no inspetor"))
                .clicked()
                {
                    *intent = Some(Intent::Open(t.clone(), None));
                }
                let pages = t.pages();
                if !pages.is_empty() {
                    let resp = action(ui, Icon::ChevronDown, "", Kind::Plain)
                        .on_hover_text("Abrir em outra seção do inspetor");
                    Popup::menu(&resp).show(|ui| {
                        ui.set_max_width(300.);
                        ui.add(Label::new(RichText::new(&label).strong()).truncate())
                            .on_hover_text(&label);
                        ui.separator();
                        for &page in pages {
                            if ui.button(page).clicked() {
                                *intent = Some(Intent::Open(t.clone(), Some(page)));
                                ui.close();
                            }
                        }
                    });
                }
                if very_wide
                    && pages.contains(&"Dados")
                    && action(ui, Icon::Table2, "Dados", Kind::Plain).clicked()
                {
                    *intent = Some(Intent::Open(t, Some("Dados")));
                }
            }
            if let Some(index) = self.row {
                if !self.masked
                    && let Some(pid) = session_pid(report, engine, self.set, index)
                    && action(ui, Icon::Activity, "Localizar sessão", Kind::Selected)
                        .on_hover_text(
                            "Abrir o monitor e localizar o identificador na coleta atual",
                        )
                        .clicked()
                {
                    *intent = Some(Intent::Sessions(Some(pid)));
                }
                let links = if self.masked {
                    vec![]
                } else {
                    browser::links(report, engine, &self.owner.schema, self.set, index)
                };
                if !links.is_empty() {
                    let resp = action(
                        ui,
                        Icon::Network,
                        if wide { "Relacionados" } else { "Vínculos" },
                        Kind::Plain,
                    )
                    .on_hover_text("Abrir um relatório filtrado pela seleção");
                    Popup::menu(&resp).show(|ui| {
                        ui.set_max_width(300.);
                        ui.weak("Abrir com filtro");
                        for link in links {
                            let button = ui.button(link.name).on_hover_text(format!(
                                "{} · {}",
                                link.report.title(),
                                link.value
                            ));
                            if button.clicked() {
                                *intent = Some(Intent::Visit(link.report, Some(link)));
                                ui.close();
                            }
                        }
                    });
                }
                let name = if report == Report::Top {
                    "Ver consulta"
                } else if wide || !self.can_act {
                    "Detalhes"
                } else {
                    ""
                };
                if toggle(
                    ui,
                    Icon::List,
                    name,
                    "Detalhes da linha",
                    *panel == Panel::Details,
                ) {
                    *panel = if *panel == Panel::Details {
                        Panel::None
                    } else {
                        Panel::Details
                    };
                }
            }
            if self.can_act && toggle(ui, Icon::Wrench, &caption, hint, *panel == Panel::Actions) {
                *panel = if *panel == Panel::Actions {
                    Panel::None
                } else {
                    Panel::Actions
                };
            }
        });
    }
}

fn session_pid(report: Report, engine: Engine, set: &ResultSet, row: usize) -> Option<i32> {
    let col = match (report, engine) {
        (Report::Tx, _)
        | (Report::Progress, Engine::Oracle)
        | (Report::Progress | Report::Wait, Engine::MySql | Engine::SqlServer) => 0,
        (Report::Progress, Engine::PostgreSql) => 1,
        (Report::Slots, Engine::PostgreSql) => 4,
        _ => return None,
    };
    set.rows
        .get(row)?
        .get(col)?
        .as_deref()?
        .parse()
        .ok()
        .filter(|pid| *pid > 0)
}
fn details(
    ui: &mut Ui,
    set: &ResultSet,
    row: usize,
    grid: &data_grid::DataGrid,
    report: Report,
    source: &[String],
) {
    let p = palette(ui);
    let value = |i: usize| {
        if grid.is_masked(i) {
            "••••"
        } else {
            set.rows[row]
                .get(i)
                .and_then(Option::as_deref)
                .unwrap_or("NULL")
        }
    };
    let sql = if report == Report::Top {
        set.columns.iter().position(|n| n == "SQL")
    } else {
        None
    };
    if let Some(i) = sql {
        ui.strong("SQL capturado");
        ui.label(RichText::new(value(i)).monospace());
        ui.weak("O servidor pode mostrar apenas parte do texto. As métricas Δ correspondem ao intervalo entre coletas.");
        ui.separator();
    }
    for (i, name) in set.columns.iter().enumerate() {
        if Some(i) == sql {
            continue;
        }
        ui.horizontal_top(|ui| {
            let width = (ui.available_width() * 0.32).min(188.);
            ui.add_sized(
                [width, 17.],
                Label::new(RichText::new(name).size(12.).color(p.muted))
                    .truncate()
                    .halign(egui::Align::Min),
            )
            .on_hover_text(match source.get(i) {
                Some(raw) if raw != name => format!("{name} · {raw}"),
                _ => name.clone(),
            });
            let text = value(i);
            let end = text.floor_char_boundary(4096.min(text.len()));
            ui.vertical(|ui| {
                ui.add(Label::new(&text[..end]).wrap().selectable(true));
                if end != text.len() {
                    ui.weak("Prévia · abra a célula para ler o valor completo.");
                }
            });
        });
    }
}

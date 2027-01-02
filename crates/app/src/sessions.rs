use database::{SessionAction, SessionActivity, SessionTarget};
use egui::{Align, FontId, Frame, Layout, Panel, RichText, ScrollArea, Ui, vec2};
use theme::{Icon, bold};
use ui::{Kind, action, bar, palette};

#[path = "sessions/grid.rs"]
mod grid;
#[path = "sessions/locks.rs"]
mod locks;
#[path = "sessions/plans.rs"]
mod plans;
#[cfg(test)]
#[path = "sessions/tests.rs"]
mod tests;

pub(crate) enum SessionRequest {
    Refresh,
    OpenSql {
        sql: String,
        database: Option<String>,
        pid: i32,
    },
    Control(SessionTarget, SessionAction),
    Explain(SessionTarget),
    Selection(bool),
}

#[derive(Clone, Copy)]
enum Intent {
    Refresh,
    ToggleIdle,
    CopyRow(bool),
    CopySql,
    OpenSql,
    Explain,
    Control(SessionAction),
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum InspectorPage {
    #[default]
    Sql,
    Plan,
    Details,
}

// PIDs, query text, plans and pending controls are specific to a live server session.
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SessionPreferences {
    show_idle: bool,
    sort: Option<(usize, bool)>,
    page: InspectorPage,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Section {
    #[default]
    Sessions,
    Locks,
    Plans,
}

pub(crate) struct SessionsView {
    rows: Vec<SessionActivity>,
    order: Vec<usize>,
    selected: Option<usize>,
    requested_pid: Option<i32>,
    reveal: bool,
    show_idle: bool,
    sort: Option<(usize, bool)>,
    page: InspectorPage,
    plan: Option<(SessionTarget, String)>,
    confirm: Option<(SessionTarget, SessionAction)>,
    section: Section,
    locks: locks::Locks,
    plans: plans::Plans,
    pub(crate) engine: database::Engine,
    pub(crate) read_only: bool,
    pub(crate) context: String,
    updated: Option<std::time::Instant>,
}

impl Default for SessionsView {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            order: Vec::new(),
            selected: None,
            requested_pid: None,
            reveal: false,
            show_idle: true,
            sort: None,
            page: InspectorPage::Sql,
            plan: None,
            confirm: None,
            section: Section::Sessions,
            locks: locks::Locks::default(),
            plans: plans::Plans::default(),
            engine: database::Engine::default(),
            read_only: false,
            context: String::new(),
            updated: None,
        }
    }
}

fn query(row: &SessionActivity) -> Option<&str> {
    row.query
        .as_deref()
        .filter(|sql| !sql.is_empty() && *sql != "<insufficient privilege>")
}

fn control_label(action: SessionAction) -> &'static str {
    match action {
        SessionAction::CancelQuery => "Cancelar consulta",
        SessionAction::Terminate => "Encerrar sessão",
    }
}

impl SessionsView {
    pub(crate) fn preferences(&self) -> SessionPreferences {
        SessionPreferences {
            show_idle: self.show_idle,
            sort: self.sort,
            page: self.page,
        }
    }

    pub(crate) fn reopen(prefs: SessionPreferences) -> Self {
        Self {
            show_idle: prefs.show_idle,
            sort: prefs.sort,
            page: prefs.page,
            ..Self::default()
        }
    }

    pub(crate) fn clear(&mut self) {
        self.context.clear();
        self.reveal = false;
        self.rows.clear();
        self.order.clear();
        self.selected = None;
        self.requested_pid = None;
        self.confirm = None;
        self.plan = None;
        self.plans = plans::Plans::default();
        self.locks = locks::Locks::default();
        self.section = Section::Sessions;
        self.updated = None;
    }

    pub(crate) fn open_selection(&mut self, context: database::SessionContext, sql: String) {
        self.plans.select(context, sql);
        self.section = Section::Plans;
    }

    pub(crate) fn selection(&self) -> Option<(&database::SessionContext, &str)> {
        self.plans.selection()
    }

    pub(crate) fn selection_plan(&mut self, lines: Vec<String>, measure: bool) {
        self.plans.capture(
            lines.join("\n"),
            self.context.clone(),
            if measure {
                "Medição do editor"
            } else {
                "Estimativa do editor"
            }
            .into(),
        );
        self.section = Section::Plans;
    }

    pub(crate) fn select_pid(&mut self, pid: i32) {
        self.section = Section::Sessions;
        if let Some(index) = self.rows.iter().position(|row| row.pid == pid) {
            if !self.order.contains(&index) {
                self.show_idle = true;
                self.reorder();
            }
            self.selected = Some(index);
            self.requested_pid = None;
            self.reveal = true;
        } else {
            self.selected = None;
            self.requested_pid = Some(pid);
        }
        self.validate_plan();
    }

    pub(crate) fn replace_rows(&mut self, rows: Vec<SessionActivity>) {
        // A confirmation belongs to the exact snapshot it was opened on.
        self.confirm = None;
        let initial = self.rows.is_empty();
        let previous = self.selected.and_then(|i| self.rows.get(i));
        self.selected = previous.and_then(|old| {
            rows.iter().position(|row| {
                row.pid == old.pid
                    && row.backend_start == old.backend_start
                    && row.oracle.as_ref().map(|k| (k.instance, k.serial))
                        == old.oracle.as_ref().map(|k| (k.instance, k.serial))
            })
        });
        self.locks = locks::Locks::build(&rows);
        self.updated = Some(std::time::Instant::now());
        self.rows = rows;
        self.reorder();
        if let Some(pid) = self.requested_pid.take() {
            if self.rows.iter().any(|row| row.pid == pid) {
                self.select_pid(pid);
            }
        } else if initial {
            self.selected = self
                .order
                .iter()
                .copied()
                .find(|&i| !self.rows[i].is_current && query(&self.rows[i]).is_some())
                .or_else(|| self.order.first().copied());
            self.reveal = true;
        }
        if self.section == Section::Locks && !self.selected.is_some_and(|i| self.locks.contains(i))
        {
            self.selected = None;
        }
        self.validate_plan();
    }

    fn reorder(&mut self) {
        self.order.clear();
        self.order
            .extend(self.rows.iter().enumerate().filter_map(|(i, row)| {
                (self.show_idle || row.state.as_deref() != Some("idle")).then_some(i)
            }));
        if let Some((column, descending)) = self.sort {
            self.order.sort_unstable_by(|&a, &b| {
                let a = &self.rows[a];
                let b = &self.rows[b];
                let order = if column == 0 {
                    a.pid.cmp(&b.pid)
                } else {
                    grid::value(a, column)
                        .cmp(&grid::value(b, column))
                        .then(a.pid.cmp(&b.pid))
                };
                if descending { order.reverse() } else { order }
            });
        }
        if self.selected.is_some_and(|i| !self.order.contains(&i)) {
            self.selected = None;
        }
    }

    pub(crate) fn set_plan(&mut self, target: SessionTarget, lines: Vec<String>) {
        if self
            .selected
            .and_then(|i| self.rows[i].plan_target())
            .as_ref()
            == Some(&target)
        {
            let source = target.oracle.as_ref().map_or_else(
                || {
                    if self.engine == database::Engine::SqlServer {
                        format!("Plano compilado em cache · SPID {}", target.pid)
                    } else if self.engine == database::Engine::MySql {
                        format!("Plano em execução · Conexão {}", target.pid)
                    } else {
                        format!("Estimativa do monitor · PID {}", target.pid)
                    }
                },
                |key| {
                    format!(
                        "Cursor · SID {} · SQL_ID {} · child {}",
                        target.pid,
                        key.sql_id.as_deref().unwrap_or("—"),
                        key.child.unwrap_or_default()
                    )
                },
            );
            let text = lines.join("\n");
            self.plans
                .capture(text.clone(), self.context.clone(), source);
            self.section = Section::Plans;
            self.plan = Some((target, text));
        }
    }

    fn validate_plan(&mut self) {
        if let Some((target, _)) = &self.plan
            && self
                .selected
                .and_then(|i| self.rows[i].plan_target())
                .as_ref()
                != Some(target)
        {
            self.plan = None;
        }
    }

    pub(crate) fn show(&mut self, ui: &mut Ui, ready: bool) -> Option<SessionRequest> {
        let mut intent = None;
        let from_plans = self.section == Section::Plans;
        let p = palette(ui);
        bar(ui, 31., 6., p.subtle, |ui| {
            if ui
                .selectable_value(&mut self.section, Section::Sessions, "Sessões")
                .clicked()
            {
                self.reveal = true;
            }
            if ui
                .selectable_value(
                    &mut self.section,
                    Section::Locks,
                    format!("Bloqueios ({})", self.locks.blocked),
                )
                .clicked()
                && !self.selected.is_some_and(|i| self.locks.contains(i))
            {
                self.selected = None;
            }
            ui.selectable_value(&mut self.section, Section::Plans, "Planos");
            if self.read_only {
                ui.weak("Somente leitura");
            }
            if let Some(updated) = self.updated
                && ui.available_width() > 150.
            {
                ui.weak(format!("Leitura há {} s", updated.elapsed().as_secs()));
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_secs(1));
            }
        });
        if self.section == Section::Plans {
            return self.plans.show(ui, ready, self.read_only);
        }
        if ready && from_plans && self.updated.is_none() {
            intent = Some(Intent::Refresh);
        }
        let controls = ready && !self.read_only;
        bar(ui, 35., 6., p.surface, |ui| {
            let compact = ui.available_width() < 640.;
            let narrow = ui.available_width() < 365.;
            let compact_control = ui.available_width() < 800.;
            if command_button(ui, Icon::RefreshCw, "Atualizar", compact, ready) {
                intent = Some(Intent::Refresh);
            }
            if self.section == Section::Sessions
                && ui
                    .checkbox(
                        &mut self.show_idle,
                        if narrow { "Ociosas" } else { "Mostrar ociosas" },
                    )
                    .on_hover_text(
                        "Incluir conexões no estado idle. Transações ociosas continuam visíveis.",
                    )
                    .changed()
            {
                self.reorder();
            }
            ui::spacer(ui);
            let row = self.selected.map(|i| &self.rows[i]);
            if command_button(ui, Icon::Copy, "Copiar linha", true, row.is_some()) {
                intent = Some(Intent::CopyRow(false));
            }
            if command_button(
                ui,
                Icon::FileCode,
                "Abrir SQL",
                compact,
                row.and_then(query).is_some(),
            ) {
                intent = Some(Intent::OpenSql);
            }
            for (control, icon) in [
                (SessionAction::CancelQuery, Icon::Square),
                (SessionAction::Terminate, Icon::Unplug),
            ] {
                let enabled = controls && row.and_then(|r| r.target(control)).is_some();
                let reason = row.and_then(|r| {
                    r.diagnostics.control_unavailable.as_deref().or_else(|| {
                        (control == SessionAction::CancelQuery)
                            .then_some(r.diagnostics.cancel_unavailable.as_deref())
                            .flatten()
                    })
                });
                if ui
                    .add_enabled_ui(enabled, |ui| {
                        action(
                            ui,
                            icon,
                            if compact_control {
                                ""
                            } else {
                                control_label(control)
                            },
                            Kind::Plain,
                        )
                    })
                    .inner
                    .on_hover_text(control_label(control))
                    .on_disabled_hover_text(if self.read_only {
                        "Perfil somente leitura."
                    } else {
                        reason.unwrap_or(control_label(control))
                    })
                    .clicked()
                {
                    intent = Some(Intent::Control(control));
                }
            }
            if ui.available_width() > 85. {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let n = self.order.len();
                    let count = if n != self.rows.len() {
                        format!("{n} de {}", self.rows.len())
                    } else if n == 1 {
                        "1 sessão".into()
                    } else {
                        format!("{n} sessões")
                    };
                    ui.label(RichText::new(count).color(p.muted));
                });
            }
        });
        let height = ui.available_height();
        let max_inspector = (height * 0.72).max(1.);
        let inspector = Panel::bottom(ui.scope_id().with("session-inspector"))
            .frame(Frame::NONE.fill(p.surface))
            .default_size((height * 0.34).clamp(112., 245.))
            .size_range(92.0_f32.min(max_inspector)..=max_inspector)
            .resizable(true);
        self.validate_plan();
        inspector.show(ui, |ui| {
            let row = self.selected.map(|i| &self.rows[i]);
            if let Some(choice) = inspector_view(
                ui,
                row,
                self.engine,
                &mut self.page,
                self.plan.as_ref().map(|(_, s)| s.as_str()),
                ready,
            ) {
                intent = Some(choice);
            }
        });
        if self.section == Section::Locks {
            self.locks
                .show(ui, &self.rows, &mut self.selected, self.engine);
        } else if let Some(choice) = self.grid(ui, controls) {
            intent = Some(choice);
        }
        self.validate_plan();
        let row = self.selected.map(|i| &self.rows[i]);
        match intent {
            Some(Intent::Refresh) if ready => return Some(SessionRequest::Refresh),
            Some(Intent::ToggleIdle) => {
                self.show_idle = !self.show_idle;
                self.reorder();
            }
            Some(Intent::OpenSql) => {
                return row.and_then(|row| {
                    Some(SessionRequest::OpenSql {
                        sql: query(row)?.into(),
                        database: row.database.clone(),
                        pid: row.pid,
                    })
                });
            }
            Some(Intent::Explain) if ready => {
                return row
                    .and_then(SessionActivity::plan_target)
                    .map(SessionRequest::Explain);
            }
            Some(Intent::CopySql) => {
                if let Some(sql) = row.and_then(query) {
                    ui.ctx().copy_text(sql.into());
                }
            }
            Some(Intent::CopyRow(headers)) => {
                if let Some(row) = row {
                    ui.ctx()
                        .copy_text(grid::copy_row(row, headers, self.engine));
                }
            }
            Some(Intent::Control(action)) if controls => {
                self.confirm = row
                    .and_then(|r| r.target(action))
                    .map(|target| (target, action));
            }
            _ => {}
        }
        self.confirmation(ui, controls)
    }

    fn confirmation(&mut self, ui: &Ui, ready: bool) -> Option<SessionRequest> {
        let (target, control) = self.confirm.as_ref()?;
        let control = *control;
        let Some(row) = self
            .rows
            .iter()
            .find(|row| row.pid == target.pid && row.target(control).as_ref() == Some(target))
        else {
            self.confirm = None;
            return None;
        };
        let title = control_label(control);
        let mut accept = false;
        let modal = ui::dialog(
            ui.ctx(),
            ui.scope_id().with("session-confirm"),
            435.,
            |ui| {
                ui.label(RichText::new(format!("{title}?")).font(bold(19.)));
                ui.label(&self.context);
                if let Some(k) = &row.oracle {
                    ui.label(format!(
                        "Instância {}  ·  serial {}  ·  SQL_ID {}",
                        k.instance,
                        k.serial,
                        k.sql_id.as_deref().unwrap_or("—")
                    ));
                }
                if let Some(sql) = query(row) {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&sql[..sql.floor_char_boundary(320)]).monospace(),
                        )
                        .truncate(),
                    );
                }
                ui.label(format!(
                    "{} {}   ·   {}   ·   {}",
                    if row.oracle.is_some() {
                        "SID"
                    } else if self.engine == database::Engine::SqlServer {
                        "SPID"
                    } else if self.engine == database::Engine::MySql {
                        "Conexão"
                    } else {
                        "PID"
                    },
                    row.pid,
                    row.user.as_deref().unwrap_or("—"),
                    row.database.as_deref().unwrap_or("—")
                ));
                ui.label(match control {
                    SessionAction::CancelQuery => {
                        "O servidor receberá um pedido para interromper a consulta em execução."
                    }
                    SessionAction::Terminate => {
                        "O cliente será desconectado e a transação aberta será revertida."
                    }
                });
                ui.separator();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    accept = ui
                        .add_enabled_ui(ready, |ui| action(ui, Icon::Square, title, Kind::Danger))
                        .inner
                        .clicked();
                    if action(ui, Icon::X, "Voltar", Kind::Plain).clicked() {
                        ui.close();
                    }
                });
            },
        );
        if accept {
            return self
                .confirm
                .take()
                .map(|(target, action)| SessionRequest::Control(target, action));
        }
        if modal.should_close() {
            self.confirm = None;
        }
        None
    }
}

fn command_button(ui: &mut Ui, icon: Icon, label: &str, compact: bool, enabled: bool) -> bool {
    ui.add_enabled_ui(enabled, |ui| {
        action(ui, icon, if compact { "" } else { label }, Kind::Plain)
    })
    .inner
    .on_hover_text(label)
    .on_disabled_hover_text(label)
    .clicked()
}

#[derive(Default)]
struct SqlHighlighter;

impl egui::cache::ComputerMut<(database::Engine, &str, bool, &FontId), egui::text::LayoutJob>
    for SqlHighlighter
{
    fn compute(
        &mut self,
        (engine, sql, dark, font): (database::Engine, &str, bool, &FontId),
    ) -> egui::text::LayoutJob {
        sql_editor::highlight_with_font(engine, sql, dark, font.clone())
    }
}

fn inspector_view(
    ui: &mut Ui,
    row: Option<&SessionActivity>,
    engine: database::Engine,
    page: &mut InspectorPage,
    plan: Option<&str>,
    ready: bool,
) -> Option<Intent> {
    let p = palette(ui);
    let oracle = row.is_some_and(|r| r.oracle.is_some());
    let mysql = engine == database::Engine::MySql;
    let mssql = engine == database::Engine::SqlServer;
    let wide = ui.available_width() >= 730.;
    let mut intent = None;
    if wide {
        let width = ui.available_width();
        Panel::right(ui.scope_id().with("session-properties"))
            .resizable(true)
            .frame(Frame::NONE.fill(p.surface))
            .default_size(width * 0.48)
            .size_range(255.0..=width - 230.)
            .show(ui, |ui| {
                bar(ui, 31., 9., p.subtle, |ui| {
                    ui.label(RichText::new("Detalhes da sessão").font(bold(13.)));
                });
                properties(ui, row, engine);
            });
    }
    if wide && *page == InspectorPage::Details {
        *page = InspectorPage::Sql;
    }
    bar(ui, 31., 7., p.subtle, |ui| {
        ui.selectable_value(
            page,
            InspectorPage::Sql,
            if row.is_some_and(|r| r.diagnostics.previous_sql) {
                "Último SQL"
            } else {
                "SQL"
            },
        );
        ui.selectable_value(page, InspectorPage::Plan, "Plano de execução");
        if !wide {
            ui.selectable_value(page, InspectorPage::Details, "Detalhes");
        }
        if *page == InspectorPage::Sql && row.and_then(query).is_some() {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui::tool(ui, Icon::Copy, "Copiar SQL completo") {
                    intent = Some(Intent::CopySql);
                }
            });
        }
    });
    match page {
        InspectorPage::Sql => {
            ScrollArea::vertical()
                .id_salt(("session-sql", row.map(|r| r.pid)))
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    Frame::NONE
                        .inner_margin(8)
                        .show(ui, |ui| match row.and_then(query) {
                            Some(sql) => {
                                let dark = ui.visuals().dark_mode;
                                let font = theme::editor_text_font(ui, 13.);
                                let job = ui.memory_mut(|m| {
                                    m.caches
                                        .cache::<egui::cache::FrameCache<_, SqlHighlighter>>()
                                        .get((engine, sql, dark, &font))
                                        .clone()
                                });
                                ui.add(egui::Label::new(job).wrap().selectable(true));
                            }
                            None => {
                                let message = match row {
                                    None => "Selecione uma sessão para ver o SQL.",
                                    Some(r)
                                        if r.query.as_deref()
                                            == Some("<insufficient privilege>") =>
                                    {
                                        "O servidor restringiu o acesso ao SQL desta sessão."
                                    }
                                    _ => "Sem consulta disponível para esta sessão.",
                                };
                                ui.label(RichText::new(message).color(p.muted));
                            }
                        });
                });
        }
        InspectorPage::Details => properties(ui, row, engine),
        InspectorPage::Plan => {
            let available = row.and_then(SessionActivity::plan_target).is_some();
            bar(ui, 32., 6., p.surface, |ui| {
                if command_button(
                    ui,
                    Icon::ListTree,
                    if oracle {
                        "Consultar plano do cursor"
                    } else if mssql {
                        "Consultar plano em cache"
                    } else if mysql {
                        "Consultar plano em execução"
                    } else {
                        "Gerar plano estimado"
                    },
                    false,
                    ready && available,
                ) {
                    intent = Some(Intent::Explain);
                }
                if let Some(plan) = plan
                    && ui::tool(ui, Icon::Copy, "Copiar plano")
                {
                    ui.ctx().copy_text(plan.into());
                }
            });
            ScrollArea::both().id_salt(("session-plan", row.map(|r| r.pid))).auto_shrink([false; 2]).show(ui, |ui| {
                Frame::NONE.inner_margin(8).show(ui, |ui| {
                    if let Some(plan) = plan {
                        ui.add(egui::Label::new(RichText::new(plan).monospace().size(13.)).extend().selectable(true));
                    } else if available {
                        ui.label(RichText::new(if oracle { "Plano do cursor da consulta atual no Oracle." } else if mysql { "EXPLAIN FOR CONNECTION consulta o plano ativo sem executar o SQL da sessão." } else if mssql {"O plano compilado vem do cache do SQL Server. A consulta da sessão não será executada novamente."} else { "Estimativa do PostgreSQL com os parâmetros do monitor." }).color(p.muted));
                    } else {
                        ui.label(RichText::new(if oracle {"Selecione outra sessão com SQL_ID e cursor filho identificados."} else {"Selecione uma consulta de outra sessão do mesmo usuário e banco de dados."}).color(p.muted));
                    }
                });
            });
        }
    }
    intent
}

fn properties(ui: &mut Ui, row: Option<&SessionActivity>, engine: database::Engine) {
    let mysql = engine == database::Engine::MySql;
    let mssql = engine == database::Engine::SqlServer;
    let p = palette(ui);
    ScrollArea::vertical()
        .id_salt("session-details")
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            Frame::NONE.inner_margin(8).show(ui, |ui| {
                let Some(row) = row else {
                    ui.label(
                        RichText::new("Selecione uma sessão para ver os detalhes.").color(p.muted),
                    );
                    return;
                };
                let pid = row.oracle.as_ref().map_or_else(
                    || row.pid.to_string(),
                    |key| format!("{},{} · instância {}", row.pid, key.serial, key.instance),
                );
                let port = row.client_port.map(|v| v.to_string());
                let blocked_by = locks::blockers(row, engine);
                let tx = locks::elapsed(row.diagnostics.transaction_ms);
                let wait = locks::elapsed(row.diagnostics.wait_ms);
                let oid = row.oracle.as_ref();
                let execution = oid.and_then(|k| k.execution).map(|v| v.to_string());
                let child = oid.and_then(|k| k.child).map(|v| v.to_string());
                type Property<'a> = (&'static str, Option<&'a str>);
                let groups: &[(&str, &[Property<'_>])] = &[
                    (
                        "Geral",
                        &[
                            (
                                if row.oracle.is_some() {
                                    "SID, SERIAL#"
                                } else if mssql {
                                    "SPID"
                                } else if mysql {
                                    "Conexão"
                                } else {
                                    "PID"
                                },
                                Some(&pid),
                            ),
                            (
                                if row.oracle.is_some() {
                                    "Serviço"
                                } else {
                                    "Banco de dados"
                                },
                                row.database.as_deref(),
                            ),
                            ("Estado", row.state.as_deref()),
                            ("Bloqueada por", Some(&blocked_by)),
                            ("Recurso", row.diagnostics.object.as_deref()),
                            ("Duração da espera", Some(&wait)),
                            ("Duração da transação", Some(&tx)),
                            ("Tipo de processo", row.backend_type.as_deref()),
                            (
                                if mssql { "Comando" } else { "Tipo de espera" },
                                row.wait_event_type.as_deref(),
                            ),
                            ("Evento de espera", row.wait_event.as_deref()),
                        ],
                    ),
                    (
                        "Oracle",
                        &[
                            ("Contêiner", row.diagnostics.container.as_deref()),
                            ("SQL_ID", oid.and_then(|k| k.sql_id.as_deref())),
                            ("SQL_EXEC_ID", execution.as_deref()),
                            ("Cursor filho", child.as_deref()),
                        ],
                    ),
                    (
                        "Cliente",
                        &[
                            ("Usuário", row.user.as_deref()),
                            ("Aplicação", row.application.as_deref()),
                            ("Endereço", row.client_addr.as_deref()),
                            ("Nome do host", row.client_hostname.as_deref()),
                            ("Porta", port.as_deref()),
                        ],
                    ),
                    (
                        if mysql {
                            "Performance Schema"
                        } else if mssql {
                            "Identificação e horários"
                        } else {
                            "Horários"
                        },
                        &[
                            (
                                if mysql {
                                    "THREAD_ID"
                                } else if mssql {
                                    "Login e conexão"
                                } else {
                                    "Início da sessão"
                                },
                                row.backend_start.as_deref(),
                            ),
                            ("Início da transação", row.xact_start.as_deref()),
                            (
                                if mysql {
                                    "EVENT_ID"
                                } else if mssql {
                                    "Início e requisição"
                                } else {
                                    "Início da consulta"
                                },
                                row.query_start.as_deref(),
                            ),
                            (
                                if mssql {
                                    "Fim da última requisição"
                                } else {
                                    "Mudança de estado"
                                },
                                row.state_change.as_deref(),
                            ),
                        ],
                    ),
                ];
                for &(group, fields) in groups {
                    if group == "Oracle" && oid.is_none() {
                        continue;
                    }
                    egui::CollapsingHeader::new(RichText::new(group).font(bold(13.)))
                        .default_open(true)
                        .show(ui, |ui| {
                            let key_width = (ui.available_width() * 0.43).min(155.);
                            for &(name, value) in fields {
                                ui.horizontal_top(|ui| {
                                    ui.allocate_ui_with_layout(
                                        vec2(key_width, 0.),
                                        Layout::top_down(Align::Min),
                                        |ui| {
                                            ui.set_min_width(key_width);
                                            ui.label(RichText::new(name).color(p.muted));
                                        },
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            value.filter(|s| !s.is_empty()).unwrap_or("—"),
                                        )
                                        .wrap()
                                        .selectable(true),
                                    );
                                });
                            }
                        });
                }
            });
        });
}

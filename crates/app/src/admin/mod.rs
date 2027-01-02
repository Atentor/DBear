//! Connection-bound administration. Read operations run on a separate, expiring session.
//! Generated statements go to a reviewable editor on the original connection.
mod actions;
mod browser;
mod navigation;
mod reports;
mod safety;
mod sidebar;
mod view;
pub(crate) use actions::{ident, literal};
mod check;
mod compare;
mod jobs;
mod row;
pub(crate) use row::RowReview;
mod ledger;
mod tunnels;
pub(crate) use check::{Check, Expected};
pub(crate) use ledger::Ledger;
pub(crate) use tunnels::Tunnels;
mod operations;
mod samples;
pub(crate) use compare::{Comparison, Snapshot};
#[cfg(test)]
mod tests;

pub(crate) use safety::{NewSession, READ_ONLY};

use super::{App, Command, Connection, Event, Id, Session};
use data_grid::DataGrid;
use database::{Engine, ResultSet, SessionContext, SessionPurpose};
use egui::Ui;
use reports::{Report, ReportView};
use std::time::{Duration, Instant};

struct Reader {
    session: Session,
    owner: SessionContext,

    started: Option<Instant>,

    stage: Stage,
    report: Option<Report>,
    limited: bool,
    partial: bool,
    disconnected: bool,
}

#[derive(PartialEq)]
enum Stage {
    Connect,
    Timeout,
    CheckSettings,
    Load,
    Idle,
}

impl Reader {
    fn open(c: &Connection, ctx: &egui::Context, report: Option<Report>) -> Result<Self, String> {
        let owner = c
            .live
            .as_ref()
            .ok_or("Conecte o perfil para consultar.")?
            .info
            .context
            .clone();
        let ctx = ctx.clone();
        let wake = move || ctx.request_repaint();
        let profile = c.worker_profile();
        let session = if profile.credential_id.is_some() {
            Session::saved(profile, SessionPurpose::Editor, wake)
        } else {
            Session::open(profile, c.utility_password()?, wake, SessionPurpose::Editor)
        };
        Ok(Self {
            session,
            owner,
            started: Some(Instant::now()),
            stage: Stage::Connect,
            report,
            limited: false,
            partial: false,
            disconnected: false,
        })
    }
    fn submit(&mut self, sql: &str) -> Result<(), String> {
        self.session
            .send(Command::Execute(sql.into()))
            .inspect_err(|_| {
                // An idle worker can lose its channel before we see its final event.
                self.disconnected = matches!(self.session.try_recv(), Some(Event::Disconnected(_)));
            })
    }
    fn send(&mut self, sql: &str) -> Result<(), String> {
        let sql = if self.limited && self.session.engine == Engine::MySql {
            dbear_mysql::admin::HEALTH_LIMITED
        } else if self.limited && self.session.engine == Engine::SqlServer {
            dbear_mssql::admin::HEALTH_LIMITED
        } else {
            sql
        };
        self.started = Some(Instant::now());
        self.stage = Stage::Load;
        self.submit(sql)
    }
    fn poll(&mut self, sql: &str, ctx: &egui::Context) -> Result<Option<ResultSet>, String> {
        let Some(start) = self.started else {
            return Ok(None);
        };
        if start.elapsed() > Duration::from_secs(30) {
            self.session.cancel();
            return Err("Tempo de coleta excedido. A sessão auxiliar foi liberada.".into());
        }
        ctx.request_repaint_after(Duration::from_secs(30).saturating_sub(start.elapsed()));
        while let Some(event) = self.session.try_recv() {
            match event {
                Event::Connected(info) if self.stage == Stage::Connect => {
                    if info.context.workspace() != self.owner.workspace() {
                        return Err("O destino do monitor mudou.".into());
                    }

                    if self.report == Some(Report::Settings)
                        && self.session.engine == Engine::PostgreSql
                    {
                        self.stage = Stage::CheckSettings;
                        self.submit("SELECT CASE WHEN pg_catalog.has_function_privilege('pg_catalog.pg_show_all_file_settings()','EXECUTE') THEN 1 ELSE 0 END")?;
                    } else if self.session.engine == Engine::PostgreSql
                        && !matches!(self.report, Some(Report::Settings | Report::Inventory))
                    {
                        self.stage = Stage::Timeout;
                        self.submit(
                            "SET statement_timeout='15s'; SET default_transaction_read_only=on",
                        )?;
                    } else {
                        self.send(sql)?;
                    }
                }
                Event::Finished(result) if self.stage == Stage::CheckSettings => {
                    self.limited = result
                        .sets
                        .first()
                        .and_then(|s| s.rows.first()?.first()?.as_deref())
                        != Some("1");
                    self.send(if self.limited {
                        restgo_postgres::admin::SETTINGS_LIMITED
                    } else {
                        sql
                    })?;
                }
                Event::Finished(_) if self.stage == Stage::Timeout => self.send(sql)?,
                Event::Finished(mut result) if self.stage == Stage::Load => {
                    self.started = None;
                    self.stage = Stage::Idle;

                    self.partial = result.truncated || result.cursor.is_some();
                    if result.sets.len() != 1 {
                        return Err(
                            "Resposta parcial do servidor. Restrinja o escopo da coleta.".into(),
                        );
                    }
                    return Ok(result.sets.pop());
                }
                Event::Disconnected(e) => {
                    self.disconnected = self.stage != Stage::Connect;
                    return Err(e);
                }
                Event::Error(e)
                    if self.stage == Stage::Load
                        && self.session.engine == Engine::MySql
                        && self.report == Some(Report::Health)
                        && !self.limited
                        && ["MySQL 1044 ", "MySQL 1142 ", "MySQL 1146 "]
                            .iter()
                            .any(|code| e.contains(code)) =>
                {
                    self.limited = true;
                    self.send(dbear_mysql::admin::HEALTH_LIMITED)?;
                }
                Event::Error(e)
                    if self.stage == Stage::Load
                        && self.session.engine == Engine::SqlServer
                        && self.report == Some(Report::Health)
                        && dbear_mssql::admin::permission_limited(&e)
                        && !self.limited =>
                {
                    self.limited = true;
                    self.send(dbear_mssql::admin::HEALTH_LIMITED)?;
                }
                Event::Error(e) => return Err(e),
                _ => return Err("Resposta inesperada da sessão auxiliar.".into()),
            }
        }
        Ok(None)
    }
}

#[derive(Default)]
pub(crate) struct Center {
    report: Report,
    owner: Option<SessionContext>,
    previous_workspace: Option<database::WorkspaceContext>,
    reader: Option<Reader>,
    sql: String,
    pub(super) grid: DataGrid,
    pub(super) data: Option<ResultSet>,
    source_columns: Vec<String>,
    samples: samples::Samples,
    operations: operations::Operations,
    jobs: jobs::Calendar,
    actions: actions::Actions,
    navigation: navigation::Navigation,
    browser: browser::Browser,

    error: Option<String>,
    refresh: bool,
    // Only explicit requests may finish across a simultaneous primary loss.
    resume_requested: bool,
    retrying: bool,
    every: u64,
    pub(super) updated: Option<Instant>,
    elapsed: Duration,
    started: Option<Instant>,
    authorized: bool,
    partial: bool,
    namespace: Option<String>,
}

impl Center {
    pub(crate) fn report(&self) -> Report {
        self.report
    }

    pub(crate) fn reopen(report: Report) -> Self {
        Self {
            report,
            ..Default::default()
        }
    }

    pub(crate) fn request(&mut self) {
        self.navigation.cancel();
        self.refresh = true;
        self.resume_requested = true;
        self.error = None;
    }
    pub(crate) fn has_reader(&self) -> bool {
        self.reader.is_some()
    }
    pub(crate) fn grid_has_focus(&self, ctx: &egui::Context) -> bool {
        self.grid.has_focus(ctx)
    }
    pub(super) fn can_export(&self) -> bool {
        self.data.is_some()
            && self.updated.is_some()
            && self.error.is_none()
            && !self.report.restricted()
            && !self.busy()
            && !self.refresh
            && self.grid.report_ready()
    }
    fn busy(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| r.started.is_some())
    }
    fn stop(&mut self) {
        if let Some(reader) = self.reader.take()
            && reader.started.is_some()
        {
            reader.session.cancel()
        }
        self.every = 0;
        self.refresh = false;
        self.resume_requested = false;
        self.retrying = false;
        self.started = None;
    }
    fn detach(&mut self) {
        let Some(owner) = self.owner.take() else {
            return;
        };
        self.stop();
        self.navigation.cancel();
        // Keep only presentation state. Selection, rows, privileges and queued
        // statements may never move to another physical database session.
        let mut grid = std::mem::take(&mut self.grid);
        grid.refresh_same_columns();
        *self = Self {
            previous_workspace: Some(owner.workspace().clone()),
            report: self.report,
            source_columns: std::mem::take(&mut self.source_columns),
            grid,
            ..Default::default()
        };
    }
    fn change(&mut self, next: Report) {
        self.navigation.cancel();
        self.stop();
        if self.report != next || next.restricted() {
            self.authorized = false;
        }
        self.report = next;
        self.partial = false;
        self.browser.reset();
        if !matches!(next, Report::Jobs | Report::Runs) {
            self.jobs = Default::default();
        }
        self.grid = Default::default();
        self.data = None;
        self.source_columns.clear();
        self.updated = None;
        self.actions = Default::default();
        self.error = None;
        self.sql.clear();
        self.refresh = !next.restricted();
        self.resume_requested = self.refresh;
    }
    fn poll(&mut self, c: &Connection, active: bool, ctx: &egui::Context) -> Result<(), String> {
        let Some(live) = &c.live else {
            self.detach();
            return Ok(());
        };
        if self
            .owner
            .as_ref()
            .is_some_and(|origin| !origin.same_session(&live.info.context))
        {
            self.detach();
        }
        if self
            .previous_workspace
            .take()
            .is_some_and(|old| &old != live.info.context.workspace())
        {
            *self = Self::default();
            return Err("O destino da conexão mudou. Selecione o relatório novamente.".into());
        }
        self.owner = Some(live.info.context.clone());
        let result = self.collect(c, active, ctx);
        // Only the built-in reports are repeatable. In particular the Readers
        // used to validate generated changes and row reviews are not retried.
        if result.is_err()
            && active
            && !self.retrying
            && (!self.report.restricted() || self.authorized)
            && self.reader.as_ref().is_some_and(|reader| {
                reader.disconnected
                    && reader.report == Some(self.report)
                    && reader.owner.same_session(&live.info.context)
            })
        {
            self.reader = None;
            self.retrying = true;
            self.refresh = true;
            ctx.request_repaint();
            return Ok(());
        }
        result
    }
    fn collect(&mut self, c: &Connection, active: bool, ctx: &egui::Context) -> Result<(), String> {
        if active
            && self.every > 0
            && !self.busy()
            && let Some(last) = self.updated
        {
            let wait = Duration::from_secs(self.every).saturating_sub(last.elapsed());
            if wait.is_zero() {
                self.refresh = true;
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        if active && self.refresh && !self.busy() {
            self.refresh = false;
            if self.report.restricted() && !self.authorized {
                return Err("Confirme a autorização para este recurso antes de consultar.".into());
            }
            let ns = if c.profile.engine == Engine::SqlServer {
                c.live.as_ref().map(|l| l.info.context.schema.as_str())
            } else {
                self.namespace.as_deref()
            };
            self.sql = self.report.sql(c.profile.engine, ns)?;
            self.started = Some(Instant::now());
            if let Some(reader) = self.reader.as_mut() {
                reader.send(&self.sql)?;
            } else {
                self.reader = Some(Reader::open(c, ctx, Some(self.report))?);
            }
        }
        if let Some(r) = self.reader.as_mut() {
            if let Some(mut set) = r.poll(&self.sql, ctx)? {
                if self.report == Report::Top
                    && c.profile.engine == Engine::PostgreSql
                    && self.namespace.is_none()
                {
                    self.namespace = set.rows.first().and_then(|row| row.first()?.clone());
                    if self.namespace.is_none() {
                        return Err("pg_stat_statements indisponível neste banco. Consulte a atividade no painel Sessões.".into());
                    }
                    self.refresh = true;
                    ctx.request_repaint();
                    return Ok(());
                }
                self.elapsed = self.started.take().map_or(Duration::ZERO, |t| t.elapsed());
                self.resume_requested = false;
                self.retrying = false;
                self.updated = Some(Instant::now());
                self.partial = r.partial
                    || set.rows.len() >= 950
                    || matches!(
                        self.report,
                        Report::Top
                            | Report::Runs
                            | Report::Audit
                            | Report::Ash
                            | Report::Awr
                            | Report::Addm
                            | Report::SqlMonitor
                    );
                if r.limited && c.profile.engine == Engine::MySql {
                    self.sql = dbear_mysql::admin::HEALTH_LIMITED.to_owned();
                    samples::Samples::mysql_limited(&mut set);
                } else if r.limited && c.profile.engine == Engine::SqlServer {
                    self.sql = dbear_mssql::admin::HEALTH_LIMITED.to_owned();
                } else if r.limited {
                    self.sql = restgo_postgres::admin::SETTINGS_LIMITED.to_owned();
                }
                self.samples.update(self.report, &mut set);
                if matches!(self.report, Report::Jobs | Report::Runs) {
                    self.jobs
                        .collect(self.report, c.profile.engine, &set, self.partial);
                }
                if self.report == Report::Health {
                    samples::Samples::details(&mut set, c.profile.engine);
                }
                if self.source_columns == set.columns {
                    self.grid.refresh_same_columns();
                } else {
                    self.grid = DataGrid::default();
                }
                self.source_columns.clone_from(&set.columns);
                reports::label_columns(self.report, &mut set.columns);
                self.actions.clear_selection();
                self.browser.panel = browser::Panel::None;
                self.browser.apply(self.report, &set, &mut self.grid);
                self.data = Some(set);
                self.error = None;
            }
            if (!active || self.every == 0) && r.started.is_none() {
                self.reader = None;
            }
        }
        Ok(())
    }
}

enum Intent {
    Sessions(Option<i32>),
    Script(String),
    Prepare(String),
    Open(navigation::Target, Option<&'static str>),
    Backup(bool),
    Compare,
    Export(data_grid::CsvScope),
    Visit(Report, Option<browser::Link>),
}

impl App {
    pub(crate) fn refresh_admin(&mut self) {
        let Some(id) = self.tab().and_then(|tab| tab.connection) else {
            return;
        };
        let Some(c) = self.connection(Some(id)) else {
            return;
        };
        let offline = c.live.is_none();
        let current = c.live.as_ref().map(|l| l.info.context.clone());
        let Some(center) = self.tab_mut().and_then(|tab| tab.admin.as_mut()) else {
            return;
        };
        if center
            .owner
            .as_ref()
            .is_some_and(|owner| current.as_ref().is_none_or(|ctx| !owner.same_session(ctx)))
        {
            center.detach();
        }
        if !center.report.restricted() || center.authorized {
            center.request();
        }
        if offline {
            center.resume_requested = false;
            self.connect(id);
        }
        self.ctx.request_repaint();
    }
    pub(crate) fn open_admin(&mut self, id: Id) {
        let Some(c) = self.connection(Some(id)) else {
            return;
        };
        let offline = c.live.is_none();
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.connection == Some(id) && t.admin.is_some())
        {
            self.activate(Some(tab.id));
        } else {
            let title = format!("Central DBA · {}", c.profile.name);
            self.add_tab(title, String::new(), Some(id), None);
            self.tab_mut().unwrap().admin = Some(Box::new(Center {
                refresh: true,
                resume_requested: !offline,
                ..Default::default()
            }));
        }
        if offline {
            self.refresh_admin();
        }
    }
    pub(crate) fn poll_admin(&mut self) {
        self.poll_admin_navigation();
        let mut reconnect = None;
        for tab in &mut self.tabs {
            let Some(center) = tab.admin.as_mut() else {
                continue;
            };
            let Some(c) = self
                .connections
                .iter()
                .find(|c| Some(c.id) == tab.connection)
            else {
                continue;
            };
            // Freeze the filtered result while the user chooses columns, format and scope.
            let exporting =
                matches!(&self.dialog, Some(super::Dialog::Export(e)) if e.for_tab(tab.id));
            let active = !exporting && Some(tab.id) == self.active;
            if active
                && c.live.is_none()
                && c.can_resume()
                && center.resume_requested
                && !center.report.restricted()
            {
                // The primary may have expired after we dispatched the report
                // on its auxiliary reader in the previous frame.
                center.detach();
                center.refresh = true;
                center.resume_requested = false;
                reconnect = Some(c.id);
            } else if c.live.is_none()
                && c.connecting.is_none()
                && !matches!(&self.dialog, Some(super::Dialog::Login(login)) if login.existing == Some(c.id))
            {
                // A cancelled login must not leave an implicit request for later.
                center.refresh = false;
                center.resume_requested = false;
            }
            if let Err(error) = center.poll(c, active, &self.ctx) {
                center.stop();
                center.error = Some(
                    if center.report == Report::Audit && c.profile.engine == Engine::Oracle {
                        format!(
                            "Confira a disponibilidade da auditoria unificada e a permissão AUDIT_VIEWER. {error}"
                        )
                    } else if matches!(center.report, Report::Jobs | Report::Runs)
                        && c.profile.engine == Engine::PostgreSql
                    {
                        format!("Verifique a extensão pg_cron e a permissão de leitura. {error}")
                    } else if c.profile.engine == Engine::SqlServer {
                        match center.report {
                            Report::Jobs | Report::Runs | Report::Backups => format!(
                                "Confira o acesso ao msdb e a disponibilidade do histórico. {error}"
                            ),
                            Report::Top
                            | Report::Tx
                            | Report::Wait
                            | Report::Progress
                            | Report::Indexes
                            | Report::Replica
                            | Report::Audit => format!(
                                "Confira as permissões de leitura das DMVs nesta versão do SQL Server. {error}"
                            ),
                            _ => error,
                        }
                    } else if c.profile.engine == Engine::MySql
                        && matches!(
                            center.report,
                            Report::Health
                                | Report::Wait
                                | Report::Top
                                | Report::Settings
                                | Report::Progress
                                | Report::Spfile
                                | Report::Replica
                                | Report::Audit
                        )
                    {
                        format!(
                            "Confira a instrumentação e o acesso às tabelas do Performance Schema. {error}"
                        )
                    } else {
                        error
                    },
                );
                center.namespace = None;
            }
        }
        if let Some(id) = reconnect {
            self.connect(id);
        }
    }
    pub(crate) fn admin_workspace(&mut self, ui: &mut Ui) {
        let Some(tab) = self.tabs.iter_mut().find(|t| Some(t.id) == self.active) else {
            return;
        };
        let Some(c) = self
            .connections
            .iter()
            .find(|c| Some(c.id) == tab.connection)
        else {
            return;
        };
        let id = c.id;
        let center = tab.admin.as_mut().unwrap();
        let Some(live) = &c.live else {
            if c.connecting.is_some() {
                ui::busy(ui);
            } else if ui.button("Conectar e atualizar").clicked() {
                self.refresh_admin();
            }
            return;
        };
        if center
            .owner
            .as_ref()
            .is_none_or(|owner| !owner.same_session(&live.info.context))
        {
            // Main login events can arrive after poll_admin in this frame.
            ui.ctx().request_repaint();
            return;
        }
        let intent = ui
            .push_id(("db-admin", tab.id), |ui| center.show(ui, c))
            .inner;
        let expected = if matches!(intent, Some(Intent::Prepare(_))) {
            Expected::from_center(center)
        } else {
            None
        };
        match intent {
            Some(Intent::Sessions(pid)) => self.open_sessions(Some(id), pid),
            Some(Intent::Open(target, page)) => self.navigate_admin(id, target, page),
            Some(Intent::Backup(restore)) => self.open_backup(id, restore),
            Some(Intent::Compare) => self.start_comparison(),
            Some(Intent::Export(scope)) => self.begin_export(scope),
            Some(Intent::Visit(report, link)) => center.visit(report, link),
            Some(Intent::Script(sql) | Intent::Prepare(sql)) => {
                let title = center.report.title().to_string();
                self.new_tab(Some(title), sql, Some(id));
                let tab = self.tab_mut().unwrap();
                tab.mark_generated();
                tab.expected = expected;
            }
            None => {}
        }
    }
}

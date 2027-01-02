use crate::model::{App, ChooseAction, Id, Live, Tab};
use crate::provider::Session;
use crate::sessions::{SessionPreferences, SessionRequest, SessionsView};
use database::{Command, Event, SessionAction, SessionTarget};
use egui::Ui;
use std::time::Instant;
use theme::Icon;

enum Pending {
    Connect,
    List,
    Control(SessionAction, i32),
    Explain(SessionTarget),
    Selection(bool),
}

#[cfg(test)]
#[test]
fn only_pending_controls_are_kept_when_the_monitor_loses_a_reply() {
    use crate::model::admin::Ledger;
    let monitor = SessionMonitor {
        identity: Some(database::WorkspaceContext::default().into()),
        ..Default::default()
    };
    let mut ledger = Ledger::default();
    monitor.log_control(
        &mut ledger,
        Some(&Pending::List),
        settings::OperationResult::Unknown,
    );
    assert_eq!(ledger.pending(), 0);
    monitor.log_control(
        &mut ledger,
        Some(&Pending::Control(SessionAction::Terminate, 27)),
        settings::OperationResult::Unknown,
    );
    assert_eq!(ledger.pending(), 1);
    assert_eq!(
        ledger.snapshot().records[0].operation,
        settings::OperationKind::Terminate(27)
    );
}

#[derive(Default)]
pub(crate) struct SessionMonitor {
    view: SessionsView,
    worker: Option<Session>,
    origin: Option<database::SessionContext>,
    identity: Option<database::SessionContext>,
    pending: Option<Pending>,
    error: Option<String>,
    requested: bool,
    resume_requested: bool,
    retrying: bool,
}

impl SessionMonitor {
    pub(crate) fn has_reader(&self) -> bool {
        self.worker.is_some()
    }

    pub(crate) fn preferences(&self) -> SessionPreferences {
        self.view.preferences()
    }

    pub(crate) fn reopen(prefs: SessionPreferences) -> Box<Self> {
        Box::new(Self {
            view: SessionsView::reopen(prefs),
            requested: true,
            ..Self::default()
        })
    }

    fn send(&mut self, command: Command, pending: Pending) {
        if self.pending.is_some() {
            return;
        }
        if let Some(worker) = &self.worker {
            match worker.send(command) {
                Ok(()) => self.pending = Some(pending),
                Err(_)
                    if matches!(pending, Pending::List)
                        && matches!(worker.try_recv(), Some(Event::Disconnected(_))) =>
                {
                    self.disconnected(Some(&pending), "A sessão do monitor foi encerrada.".into());
                }
                Err(error) => {
                    self.resume_requested = false;
                    self.error = Some(error);
                }
            }
        }
    }

    fn refresh(&mut self) {
        self.send(Command::ListSessions, Pending::List);
    }

    fn disconnected(&mut self, pending: Option<&Pending>, error: String) {
        let retry = matches!(pending, Some(Pending::List))
            && self.identity.is_some()
            && !self.retrying
            && self.error.is_none();
        self.identity = None;
        self.worker = None;
        self.pending = None;
        self.view.clear();
        self.requested = retry;
        self.retrying = retry;
        if !retry {
            self.resume_requested = false;
            self.error = Some(if matches!(pending, Some(Pending::Control(..))) {
                format!("{error} Confira o estado da sessão antes de repetir a ação.")
            } else {
                error
            });
        }
    }

    fn check_origin(
        &mut self,
        context: Option<&database::SessionContext>,
        ledger: &mut crate::model::admin::Ledger,
    ) {
        if self
            .origin
            .as_ref()
            .is_none_or(|owner| context.is_some_and(|ctx| owner.same_session(ctx)))
        {
            return;
        }
        let pending = self.pending.take();
        self.log_control(ledger, pending.as_ref(), settings::OperationResult::Unknown);
        let uncertain = matches!(pending, Some(Pending::Control(..)));
        self.origin = None;
        self.worker = None;
        self.identity = None;
        self.requested = false;
        self.resume_requested = false;
        self.retrying = false;
        self.view.clear();
        if uncertain {
            self.error = Some("O perfil foi desconectado durante a operação. Confira o estado da sessão antes de repetir a ação.".into());
        }
    }

    fn log_control(
        &self,
        ledger: &mut crate::model::admin::Ledger,
        pending: Option<&Pending>,
        state: settings::OperationResult,
    ) {
        if let Some(Pending::Control(action, pid)) = pending
            && let Some(identity) = &self.identity
        {
            let kind = match action {
                SessionAction::CancelQuery => settings::OperationKind::Cancel(*pid),
                SessionAction::Terminate => settings::OperationKind::Terminate(*pid),
            };
            ledger.record(identity, None, kind, state);
        }
    }

    fn poll(
        &mut self,
        mut live: Option<&mut Live>,
        ledger: &mut crate::model::admin::Ledger,
    ) -> Option<String> {
        let mut confirmation = None;
        self.check_origin(live.as_deref().map(|l| &l.info.context), ledger);
        while let Some(event) = self.worker.as_ref().and_then(Session::try_recv) {
            let pending = self.pending.take();
            match event {
                Event::Connected(info) => {
                    if self
                        .origin
                        .as_ref()
                        .is_none_or(|owner| owner.workspace() != info.context.workspace())
                    {
                        self.disconnected(
                            None,
                            "O destino do monitor mudou. Atualize o perfil.".into(),
                        );
                        break;
                    }
                    self.identity = Some(info.context.clone());
                    self.view.engine = info.engine;
                    self.view.context = format!(
                        "{}@{}:{}  ·  {}  ·  {}{}",
                        info.user,
                        info.host,
                        info.port,
                        info.database,
                        info.schema,
                        info.container
                            .as_deref()
                            .map(|s| format!("  ·  {s}"))
                            .unwrap_or_default()
                    );
                    if self.view.selection().is_none() {
                        self.refresh();
                    }
                }
                Event::Sessions(rows) => {
                    self.resume_requested = false;
                    self.retrying = false;
                    if let Some(live) = live.as_deref_mut() {
                        let items = rows
                            .iter()
                            .filter(|row| {
                                row.database.as_deref().is_some_and(|name| {
                                    match live.session.engine {
                                        database::Engine::Oracle => {
                                            name.eq_ignore_ascii_case(&live.info.database)
                                        }
                                        database::Engine::PostgreSql
                                        | database::Engine::SqlServer
                                        | database::Engine::MySql => name == live.info.database,
                                    }
                                })
                            })
                            .map(|row| {
                                format!(
                                    "{} · {} · {}",
                                    row.pid,
                                    row.user.as_deref().unwrap_or(""),
                                    row.state.as_deref().unwrap_or("—")
                                )
                            })
                            .collect();
                        live.catalog.sections.insert("Sessões".into(), items);
                    }
                    self.view.replace_rows(rows);
                }
                Event::SessionControlled => {
                    self.log_control(
                        ledger,
                        pending.as_ref(),
                        settings::OperationResult::Acknowledged,
                    );
                    if let Some(Pending::Control(action, pid)) = pending {
                        confirmation = Some(match action {
                            SessionAction::CancelQuery => {
                                format!("Cancelamento solicitado para a sessão {pid}.")
                            }
                            SessionAction::Terminate => {
                                format!("Encerramento solicitado para a sessão {pid}.")
                            }
                        });
                    }
                    self.refresh();
                }
                Event::SessionPlan(lines) => {
                    if let Some(Pending::Explain(target)) = pending {
                        self.view.set_plan(target, lines);
                    } else if let Some(Pending::Selection(measure)) = pending {
                        self.view.selection_plan(lines, measure);
                    }
                }
                Event::Error(error) if matches!(pending, Some(Pending::Connect)) => {
                    self.disconnected(pending.as_ref(), error);
                }
                Event::Error(error) => {
                    self.resume_requested = false;
                    self.log_control(ledger, pending.as_ref(), settings::OperationResult::Error);
                    self.error = Some(error);
                    if matches!(pending, Some(Pending::Control(..))) {
                        self.refresh();
                    }
                }
                Event::Disconnected(error) => {
                    self.log_control(ledger, pending.as_ref(), settings::OperationResult::Unknown);
                    self.disconnected(pending.as_ref(), error);
                }
                _ => unreachable!("unexpected response on the monitor connection"),
            }
        }
        confirmation
    }

    fn show(&mut self, ui: &mut Ui, online: bool, connecting: bool) -> Option<SessionRequest> {
        let status = match self.pending {
            Some(Pending::Connect) if self.retrying => Some("Reconectando o monitor…"),
            Some(Pending::Connect) => Some("Conectando o monitor…"),
            Some(Pending::List) => Some("Atualizando sessões…"),
            Some(Pending::Control(..)) => Some("Aguardando resposta do servidor…"),
            Some(Pending::Explain(_) | Pending::Selection(false)) => {
                Some("Buscando plano de execução…")
            }
            Some(Pending::Selection(true)) => {
                Some("Executando e medindo o SELECT na sessão auxiliar…")
            }
            None if connecting => Some("Conectando ao perfil…"),
            None if online && self.worker.is_none() => Some("Atualize para consultar as sessões."),
            _ => None,
        };
        let mut retry = false;
        if let Some(message) = self
            .error
            .as_deref()
            .or(status)
            .or_else(|| (!online).then_some("Perfil desconectado."))
        {
            let p = ui::palette(ui);
            ui::bar(ui, 34., 8., p.subtle, |ui| {
                if self.worker.is_none() && !connecting {
                    retry = ui::action(
                        ui,
                        Icon::Plug,
                        if online {
                            "Reconectar monitor"
                        } else {
                            "Conectar"
                        },
                        ui::Kind::Plain,
                    )
                    .clicked();
                } else if status.is_some() {
                    ui::busy(ui);
                    if matches!(self.pending, Some(Pending::Selection(_)))
                        && ui.button("Cancelar").clicked()
                        && let Some(worker) = &self.worker
                    {
                        worker.cancel();
                    }
                }
                let color = if self.error.is_some() {
                    p.danger
                } else {
                    p.muted
                };
                ui.add(egui::Label::new(egui::RichText::new(message).color(color)).truncate())
                    .on_hover_text(message);
            });
        }
        let request = self.view.show(
            ui,
            online && self.worker.is_some() && self.pending.is_none(),
        );
        if retry {
            Some(SessionRequest::Refresh)
        } else {
            request
        }
    }
}

impl Tab {
    pub(crate) fn running_session_action(&self) -> bool {
        self.sessions.as_ref().is_some_and(|s| {
            matches!(
                s.pending,
                Some(Pending::Control(..) | Pending::Selection(true))
            )
        })
    }

    pub(crate) fn controlling_session(&self) -> bool {
        self.sessions
            .as_ref()
            .is_some_and(|s| matches!(s.pending, Some(Pending::Control(..))))
    }
}

impl App {
    pub(crate) fn explain_selection(&mut self) {
        let Some(tab) = self.tab().filter(|t| t.sql_tab()) else {
            return;
        };
        let Some(conn) = self.connection(tab.connection) else {
            return;
        };
        let Some(live) = &conn.live else {
            self.notice = Some("Conecte o perfil da consulta para estimar o plano.".into());
            return;
        };
        let id = conn.id;
        let context = live.info.context.clone();
        let sql = tab.editor.current_sql();
        if sql.is_empty() {
            self.notice =
                Some("Selecione um SELECT ou posicione o cursor sobre a consulta.".into());
            return;
        }
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.connection == Some(id) && t.sessions.is_some())
        {
            if tab.sessions.as_ref().is_some_and(|s| s.pending.is_some()) {
                self.notice = Some("Aguarde a operação em andamento no monitor.".into());
                return;
            }
            self.activate(Some(tab.id));
            if self
                .tab()
                .and_then(|t| t.sessions.as_ref())
                .is_some_and(|m| m.worker.is_none())
            {
                self.refresh_sessions();
            }
        } else {
            self.open_sessions(Some(id), None);
        }
        if let Some(monitor) = self.tab_mut().and_then(|t| t.sessions.as_mut()) {
            monitor.resume_requested = false;
            monitor.view.open_selection(context, sql);
            monitor.error = None;
        }
    }

    pub(crate) fn open_sessions(&mut self, profile: Option<Id>, pid: Option<i32>) {
        if profile.is_none() && !self.connections.is_empty() {
            self.choose(ChooseAction::Sessions);
            return;
        }
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|tab| tab.sessions.is_some() && tab.connection == profile)
        {
            self.activate(Some(tab.id));
        } else {
            let name = self.connection(profile).map_or_else(
                || "Sessões".into(),
                |c| format!("Sessões · {}", c.profile.name),
            );
            self.add_tab(name, String::new(), profile, None);
            self.tab_mut().unwrap().sessions = Some(Box::default());
        }
        if let Some(pid) = pid {
            self.tab_mut()
                .unwrap()
                .sessions
                .as_mut()
                .unwrap()
                .view
                .select_pid(pid);
        }
        self.refresh_sessions();
    }

    pub(crate) fn refresh_sessions(&mut self) {
        let Some(tab) = self.tabs.iter_mut().find(|t| Some(t.id) == self.active) else {
            return;
        };
        let Some(monitor) = tab.sessions.as_mut() else {
            return;
        };
        let principal = self
            .connections
            .iter()
            .find(|c| Some(c.id) == tab.connection)
            .and_then(|c| c.live.as_ref());
        monitor.check_origin(principal.map(|live| &live.info.context), &mut self.ledger);
        if monitor.pending.is_some() {
            return;
        }
        monitor.error = None;
        monitor.retrying = false;
        monitor.resume_requested = principal.is_some();
        if monitor.worker.is_some() {
            monitor.refresh();
        } else if let Some(profile) = tab.connection {
            monitor.origin = principal.map(|live| live.info.context.clone());
            monitor.requested = true;
            if principal.is_none() {
                self.connect(profile);
            }
        } else {
            self.choose(ChooseAction::Sessions);
        }
        self.ctx.request_repaint();
    }

    pub(crate) fn poll_session_monitors(&mut self) {
        let mut reconnect = None;
        for tab in &mut self.tabs {
            let Some(monitor) = &mut tab.sessions else {
                continue;
            };
            let mut conn = self
                .connections
                .iter_mut()
                .find(|c| Some(c.id) == tab.connection);
            if let Some(c) = conn.as_deref()
                && Some(tab.id) == self.active
                && c.live.is_none()
                && c.can_resume()
                && monitor.resume_requested
                && matches!(
                    monitor.pending,
                    None | Some(Pending::Connect | Pending::List)
                )
                && monitor.view.selection().is_none()
            {
                monitor.check_origin(None, &mut self.ledger);
                monitor.requested = true;
                monitor.resume_requested = false;
                reconnect = Some(c.id);
                continue;
            }
            if let Some(message) = monitor.poll(
                conn.as_deref_mut().and_then(|c| c.live.as_mut()),
                &mut self.ledger,
            ) {
                self.confirmation = Some((message, Instant::now()));
            }
            let Some(conn) = conn else {
                continue;
            };
            let Some(live) = &conn.live else {
                if conn.connecting.is_none()
                    && !matches!(&self.dialog, Some(crate::model::Dialog::Login(login)) if login.existing == Some(conn.id))
                {
                    monitor.requested = false;
                    monitor.resume_requested = false;
                }
                continue;
            };
            if Some(tab.id) == self.active && monitor.worker.is_none() && monitor.requested {
                monitor.requested = false;
                monitor.origin = Some(live.info.context.clone());
                if conn.profile.credential_id.is_some() {
                    let ctx = self.ctx.clone();
                    monitor.worker = Some(Session::saved(
                        conn.worker_profile(),
                        database::SessionPurpose::Monitor,
                        move || ctx.request_repaint(),
                    ));
                    monitor.pending = Some(Pending::Connect);
                    continue;
                }
                match conn.utility_password() {
                    Ok(password) => {
                        let ctx = self.ctx.clone();
                        monitor.worker = Some(Session::connect_monitor(
                            conn.worker_profile(),
                            password,
                            move || ctx.request_repaint(),
                        ));
                        monitor.pending = Some(Pending::Connect);
                    }
                    Err(error) => {
                        monitor.resume_requested = false;
                        monitor.error = Some(error);
                    }
                }
            }
        }
        if let Some(id) = reconnect {
            self.connect(id);
        }
    }

    pub(crate) fn sessions_workspace(&mut self, ui: &mut Ui) {
        let profile = self.tab().and_then(|t| t.connection);
        let conn = self.connection(profile);
        let online = conn.is_some_and(|c| c.live.is_some());
        let connecting = conn.is_some_and(|c| c.connecting.is_some());
        let read_only = conn.is_none_or(|c| c.profile.read_only);
        let context = conn
            .and_then(|c| c.live.as_ref())
            .map(|live| live.info.context.clone());
        let tab = self.tab_mut().unwrap();
        let monitor = tab.sessions.as_mut().unwrap();
        monitor.view.read_only = read_only;
        if let Some(worker) = monitor.worker.as_ref() {
            worker.set_read_only(read_only);
        }
        let request = ui
            .push_id(("sessions", tab.id), |ui| {
                monitor.show(ui, online, connecting)
            })
            .inner;
        match request {
            Some(SessionRequest::Refresh) => self.refresh_sessions(),
            Some(SessionRequest::Control(target, action)) => {
                if read_only {
                    return;
                }
                let pid = target.pid;
                monitor.error = None;
                monitor.send(
                    Command::ControlSession(target, action),
                    Pending::Control(action, pid),
                );
            }
            Some(SessionRequest::Explain(target)) => {
                monitor.error = None;
                monitor.send(
                    Command::ExplainSession(target.clone()),
                    Pending::Explain(target),
                );
            }
            Some(SessionRequest::Selection(measure)) => {
                if measure && read_only {
                    return;
                }
                let Some((origin, sql)) = monitor.view.selection() else {
                    return;
                };
                if !context.is_some_and(|ctx| origin.same_session(&ctx)) {
                    monitor.error = Some(
                        "A sessão de origem mudou. Selecione o SQL novamente no editor.".into(),
                    );
                    return;
                }
                let command = Command::ExplainSelection {
                    sql: sql.to_owned(),
                    measure,
                };
                monitor.error = None;
                monitor.send(command, Pending::Selection(measure));
            }
            Some(SessionRequest::OpenSql { sql, database, pid }) => {
                let target = self
                    .connection(profile)
                    .and_then(|source| self.database_profile(source, database.as_deref()?));
                self.new_tab(Some(format!("SQL · Sessão {pid}")), sql, target);
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{DatabaseSession, Engine, SessionContext, WorkspaceContext};
    use std::{cell::RefCell, collections::VecDeque};

    struct Monitor(RefCell<VecDeque<Event>>);
    impl DatabaseSession for Monitor {
        fn send(&self, command: Command) -> Result<(), String> {
            assert!(matches!(command, Command::ListSessions));
            Ok(())
        }
        fn send_with_autocommit(&self, _: Command, _: bool) -> Result<(), String> {
            panic!("no script or user SQL on a reconnected monitor")
        }
        fn try_recv(&self) -> Option<Event> {
            self.0.borrow_mut().pop_front()
        }
        fn cancel(&self) {}
    }
    fn worker(events: impl IntoIterator<Item = Event>) -> Session {
        Session::fixture(
            Engine::PostgreSql,
            Monitor(RefCell::new(events.into_iter().collect())),
        )
    }
    fn app() -> App {
        let mut app = App::new(
            &egui::Context::default(),
            Ok(settings::Settings {
                profiles: vec![Default::default()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting = Some(Session::with_catalog(Default::default()));
        app.poll();
        app
    }
    fn disconnected(owner: &SessionContext, pending: Pending) -> SessionMonitor {
        SessionMonitor {
            origin: Some(owner.clone()),
            identity: Some(owner.workspace().clone().into()),
            worker: Some(worker([Event::Disconnected("10054".into())])),
            pending: Some(pending),
            ..Default::default()
        }
    }

    #[test]
    fn expired_list_reconnects_once_only_for_the_original_workspace() {
        let mut app = app();
        let live = app.connections[0].live.as_mut().unwrap();
        let mut m = disconnected(&live.info.context, Pending::List);
        m.poll(Some(live), &mut app.ledger);
        assert!(m.requested && m.retrying && m.error.is_none());
        m.requested = false;
        m.pending = Some(Pending::Connect);
        m.worker = Some(worker([Event::Connected(live.info.clone())]));
        m.poll(Some(live), &mut app.ledger);
        assert!(matches!(m.pending, Some(Pending::List)));
        m.worker = Some(worker([Event::Disconnected("10054".into())]));
        m.poll(Some(live), &mut app.ledger);
        assert!(!m.requested && !m.retrying && m.error.is_some());

        let mut m = disconnected(&live.info.context, Pending::List);
        m.poll(Some(live), &mut app.ledger);
        m.requested = false;
        m.pending = Some(Pending::Connect);
        m.worker = Some(worker([
            Event::Connected(live.info.clone()),
            Event::Sessions(vec![]),
        ]));
        m.poll(Some(live), &mut app.ledger);
        assert!(!m.retrying && m.pending.is_none() && m.error.is_none());
        assert!(live.catalog.sections.contains_key("Sessões"));
        m.view
            .open_selection(live.info.context.clone(), "SELECT 1".into());
        live.info.context = WorkspaceContext {
            schema: "other".into(),
            ..Default::default()
        }
        .into();
        m.poll(Some(live), &mut app.ledger);
        assert!(m.worker.is_none() && m.identity.is_none() && m.view.selection().is_none());
        assert!(m.view.context.is_empty() && !m.requested);
    }

    #[test]
    fn monitor_never_replays_control_login_or_plan_after_lost_reply() {
        let mut app = app();
        let live = app.connections[0].live.as_mut().unwrap();
        for pending in [
            Pending::Connect,
            Pending::Selection(true),
            Pending::Selection(false),
            Pending::Explain(SessionTarget {
                pid: 13,
                oracle: None,
                backend_start: "start".into(),
                query_start: None,
            }),
            Pending::Control(SessionAction::CancelQuery, 13),
        ] {
            let mut m = disconnected(&live.info.context, pending);
            m.poll(Some(live), &mut app.ledger);
            assert!(m.error.is_some() && m.pending.is_none());
            assert!(m.worker.is_none() && !m.requested);
        }
        assert_eq!(app.ledger.pending(), 1);
        let mut m = disconnected(&live.info.context, Pending::List);
        m.worker = Some(worker([Event::Error("10054".into())]));
        m.poll(Some(live), &mut app.ledger);
        assert!(m.error.is_some() && !m.requested);
        let mut other = live.info.clone();
        other.context = WorkspaceContext {
            schema: "other".into(),
            ..Default::default()
        }
        .into();
        for event in [Event::Connected(other), Event::Error("login".into())] {
            let mut m = disconnected(&live.info.context, Pending::Connect);
            m.worker = Some(worker([event]));
            m.poll(Some(live), &mut app.ledger);
            assert!(m.worker.is_none() && m.error.is_some() && !m.requested);
        }
    }

    #[test]
    fn monitor_refresh_waits_for_primary_and_stops_on_cancelled_login() {
        let mut app = app();
        app.connections[0].disconnect(&mut app.tabs);
        app.open_sessions(Some(0), None);
        app.poll_session_monitors();
        assert!(app.tab().unwrap().sessions.as_ref().unwrap().requested);
        assert!(
            matches!(&app.dialog, Some(crate::model::Dialog::Login(login)) if login.existing == Some(0))
        );
        app.dialog = None;
        app.poll_session_monitors();
        assert!(!app.tab().unwrap().sessions.as_ref().unwrap().requested);
        assert!(app.dialog.is_none() && app.connections[0].connecting.is_none());

        app.refresh_sessions();
        app.dialog = None;
        app.connections[0].connecting = Some(Session::with_catalog(Default::default()));
        app.poll();
        let m = app.tab().unwrap().sessions.as_ref().unwrap();
        // The primary fixture has no saved or in-memory password. Reaching
        // utility_password proves the auxiliary login was attempted automatically.
        assert!(m.origin.is_some() && !m.requested && m.error.is_some());
        assert!(app.history.is_empty());
    }
}

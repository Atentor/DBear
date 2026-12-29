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
}

#[derive(Default)]
pub(crate) struct SessionMonitor {
    view: SessionsView,
    worker: Option<Session>,
    pending: Option<Pending>,
    error: Option<String>,
}

impl SessionMonitor {
    pub(crate) fn preferences(&self) -> SessionPreferences {
        self.view.preferences()
    }

    pub(crate) fn reopen(prefs: SessionPreferences) -> Box<Self> {
        Box::new(Self {
            view: SessionsView::reopen(prefs),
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
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn refresh(&mut self) {
        self.send(Command::ListSessions, Pending::List);
    }

    fn poll(&mut self, mut live: Option<&mut Live>) -> Option<String> {
        let mut confirmation = None;
        while let Some(event) = self.worker.as_ref().and_then(Session::try_recv) {
            let pending = self.pending.take();
            match event {
                Event::Connected(_) => self.refresh(),
                Event::Sessions(rows) => {
                    if let Some(live) = live.as_deref_mut() {
                        let items = rows
                            .iter()
                            .filter(|row| {
                                row.database.as_deref().is_some_and(|name| {
                                    match live.session.engine {
                                        database::Engine::Oracle => {
                                            name.eq_ignore_ascii_case(&live.info.database)
                                        }
                                        database::Engine::PostgreSql => name == live.info.database,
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
                    }
                }
                Event::Error(error) => {
                    self.error = Some(error);
                    if matches!(pending, Some(Pending::Control(..))) {
                        self.refresh();
                    }
                }
                Event::Disconnected(error) => {
                    self.worker = None;
                    self.view.clear();
                    self.error = Some(if matches!(pending, Some(Pending::Control(..))) {
                        format!("{error} Confira o estado da sessão antes de repetir a ação.")
                    } else {
                        error
                    });
                }
                _ => unreachable!("unexpected response on the monitor connection"),
            }
        }
        confirmation
    }

    fn show(&mut self, ui: &mut Ui, online: bool, connecting: bool) -> Option<SessionRequest> {
        let status = match self.pending {
            Some(Pending::Connect) => Some("Conectando o monitor…"),
            Some(Pending::List) => Some("Atualizando sessões…"),
            Some(Pending::Control(..)) => Some("Aguardando resposta do servidor…"),
            Some(Pending::Explain(_)) => Some("Buscando plano de execução…"),
            None if connecting => Some("Conectando ao perfil…"),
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
                        ui::Kind::Outline,
                    )
                    .clicked();
                } else if status.is_some() {
                    ui::busy(ui);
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
        let request = self
            .view
            .show(ui, self.worker.is_some() && self.pending.is_none());
        if retry {
            Some(SessionRequest::Refresh)
        } else {
            request
        }
    }
}

impl Tab {
    pub(crate) fn controlling_session(&self) -> bool {
        self.sessions
            .as_ref()
            .is_some_and(|s| matches!(s.pending, Some(Pending::Control(..))))
    }
}

impl App {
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
        let Some(tab) = self.tab_mut() else { return };
        let Some(monitor) = tab.sessions.as_mut() else {
            return;
        };
        if monitor.pending.is_some() {
            return;
        }
        monitor.error = None;
        if monitor.worker.is_some() {
            monitor.refresh();
        } else if let Some(profile) = tab.connection {
            self.connect(profile);
        } else {
            self.choose(ChooseAction::Sessions);
        }
        self.ctx.request_repaint();
    }

    pub(crate) fn poll_session_monitors(&mut self) {
        for tab in &mut self.tabs {
            let Some(monitor) = &mut tab.sessions else {
                continue;
            };
            let mut conn = self
                .connections
                .iter_mut()
                .find(|c| Some(c.id) == tab.connection);
            if let Some(message) = monitor.poll(conn.as_deref_mut().and_then(|c| c.live.as_mut())) {
                self.confirmation = Some((message, Instant::now()));
            }
            let Some(conn) = conn.filter(|c| c.live.is_some()) else {
                if monitor.worker.take().is_some() {
                    let uncertain = matches!(monitor.pending, Some(Pending::Control(..)));
                    monitor.view.clear();
                    monitor.pending = None;
                    monitor.error = uncertain.then(|| "O perfil foi desconectado durante a operação. Confira o estado da sessão antes de repetir a ação.".into());
                }
                continue;
            };
            if Some(tab.id) == self.active && monitor.worker.is_none() && monitor.error.is_none() {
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
                    Err(error) => monitor.error = Some(error),
                }
            }
        }
    }

    pub(crate) fn sessions_workspace(&mut self, ui: &mut Ui) {
        let profile = self.tab().and_then(|t| t.connection);
        let conn = self.connection(profile);
        let online = conn.is_some_and(|c| c.live.is_some());
        let connecting = conn.is_some_and(|c| c.connecting.is_some());
        let tab = self.tab_mut().unwrap();
        let monitor = tab.sessions.as_mut().unwrap();
        let request = ui
            .push_id(("sessions", tab.id), |ui| {
                monitor.show(ui, online, connecting)
            })
            .inner;
        match request {
            Some(SessionRequest::Refresh) => self.refresh_sessions(),
            Some(SessionRequest::Control(target, action)) => {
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

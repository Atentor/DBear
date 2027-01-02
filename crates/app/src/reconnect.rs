//! Recovery is driven by requests, never a timer that keeps idle sessions alive.
//! Only an unsent request or an identified inspector read may cross a login.
//! The old connection owns all transactions, cursors, locators and edits.
use super::{
    CatalogScope, Command, Connection, Event, Id, Live, Output, Profile, Session, Tab, Transaction,
    same_target,
};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

#[cfg(test)]
#[path = "reconnect/integration.rs"]
mod integration;
#[cfg(test)]
#[path = "reconnect/tests.rs"]
mod tests;

const IDLE: Duration = Duration::from_secs(5);
const PROBE_LIMIT: Duration = Duration::from_secs(12);

pub(super) struct Lost {
    profile: Profile,
    password: Option<Zeroizing<String>>,
    pub(super) refresh_catalog: bool,
}

pub(super) struct Health {
    pub(super) last_response: Instant,
    probe: Option<Instant>,
    // A disconnect can reach the provider after the frame's poll but before dispatch.
    pending: Option<Box<Event>>,
    pub(super) read: Option<Id>,
    pub(super) refresh_catalog: bool,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            last_response: Instant::now(),
            probe: None,
            pending: None,
            read: None,
            refresh_catalog: false,
        }
    }
}

impl Live {
    pub(super) fn probing(&self) -> bool {
        self.health.probe.is_some() || self.health.pending.is_some()
    }

    pub(super) fn disconnect_pending(&mut self, ctx: &egui::Context) -> bool {
        self.collect_event(ctx)
            && matches!(self.health.pending.as_deref(), Some(Event::Disconnected(_)))
    }

    fn collect_event(&mut self, ctx: &egui::Context) -> bool {
        if self.health.pending.is_none()
            && let Some(event) = self.session.try_recv()
        {
            self.health.pending = Some(Box::new(event));
            ctx.request_repaint();
        }
        self.health.pending.is_some()
    }

    /// Never issue a second command while checking a stale connection.
    /// A successful ping does not establish transaction or workspace identity.
    pub(super) fn check_before_send(&mut self, ctx: &egui::Context) -> bool {
        if self.probing() || self.collect_event(ctx) {
            return true;
        }
        if self.health.last_response.elapsed() < IDLE {
            return false;
        }
        self.health.probe = Some(Instant::now());
        if let Err(error) = self.session.send(Command::Ping) {
            self.health.pending = Some(Box::new(Event::Disconnected(error)));
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(PROBE_LIMIT);
        }
        true
    }

    pub(super) fn receive(&mut self, ctx: &egui::Context) -> Option<Event> {
        let event = self
            .health
            .pending
            .take()
            .map(|e| *e)
            .or_else(|| self.session.try_recv());
        if let Some(started) = self.health.probe {
            if event.is_none() {
                if let Some(remaining) = PROBE_LIMIT.checked_sub(started.elapsed()) {
                    ctx.request_repaint_after(remaining);
                    return None;
                }
                self.health.probe = None;
                return Some(Event::Disconnected(
                    "O servidor não respondeu à verificação de conexão.".into(),
                ));
            }
            self.health.probe = None;
            // A failed probe must never release waiting SQL on the old session.
            if let Some(Event::Error(error)) = event {
                return Some(Event::Disconnected(error));
            }
        }
        if event.is_some() {
            self.health.last_response = Instant::now();
        }
        event
    }
}

impl Connection {
    pub(crate) fn can_resume(&self) -> bool {
        self.reconnect.as_ref().is_some_and(|lost| {
            let p = &lost.profile;
            same_target(p, &self.profile)
                && p.tls == self.profile.tls
                && p.ca_file == self.profile.ca_file
                && p.credential_id == self.profile.credential_id
                && (p.can_login_integrated()
                    || p.credential_id.is_some()
                    || lost.password.is_some())
        })
    }

    /// Return false only when the credentials must be supplied by the user.
    pub(super) fn start_login(&mut self, ctx: &egui::Context) -> bool {
        if self.live.is_some() || self.connecting.is_some() {
            return true;
        }
        if !self.can_resume() {
            self.reconnect = None;
        }
        let profile = self.worker_profile();
        let ctx = ctx.clone();
        let wake = move || ctx.request_repaint();
        let session = if profile.can_login_integrated() {
            Session::connect(profile, String::new(), wake)
        } else if profile.credential_id.is_some() {
            Session::saved(profile, database::SessionPurpose::Editor, wake)
        } else if let Some(secret) = self.reconnect.as_ref().and_then(|r| r.password.as_ref()) {
            Session::connect(profile, secret.to_string(), wake)
        } else {
            return false;
        };
        self.connecting = Some(session);
        true
    }

    /// Losing a session does not authorize repeating work already sent.
    pub(super) fn lost_session(
        &mut self,
        tabs: &mut [Tab],
        ctx: &egui::Context,
        reason: &str,
        interrupted: bool,
    ) -> Result<String, String> {
        let live = self.live.as_mut().unwrap();
        let idle = live.activity.transaction == Transaction::Idle;
        let read = live.health.read.take();
        let login = Lost {
            profile: self.profile.clone(),
            password: live.session_password.take(),
            refresh_catalog: idle && live.health.refresh_catalog,
        };
        let mut requested = login.refresh_catalog;
        for t in tabs.iter_mut().filter(|t| t.connection == Some(self.id)) {
            if read == Some(t.id)
                && idle
                && !t.retrying
                && !t.grid.dirty()
                && t.design.is_none()
                && t.saving.is_none()
                && t.fetch.is_none()
                && t.object.as_ref().is_some_and(|o| !o.fetching)
            {
                // Regenerate the projection from the new catalog, not from user text.
                t.output = Output::Waiting {
                    sql: String::new(),
                    script: false,
                };
            }
            if !matches!(t.output, Output::Waiting { .. }) {
                continue;
            }
            if !idle || t.retrying || t.expected.is_some() && t.pristine_generated() {
                t.prepared = None;
                t.query_progress = None;
                t.output = Output::Error(if !idle {
                    "A sessão caiu com transação aberta ou estado desconhecido. Confira o banco antes de executar novamente."
                } else {
                    "A sessão mudou. Revise a operação antes de tentar novamente."
                }.into());
            } else {
                t.retrying = true;
                requested = true;
            }
        }
        self.release_session(tabs, true);
        self.reconnect = Some(Box::new(login));
        if self.can_resume() && requested && self.start_login(ctx) {
            ctx.request_repaint();
            if !interrupted || read.is_some() {
                return Ok(format!("{} · Reconectando…", self.profile.name));
            }
        }
        if !idle {
            return Err(format!(
                "{} · A sessão caiu com uma transação aberta ou estado desconhecido. Confira o banco antes de continuar. {reason}",
                self.profile.name
            ));
        }
        if !interrupted && self.can_resume() {
            return Ok(format!(
                "{} · Sessão encerrada. Reconexão automática no próximo uso.",
                self.profile.name
            ));
        }
        Err(format!(
            "{} · A sessão foi encerrada. {reason}",
            self.profile.name
        ))
    }

    /// Confirm the original object identifier in the new session before generating SQL.
    pub(super) fn rebind(&mut self, tab: &mut Tab, ctx: &egui::Context) -> bool {
        let Some(o) = tab.object.as_ref().filter(|o| o.rebind) else {
            return true;
        };
        let Some(live) = &mut self.live else {
            return false;
        };
        if live.reader.failed {
            tab.output = Output::Error(
                "Falha ao confirmar o objeto após reconectar. Atualize o catálogo.".into(),
            );
            return false;
        }
        let catalog = &live.catalog;
        let scope = if !catalog.loaded(&CatalogScope::Roots) {
            CatalogScope::Roots
        } else if let Some(group) = o
            .spec
            .group_scope(catalog)
            .filter(|s| !catalog.loaded(s) && !catalog.loaded(&CatalogScope::Names))
        {
            group
        } else {
            o.spec.scope(catalog)
        };
        if catalog.loaded(&scope) {
            tab.sync_object(catalog);
            return matches!(tab.output, Output::Waiting { .. });
        }
        if !live.loading
            && let Err(error) = self.begin_metadata(scope, ctx)
        {
            tab.output = Output::Error(format!("Falha ao confirmar o objeto. {error}"));
        }
        false
    }
}

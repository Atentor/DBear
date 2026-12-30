//! Serialize settings writes. A queued preference change only needs the latest
//! snapshot. Profile replacement is different: its vault commit is indivisible.
use super::*;
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(super) struct Job<T>(Receiver<Result<T, String>>);

impl<T: Send + 'static> Job<T> {
    pub(super) fn start(
        ctx: &egui::Context,
        f: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let wake = ctx.clone();
        if std::thread::Builder::new()
            .name("dbear-preferences".into())
            .spawn(move || {
                if tx.send(f()).is_ok() {
                    wake.request_repaint();
                }
            })
            .is_err()
        {
            ctx.request_repaint();
        }
        Self(rx)
    }
    pub(super) fn poll(&self) -> Option<Result<T, String>> {
        match self.0.try_recv() {
            Ok(r) => Some(r),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("Falha na tarefa de configurações.".into()))
            }
        }
    }
}

pub(super) struct Commit {
    session: Session,
    info: ServerInfo,
    done: Job<(Profile, Option<String>)>,
}

#[derive(Default)]
pub(super) struct Writes {
    pub(super) running: Option<Job<()>>,
    dirty: bool,
    forgetting: Option<(Id, bool, Job<()>)>,
}

impl App {
    pub(crate) fn writing_preferences(&self) -> bool {
        self.writes.running.is_some()
            || self.writes.forgetting.is_some()
            || matches!(&self.dialog,Some(Dialog::Login(l)) if l.commit.is_some())
    }

    fn snapshot(&self, replace: Option<Id>) -> (Settings, usize) {
        let mut profiles = Vec::new();
        let mut slot = None;
        for c in &self.connections {
            if Some(c.id) == replace {
                slot = Some(profiles.len());
            } else if c.saved {
                profiles.push(c.profile.clone());
            }
        }
        let pos = slot.unwrap_or(profiles.len());
        (
            Settings {
                parameter_values: self.parameter_values.clone(),
                dark: self.dark,
                profiles,
                postgres_bin: self.postgres_bin.clone(),
            },
            pos,
        )
    }

    pub fn persist(&mut self) {
        if self.writing_preferences() {
            self.writes.dirty = true;
            return;
        }
        let Some(write) = self.settings_writer else {
            self.notice = Some("As configurações estão indisponíveis.".into());
            return;
        };
        let (settings, _) = self.snapshot(None);
        self.writes.running = Some(Job::start(&self.ctx, move || {
            write(&settings).map_err(|e| format!("Não foi possível salvar as configurações. {e}"))
        }));
    }

    pub(crate) fn begin_forget(&mut self, id: Id, remove: bool) {
        let Some(conn) = self.connection(Some(id)) else {
            return;
        };
        let profile = conn.profile.clone();
        let job = Job::start(&self.ctx, move || {
            if profile.credential_id.is_some() {
                credentials::delete(&profile)?;
            }
            Ok(())
        });
        self.writes.forgetting = Some((id, remove, job));
        self.dialog = Some(Dialog::Forgetting);
        self.ctx.request_repaint();
    }

    fn finish_forget(&mut self, id: Id, remove: bool) {
        if remove {
            self.connections.retain(|c| c.id != id);
            if let Some(first) = self.connections.first_mut() {
                first.profile.accent = Some(theme::DBEAR_PROFILE_ACCENT);
            }
            self.tabs.retain(|t| {
                t.connection != Some(id)
                    || (t.object.is_none()
                        && t.sessions.is_none()
                        && t.invalid_objects.is_none()
                        && t.debugger.is_none())
            });
            if self.tab().is_none() {
                self.active = None;
            }
            if self.selected == Some(id) {
                self.selected = match self.connections.as_slice() {
                    [only] => Some(only.id),
                    _ => None,
                };
            }
            for tab in &mut self.tabs {
                if tab.connection == Some(id) {
                    tab.editor.dismiss_completion();
                    tab.connection = None;
                    tab.detached = true;
                    if tab.oracle_editor.take().is_some() {
                        tab.editor.set_compiler_diagnostics(Vec::new());
                    }
                    // Old result rows must never be saved through the next profile.
                    if let Output::Finished(result) = &mut tab.output {
                        result.grid = Some(Err(
                            "Perfil removido. Execute a consulta de novo na conexão desejada."
                                .into(),
                        ));
                        tab.grid = Default::default();
                    }
                }
            }
            self.history.retain(|entry| entry.connection != Some(id));
        } else if let Some(conn) = self.connections.iter_mut().find(|c| c.id == id) {
            conn.profile.credential_id = None;
        }
        self.persist();
    }

    pub(super) fn poll_preferences(&mut self) {
        if let Some(result) = self
            .writes
            .forgetting
            .as_ref()
            .and_then(|(_, _, job)| job.poll())
        {
            let (id, remove, _) = self.writes.forgetting.take().unwrap();
            self.dialog = None;
            match result {
                Ok(()) => self.finish_forget(id, remove),
                Err(e) => self.notice = Some(e),
            }
        }
        if let Some(result) = self.writes.running.as_ref().and_then(Job::poll) {
            self.writes.running = None;
            if let Err(e) = result {
                self.notice = Some(e);
            }
        }
        if !self.writing_preferences() && std::mem::take(&mut self.writes.dirty) {
            self.persist();
        }
        if let Some(Dialog::Login(login)) = &mut self.dialog
            && let Some(result) = login.check.as_ref().and_then(Job::poll)
        {
            login.check = None;
            if let Err(error) = result {
                login.form.saved_password_unavailable(error);
            }
        }
    }

    pub(super) fn save_login(&mut self, mut profile: Profile, session: Session, info: ServerInfo) {
        let Some(Dialog::Login(login)) = &self.dialog else {
            return;
        };
        let existing = login.existing;
        if let Some(c) = self.connection(existing)
            && same_target(&c.profile, &profile)
            && let Err(error) = c.verify_context(&info)
        {
            if let Some(Dialog::Login(login)) = &mut self.dialog {
                login.form.status = Some(Err(error));
            }
            return;
        }
        let previous = self
            .connection(existing)
            .filter(|c| c.saved)
            .map(|c| c.profile.clone());
        profile.accent = if self.connections.is_empty() {
            Some(theme::DBEAR_PROFILE_ACCENT)
        } else {
            self.connection(existing)
                .and_then(|c| c.profile.accent)
                .or_else(|| {
                    let used = self
                        .connections
                        .iter()
                        .filter_map(|c| c.profile.accent)
                        .collect();
                    unused_accents(&used).next()
                })
        };
        let saved = login.form.remember;
        let mut form = ConnectionForm::new(profile.clone(), saved);
        form.remember_password = login.form.remember_password;
        if saved && form.remember_password {
            form.password.clone_from(&login.form.password);
        }
        let (mut settings, slot) = self.snapshot(existing);
        let write = self.settings_writer;
        let done = Job::start(&self.ctx, move || {
            let warning = commit_profile(previous.as_ref(), &mut profile, &form, |p| {
                if saved {
                    settings.profiles.insert(slot, p.clone());
                }
                write.ok_or(
                    "As configurações estão indisponíveis. Desmarque Salvar perfil para conectar.",
                )?(&settings)
                .map_err(|e| format!("Não foi possível salvar as configurações. {e}"))
            })?;
            Ok((profile, warning))
        });
        let Some(Dialog::Login(login)) = &mut self.dialog else {
            unreachable!()
        };
        login.commit = Some(Commit {
            session,
            info,
            done,
        });
        self.ctx.request_repaint();
    }

    pub(super) fn complete_login(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Login(login)) = &mut self.dialog else {
            return;
        };
        let Some(result) = login.commit.as_ref().and_then(|c| c.done.poll()) else {
            ui::dialog(ctx, egui::Id::unique("saving-login"), 320., |ui| {
                ui.horizontal(|ui| {
                    ui::busy(ui);
                    ui.label("Aplicando configurações da conexão…");
                });
            });
            return;
        };
        let Commit { session, info, .. } = login.commit.take().unwrap();
        let (profile, warning) = match result {
            Ok(ok) => ok,
            Err(error) => {
                login.form.status = Some(Err(format!(
                    "O servidor aceitou a conexão, mas o perfil não foi atualizado. {error}"
                )));
                ctx.request_repaint();
                return;
            }
        };
        let existing = login.existing;
        let saved = login.form.remember;
        self.dialog = None;
        let mut live = Live::new(session, info, &profile);
        if profile.credential_id.is_some() {
            live.session_password = None;
        }
        self.notice = warning;
        ctx.request_repaint();
        let id = existing.unwrap_or_else(|| self.id());
        let mut entry = Connection {
            id,
            profile,
            saved,
            connecting: None,
            bound_context: Some(live.info.context.workspace().clone()),
            live: Some(live),
            open: true,
            tree: Tree::default(),
            filter: String::new(),
            points: Default::default(),
        };
        if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
            if !same_target(&c.profile, &entry.profile) {
                self.history.retain(|entry| entry.connection != Some(id));
            } else {
                entry.filter = std::mem::take(&mut c.filter);
                entry.tree.restore_expansion(c.tree.expansion().clone());
                entry.points = c.points.clone();
            }
            *c = entry;
        } else {
            self.connections.push(entry);
        }
        self.selected = Some(id);
        self.sidebar = true;
        if self
            .tab()
            .is_some_and(|t| t.connection.is_none() && !t.detached)
        {
            self.tab_mut().unwrap().connection = Some(id);
        } else if self.tab().and_then(|t| t.connection) != Some(id) {
            let existing_tab = self
                .tabs
                .iter()
                .find(|t| t.connection == Some(id))
                .map(|t| t.id);
            if let Some(tab) = existing_tab {
                self.activate(Some(tab));
            } else {
                self.new_tab(None, String::new(), Some(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finish(app: &mut App) {
        let start = Instant::now();
        while app.writing_preferences() {
            app.poll_preferences();
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn first_connection_uses_dbear_green_through_creation_edits_and_removal() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(Settings::default()));
        let green = theme::DBEAR_PROFILE_ACCENT;
        app.settings_writer = Some(|settings| {
            let accents: Vec<_> = settings.profiles.iter().map(|p| p.accent).collect();
            assert_eq!(accents.first(), Some(&Some(theme::DBEAR_PROFILE_ACCENT)));
            if accents.len() == 2 {
                assert_eq!(accents[1], Some(0));
            }
            Ok(())
        });
        for (existing, name, accent) in [
            (None, "Vendas", green),
            (None, "Compras", 0),
            (Some(0), "Pedidos", green),
        ] {
            app.login(existing);
            let session = Session::with_catalog(database::Catalog::default());
            let Some(Event::Connected(info)) = session.try_recv() else {
                panic!("expected a successful login");
            };
            let profile = Profile {
                name: name.into(),
                accent: Some(3),
                ..Profile::default()
            };
            app.save_login(profile, session, info);
            let start = Instant::now();
            while app.writing_preferences() {
                ctx.run_ui(egui::RawInput::default(), |_| app.complete_login(&ctx))
                    .drop_without_applying_deltas();
                assert!(start.elapsed() < Duration::from_secs(5));
            }
            let connection = app.connection(app.selected).unwrap();
            assert_eq!(connection.profile.name, name);
            assert_eq!(connection.profile.accent, Some(accent));
        }
        app.finish_forget(0, true);
        finish(&mut app);
        assert_eq!(app.connections[0].profile.name, "Compras");
        assert_eq!(app.connections[0].profile.accent, Some(green));
    }

    #[test]
    fn successive_writes_keep_the_latest_path_and_run_off_the_ui_thread() {
        static WRITES: std::sync::Mutex<Vec<(Option<PathBuf>, std::thread::ThreadId)>> =
            std::sync::Mutex::new(Vec::new());
        let mut app = App::new(&egui::Context::default(), Ok(Settings::default()));
        app.settings_writer = Some(|s| {
            WRITES
                .lock()
                .unwrap()
                .push((s.postgres_bin.clone(), std::thread::current().id()));
            Ok(())
        });
        for bin in ["15/bin", "16/bin", "18/bin"] {
            app.postgres_bin = Some(bin.into());
            app.persist();
        }
        assert!(!app.request_exit());
        finish(&mut app);
        let writes = std::mem::take(&mut *WRITES.lock().unwrap());
        assert_eq!(writes.len(), 2);
        assert_eq!(writes[0].0, Some("15/bin".into()));
        assert_eq!(writes[1].0, Some("18/bin".into()));
        assert!(
            writes
                .iter()
                .all(|(_, id)| *id != std::thread::current().id())
        );
    }

    #[test]
    fn forgetting_detaches_sql_and_oracle_object_drafts_only_after_completion() {
        let mut app = App::new(
            &egui::Context::default(),
            Ok(Settings {
                profiles: vec![Profile {
                    engine: database::Engine::Oracle,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        app.settings_writer = Some(|s| {
            assert!(s.profiles.is_empty());
            Ok(())
        });
        app.new_tab(None, "select 1".into(), Some(0));
        app.new_tab(Some("CALCULAR".into()), "FUNCTION CALCULAR".into(), Some(0));
        let tab = app.tab_mut().unwrap();
        tab.oracle_editor = Some(Box::new(
            crate::oracle_object_editor::OracleObjectEditor::new(
                dbear_oracle::invalid::Object {
                    owner: "FINANCEIRO".into(),
                    name: "CALCULAR".into(),
                    kind: "FUNCTION".into(),
                    id: 42,
                },
                None,
            ),
        ));
        tab.editor.text.push_str(" RETURN NUMBER");
        app.begin_forget(0, true);
        assert!(app.tabs.iter().all(|tab| tab.connection == Some(0)));
        assert!(app.tab().unwrap().oracle_editor.is_some());
        finish(&mut app);
        assert!(app.connections.is_empty() && app.dialog.is_none() && app.notice.is_none());
        assert_eq!(app.tabs.len(), 2);
        assert!(
            app.tabs
                .iter()
                .all(|tab| tab.connection.is_none() && tab.sql_tab())
        );
        assert_eq!(app.tabs[0].editor.text, "select 1");
        assert_eq!(app.tabs[1].editor.text, "FUNCTION CALCULAR RETURN NUMBER");
        assert!(app.tabs[1].dirty());
    }
}

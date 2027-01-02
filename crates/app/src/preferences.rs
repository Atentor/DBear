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
    pub(super) dirty: bool,
    forgetting: Option<(Id, bool, Job<()>)>,
}

pub(super) fn editor_options(ui: &mut egui::Ui, auto_indent: &mut bool, auto_pairs: &mut bool) {
    use egui::RichText;
    let p = ui::palette(ui);
    ui.checkbox(auto_indent, "Indentação automática do script");
    ui.label(
                RichText::new(
                    "Ajusta recuos, espaços e quebras de linha ao digitar SQL, inclusive em blocos IF e LOOP de PL/SQL e PL/pgSQL.",
                )
                .color(p.muted),
            );
    ui.checkbox(auto_pairs, "Autocompletar pares e blocos");
    ui.label(
                RichText::new(
                    r#"Completa (), [], {}, '' e "" ao digitar. Em blocos, digite IF e pressione espaço ou Enter para inserir THEN e END IF."#,
                )
                .color(p.muted),
            );
}

impl App {
    pub(crate) fn settings_dialog(&mut self, ctx: &egui::Context) {
        use egui::{Align, Frame, Layout, RichText};
        use theme::{Icon, bold};
        use ui::{Kind, action, palette};

        let Some(Dialog::Settings {
            auto_indent,
            auto_pairs,
        }) = &mut self.dialog
        else {
            return;
        };
        let modal = ui::dialog(ctx, egui::Id::unique("settings"), 420., |ui| {
            theme::color_profile(ui, None);
            let p = palette(ui);
            ui.horizontal(|ui| {
                Frame::new()
                    .fill(p.tint)
                    .corner_radius(7)
                    .inner_margin(7)
                    .show(ui, |ui| {
                        ui.label(theme::icon(Icon::Settings2, 19., p.accent));
                    });
                ui.label(RichText::new("Configurações").font(bold(20.)));
            });
            editor_options(ui, auto_indent, auto_pairs);
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let save = action(ui, Icon::Check, "Salvar", Kind::Primary).clicked();
                if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                    ui.close();
                }
                save
            })
            .inner
        });
        if modal.inner {
            let options = (*auto_indent, *auto_pairs);
            self.dialog = None;
            if options != (self.auto_indent, self.auto_pairs) {
                (self.auto_indent, self.auto_pairs) = options;
                self.persist();
            }
        } else if modal.should_close() {
            self.dialog = None;
        }
    }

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
        // Keep public profile edits available while the private vault is locked.
        // The storage layer also skips the private file in this state.
        let (mut parameter_values, mut sql_libraries) = if settings::private_available() {
            (self.parameter_values.clone(), self.sql_libraries.clone())
        } else {
            Default::default()
        };
        if !parameter_values.is_empty() || !sql_libraries.is_empty() {
            let saved: HashSet<_> = self
                .connections
                .iter()
                .filter(|c| c.saved)
                .map(|c| parameters::scope(&c.profile))
                .collect();
            parameter_values.retain(|k, _| saved.contains(k));
            sql_libraries
                .retain(|k, lib| saved.contains(k) && (lib.days > 0 || !lib.entries.is_empty()));
        }
        (
            Settings {
                setup_completed: self.setup_completed,
                shortcuts: shortcuts::bindings(&self.ctx).to_map(true),
                parameter_values,
                sql_libraries,
                operation_history: self.ledger.snapshot(),
                dark: self.dark,
                auto_indent: self.auto_indent,
                auto_pairs: self.auto_pairs,
                fonts: self.fonts,
                profiles,
                postgres_bin: self.postgres_bin.clone(),
                private_warning: None,
                operation_history_base: None,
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
        let (mut settings, _) = self.snapshot(None);
        if settings::private_available() {
            settings.operation_history_base = self.ledger.saving(&settings.operation_history);
        }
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
        if let Some(c) = self.connection(Some(id)) {
            let scope = parameters::scope(&c.profile);
            self.parameter_values.remove(&scope);
            if remove {
                self.sql_libraries.remove(&scope);
            }
        }
        if remove {
            self.connections.retain(|c| c.id != id);
            if let Some(first) = self.connections.first_mut() {
                first.profile.accent = Some(theme::DBEAR_PROFILE_ACCENT);
            }
            self.tabs.retain(|t| {
                t.connection != Some(id)
                    || (t.object.is_none()
                        && t.sessions.is_none()
                        && t.admin.is_none()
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
            self.closed_drafts.retain(|d| d.connection != Some(id));
        } else if let Some(conn) = self.connections.iter_mut().find(|c| c.id == id) {
            conn.profile.credential_id = None;
            conn.reconnect = None;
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
            self.ledger.saved(result.is_ok());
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
        if let Some(old) = &previous {
            let scope = parameters::scope(old);
            if !saved || scope != parameters::scope(&profile) {
                settings.parameter_values.remove(&scope);
                settings.sql_libraries.remove(&scope);
            }
        }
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
            reconnect: None,
            bound_context: Some(live.info.context.workspace().clone()),
            live: Some(live),
            open: false,
            tree: Tree::default(),
            filter: String::new(),
            points: Default::default(),
        };
        if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
            let scope = parameters::scope(&c.profile);
            if !saved || scope != parameters::scope(&entry.profile) {
                self.parameter_values.remove(&scope);
                self.sql_libraries.remove(&scope);
            }
            if !same_target(&c.profile, &entry.profile) {
                self.history.retain(|entry| entry.connection != Some(id));
                self.closed_drafts.retain(|d| d.connection != Some(id));
            } else {
                entry.open = c.open;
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
    use egui::{Event as Input, PointerButton, RawInput, Rect, Shape, vec2};
    use settings::{FontChoice, FontStyle, FontWeight};

    fn finish(app: &mut App) {
        let start = Instant::now();
        while app.writing_preferences() {
            app.poll_preferences();
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn explorer_lock_saves_only_the_selected_profile_and_preserves_open_transactions() {
        let mut app = App::new(
            &egui::Context::default(),
            Ok(Settings {
                profiles: vec![Profile::default(), Profile::default()],
                ..Default::default()
            }),
        );
        app.settings_writer = Some(|settings| {
            assert!(settings.profiles[0].read_only);
            assert!(!settings.profiles[1].read_only);
            Ok(())
        });
        app.connections[0].connecting = Some(Session::with_catalog(Catalog::default()));
        app.poll();
        app.new_tab(None, "SELECT 1".into(), Some(1));
        let active = app.active;
        app.selected = Some(0);
        app.connections[0]
            .live
            .as_mut()
            .unwrap()
            .activity
            .transaction = Transaction::Open;
        app.toggle_connection_read_only(0);
        assert!(!app.connection_read_only(0));
        assert!(!app.writing_preferences());

        app.connections[0]
            .live
            .as_mut()
            .unwrap()
            .activity
            .transaction = Transaction::Idle;
        app.toggle_connection_read_only(0);
        assert!(app.connection_read_only(0));
        assert!(!app.connection_read_only(1));
        assert_eq!(app.active, active);
        assert_eq!(app.tab().unwrap().connection, Some(1));
        finish(&mut app);
        assert!(app.notice.is_none());
    }

    #[test]
    fn global_preferences_keep_the_default_accent_without_recoloring_the_workspace() {
        for dark in [true, false] {
            let ctx = egui::Context::default();
            let mut app = App::new(
                &ctx,
                Ok(Settings {
                    dark,
                    ..Default::default()
                }),
            );
            theme::set_profile_accent(&ctx, Some(1));
            let profile = ctx.global_style().visuals.hyperlink_color;
            let standard = theme::Palette::new(dark);
            assert_ne!(profile, standard.accent);
            for fonts in [true, false] {
                if fonts {
                    app.dialog = Some(Dialog::Fonts(app.fonts, theme::FontArea::General));
                } else {
                    app.open_shortcuts();
                }
                let mut render = || {
                    ctx.run_ui(
                        RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Default::default(),
                                vec2(1024., 800.),
                            )),
                            ..Default::default()
                        },
                        |_| {
                            if fonts {
                                app.font_dialog(&ctx);
                            } else {
                                app.shortcut_dialog(&ctx);
                            }
                        },
                    )
                };
                render().drop_without_applying_deltas();
                let frame = render();
                assert!(frame.shapes.iter().any(|s| matches!(
                    &s.shape, Shape::Rect(r) if r.fill == standard.primary
                )));
                frame.drop_without_applying_deltas();
                assert_eq!(ctx.global_style().visuals.hyperlink_color, profile);
                app.dialog = None;
            }
        }
    }

    #[test]
    fn settings_menu_saves_independent_editor_options_and_discards_cancelled_edits() {
        use crate::model::dialog_test::click;
        static SAVED: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
        let mut app = App::new(&egui::Context::default(), Ok(Settings::default()));
        app.settings_writer = Some(|settings| {
            *SAVED.lock().unwrap() = serde_json::to_vec(settings)?;
            Ok(())
        });
        let indent = "Indentação automática do script";
        let pairs = "Autocompletar pares e blocos";
        for (option, save, expected) in [
            (indent, false, (true, true)),
            (pairs, true, (true, false)),
            (indent, true, (false, false)),
            (pairs, false, (false, false)),
            (pairs, true, (false, true)),
        ] {
            let initial = (app.auto_indent, app.auto_pairs);
            SAVED.lock().unwrap().clear();
            click(&mut app, "Preferências");
            click(&mut app, "Configurações");
            click(&mut app, option);
            assert_eq!((app.auto_indent, app.auto_pairs), initial);
            click(&mut app, if save { "Salvar" } else { "Cancelar" });
            assert!(app.dialog.is_none());
            assert_eq!((app.auto_indent, app.auto_pairs), expected);
            finish(&mut app);
            if save {
                let settings = serde_json::from_slice(&SAVED.lock().unwrap()).unwrap();
                let reopened = App::new(&egui::Context::default(), Ok(settings));
                assert_eq!((reopened.auto_indent, reopened.auto_pairs), expected);
            } else {
                assert!(SAVED.lock().unwrap().is_empty());
            }
        }
    }

    #[test]
    fn fonts_menu_saves_independent_choices_and_discards_cancelled_edits() {
        static SAVED: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(Settings::default()));
        app.settings_writer = Some(|settings| {
            *SAVED.lock().unwrap() = serde_json::to_vec(settings)?;
            Ok(())
        });
        let render = |app: &mut App, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
                    events,
                    ..Default::default()
                },
                |ui| app.draw_ui(ui),
            )
        };
        let click = |app: &mut App, label: &str, occurrence| {
            render(app, vec![]).drop_without_applying_deltas();
            let frame = render(app, vec![]);
            let pos = frame
                .shapes
                .iter()
                .filter_map(|painted| match &painted.shape {
                    Shape::Text(text) if text.galley.text() == label => {
                        let center = text.pos + text.galley.size() / 2.;
                        painted.clip_rect.contains(center).then_some(center)
                    }
                    _ => None,
                })
                .nth(occurrence)
                .unwrap_or_else(|| panic!("missing visible control: {label} #{occurrence}"));
            frame.drop_without_applying_deltas();
            let mut events = vec![Input::PointerMoved(pos)];
            events.extend([true, false].map(|pressed| Input::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            }));
            render(app, events).drop_without_applying_deltas();
        };

        for confirm in [false, true] {
            click(&mut app, "Preferências", 0);
            click(&mut app, "Fontes", 0);
            assert!(
                matches!(app.dialog, Some(Dialog::Fonts(..))),
                "font dialog did not open"
            );
            click(&mut app, "Padrão", 0);
            click(&mut app, theme::font_label(&ctx, FontChoice::Monospace), 0);
            click(&mut app, "14 px", 0);
            click(&mut app, "13 px", 0);
            click(&mut app, "Grade", 0);
            click(&mut app, "Padrão", 0);
            click(&mut app, "JetBrains Mono NL", 0);
            click(&mut app, "14 px", 0);
            click(&mut app, "15 px", 0);
            click(&mut app, "Automático", 0);
            click(&mut app, "Seminegrito", 0);
            click(&mut app, "Editor de scripts", 0);
            click(&mut app, "Padrão", 0);
            click(&mut app, "JetBrains Mono", 0);
            click(&mut app, "14 px", 0);
            click(&mut app, "16 px", 0);
            click(&mut app, "Automático", 0);
            click(&mut app, "Negrito", 0);
            let output = render(&mut app, vec![]);
            let sample = output
                .shapes
                .iter()
                .find_map(|painted| match &painted.shape {
                    Shape::Text(text) if text.galley.text().starts_with("SELECT id, nome") => {
                        Some(&text.galley.job.sections[0].format.font_id)
                    }
                    _ => None,
                })
                .expect("SQL preview");
            assert_eq!(sample.size, 16.);
            assert!(sample.family.to_string().contains("Bold"));
            output.drop_without_applying_deltas();
            assert_eq!(app.fonts, FontPreferences::default());
            assert!(SAVED.lock().unwrap().is_empty());

            if confirm {
                click(&mut app, "Salvar", 1);
            } else {
                click(&mut app, "Restaurar padrão", 0);
                let Some(Dialog::Fonts(draft, _)) = app.dialog else {
                    panic!("closed on reset")
                };
                assert_eq!(draft.editor_style, FontStyle::default());
                assert_eq!(draft.editor, FontChoice::Default);
                assert_eq!(draft.grid_style.size, Some(15));
                click(&mut app, "Cancelar", 0);
            }
            assert!(app.dialog.is_none());
            if !confirm {
                assert_eq!(app.fonts, FontPreferences::default());
            }
        }
        finish(&mut app);
        assert_eq!(
            app.fonts,
            FontPreferences {
                general: FontChoice::Monospace,
                grid: FontChoice::JetBrainsMonoNl,
                editor: FontChoice::JetBrainsMono,
                general_style: FontStyle {
                    size: Some(13),
                    ..Default::default()
                },
                grid_style: FontStyle {
                    size: Some(15),
                    weight: FontWeight::Semibold
                },
                editor_style: FontStyle {
                    size: Some(16),
                    weight: FontWeight::Bold
                },
            }
        );
        let settings = serde_json::from_slice(&SAVED.lock().unwrap()).unwrap();
        let reopened = App::new(&egui::Context::default(), Ok(settings));
        assert_eq!(reopened.fonts, app.fonts);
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
            assert!(!connection.open);
            app.use_profile(connection.id, ChooseAction::Connect);
            assert!(!app.connection(app.selected).unwrap().open);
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
            assert!(s.parameter_values.is_empty() && s.sql_libraries.is_empty());
            Ok(())
        });
        let key = parameters::scope(&app.connections[0].profile);
        app.parameter_values.entry(key.clone()).or_default().insert(
            ":VALUE".into(),
            settings::ParameterValue::Legacy("sample".into()),
        );
        app.sql_libraries.entry(key).or_default().days = 7;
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
        assert!(app.parameter_values.is_empty() && app.sql_libraries.is_empty());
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

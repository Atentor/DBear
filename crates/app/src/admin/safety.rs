use super::super::{App, Connection, Dialog, Id, Output, Session, Tab, Tree, preferences::Job};
use database::SessionContext;
use egui::{RichText, Ui};
use zeroize::Zeroizing;

pub(crate) const READ_ONLY: &str =
    "Perfil em modo somente leitura na IDE. Desbloqueie o cadeado do Explorador para gravar.";

impl Tab {
    pub(crate) fn after_rollback_to(&mut self, partial: bool) {
        if let Output::Finished(result) = &mut self.output {
            let message = if partial {
                "Reversão até o ponto de salvamento. Os valores exibidos podem estar desatualizados. Confira os dados antes de salvar."
            } else {
                "Transação revertida. Os valores exibidos podem estar desatualizados. Confira os dados antes de salvar."
            };
            if !result.notices.contains(message) {
                result.notices.push('\n');
                result.notices.push_str(message);
            }
            if matches!(result.grid, Some(Ok(_))) {
                self.grid.failed(message.into(), false);
            }
        }
    }
}

impl Connection {
    pub(crate) fn write_label(&self) -> String {
        let env = if self.profile.production {
            "PRODUÇÃO · "
        } else {
            ""
        };
        let tx = self
            .live
            .as_ref()
            .map(|l| l.activity.label())
            .unwrap_or("Desconectado");
        format!(
            "{env}{} · {} · {} · {tx}",
            self.profile.name,
            self.context_label(),
            if self.profile.autocommit {
                "Autocommit"
            } else {
                "Manual"
            }
        )
    }
}

pub(crate) struct NewSession {
    parent: Id,
    context: SessionContext,
    secret: Job<Zeroizing<String>>,
}

impl App {
    pub(crate) fn independent_query(&mut self, id: Id) {
        if self.pending_session.is_some() {
            return;
        }
        let Some(c) = self.connection(Some(id)) else {
            return;
        };
        let Some(live) = &c.live else { return };
        if let Err(e) = self.check_temporary_limit(c) {
            self.notice = Some(e);
            return;
        }
        match c.password_source() {
            Ok(load) => {
                self.pending_session = Some(NewSession {
                    parent: id,
                    context: live.info.context.clone(),
                    secret: Job::start(&self.ctx, load),
                })
            }
            Err(e) => self.notice = Some(e),
        }
    }

    pub(crate) fn poll_independent_query(&mut self) {
        let Some(result) = self.pending_session.as_ref().and_then(|p| p.secret.poll()) else {
            return;
        };
        let pending = self.pending_session.take().unwrap();
        let mut password = match result {
            Ok(secret) => secret,
            Err(e) => {
                self.notice = Some(e);
                return;
            }
        };
        let Some(c) = self.connection(Some(pending.parent)).filter(|c| {
            c.live
                .as_ref()
                .is_some_and(|l| pending.context.same_session(&l.info.context))
        }) else {
            self.notice = Some("A sessão de origem mudou. Abra outra consulta.".into());
            return;
        };
        // This temporary profile never owns or deletes the parent's vault entry.
        if let Err(e) = self.check_temporary_limit(c) {
            self.notice = Some(e);
            return;
        }
        let mut profile = c.worker_profile();
        profile.credential_id = None;
        let id = self.id();
        profile.name = format!("{} · sessão {}", profile.name, id);
        let ctx = self.ctx.clone();
        let connecting =
            Session::connect(profile.clone(), std::mem::take(&mut password), move || {
                ctx.request_repaint()
            });
        profile.expected_workspace = None;
        let title = profile.name.clone();
        self.connections.push(Connection {
            id,
            profile,
            saved: false,
            connecting: Some(connecting),
            reconnect: None,
            bound_context: Some(pending.context.workspace().clone()),
            live: None,
            open: false,
            tree: Tree::default(),
            filter: String::new(),
            points: Default::default(),
        });
        self.new_tab(Some(title), String::new(), Some(id));
    }

    pub(crate) fn review_context(&self, ui: &mut Ui, c: &Connection) {
        if let Some(live) = &c.live {
            let mut label = format!(
                "Schema {} · Sessão {} · {}",
                live.info.schema,
                live.activity.number,
                live.activity.label()
            );
            if let Some(pdb) = &live.info.container {
                label.push_str(&format!(" · {pdb}"))
            }
            ui.label(label);
            if !live.activity.tabs.is_empty() {
                let names = self
                    .tabs
                    .iter()
                    .filter(|t| live.activity.tabs.contains(&t.id))
                    .map(Tab::display_name)
                    .collect::<Vec<_>>()
                    .join(", ");
                if !names.is_empty() {
                    ui.add(egui::Label::new(format!("Abas na transação · {names}")).truncate())
                        .on_hover_text(names);
                }
            }
        }
        if c.profile.read_only {
            ui.colored_label(ui::palette(ui).warning, READ_ONLY);
        }
    }

    pub(crate) fn review_design(&mut self, ctx: &egui::Context) {
        let Some(Dialog::ReviewDesign(tab, session, sql)) = &self.dialog else {
            return;
        };
        let Some(c) = self
            .connection(
                self.tab()
                    .filter(|t| t.id == *tab)
                    .and_then(|t| t.connection),
            )
            .filter(|c| {
                c.live
                    .as_ref()
                    .is_some_and(|l| session.same_session(&l.info.context))
            })
        else {
            self.dialog = None;
            self.notice = Some("O destino da operação mudou. Revise novamente.".into());
            return;
        };
        let mut apply = false;
        let modal = ui::dialog(ctx, egui::Id::unique("review-designer"), 570., |ui| {
            let p = ui::palette(ui);
            ui.label(
                RichText::new("Revisar alteração em produção")
                    .font(theme::bold(19.))
                    .color(p.danger),
            );
            ui.strong(format!(
                "{} · {}:{}",
                c.profile.name, c.profile.host, c.profile.port
            ));
            ui.label(c.write_label());
            self.review_context(ui, c);
            ui.colored_label(p.warning, if c.profile.engine == database::Engine::Oracle {
                "DDL Oracle pode confirmar trabalho anterior. Confira dependências, bloqueios e perda de dados."
            } else if c.profile.engine == database::Engine::MySql {
                "DDL MySQL pode confirmar a transação anterior. Confira dependências, bloqueios e perda de dados."
            } else { "Confira dependências, bloqueios e risco de perda de dados antes de aplicar." });
            egui::ScrollArea::both()
                .max_height((ui::dialog_body_height(ctx) - 170.).clamp(68., 280.))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(sql).monospace())
                            .selectable(true)
                            .extend(),
                    );
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Voltar").clicked() {
                    ui.close();
                }
                apply = ui::action(
                    ui,
                    theme::Icon::AlertTriangle,
                    "Confirmar execução",
                    ui::Kind::Danger,
                )
                .clicked();
            });
        });
        if apply {
            if let Some(Dialog::ReviewDesign(id, session, sql)) = self.dialog.take() {
                self.save_reviewed_design(true, Some((id, session, sql)));
            }
        } else if modal.should_close() {
            self.dialog = None;
        }
    }
}

//! Session-bound controls. Only points acknowledged by this worker can be
//! addressed. The server remains authoritative for manual SQL and expiry.
use super::{App, Id, SessionContext, Tool, Transaction, heading};
use crate::model::{Connection, TxRequest, same_target};
use database::Engine;

const MAX_TEMPORARY: usize = 8;

pub(super) struct Review {
    session: SessionContext,
    review: Option<TxRequest>,
}

#[derive(Default)]
struct Counts {
    editors: usize,
    temporary: usize,
    catalog: usize,
    monitors: usize,
    admin: usize,
}

impl App {
    fn counts(&self, origin: &Connection) -> Counts {
        let mut counts = Counts::default();
        for c in self
            .connections
            .iter()
            .filter(|c| same_target(&origin.profile, &c.profile))
        {
            if c.live.is_some() || c.connecting.is_some() {
                counts.editors += 1;
                counts.temporary += usize::from(!c.saved);
            }
            if let Some(l) = &c.live {
                counts.catalog += usize::from(l.reader.connected_or_connecting())
                    + usize::from(l.navigation_reader.connected_or_connecting());
            }
            for tab in self.tabs.iter().filter(|t| t.connection == Some(c.id)) {
                counts.monitors +=
                    usize::from(tab.sessions.as_ref().is_some_and(|s| s.has_reader()));
                counts.admin += usize::from(tab.admin.as_ref().is_some_and(|a| a.has_reader()));
            }
        }
        counts
    }

    pub(crate) fn check_temporary_limit(&self, origin: &Connection) -> Result<(), String> {
        if self.counts(origin).temporary >= MAX_TEMPORARY {
            return Err(format!(
                "Há {MAX_TEMPORARY} sessões de editor temporárias neste destino. Desconecte uma delas antes de abrir outra."
            ));
        }
        Ok(())
    }

    pub(crate) fn open_transaction_review(&mut self) {
        let Some(live) = self
            .connection(self.tab().and_then(|t| t.connection))
            .and_then(|c| c.live.as_ref())
        else {
            return;
        };
        self.open_tool(Tool::Transaction(Review {
            session: live.info.context.clone(),
            review: None,
        }));
    }
}

impl Review {
    pub(super) fn show(
        &mut self,
        app: &mut App,
        ui: &mut egui::Ui,
        connection: Option<Id>,
        max: f32,
    ) -> bool {
        let Some(c) = app.connection(connection) else {
            return true;
        };
        let Some(live) = c
            .live
            .as_ref()
            .filter(|l| self.session.same_session(&l.info.context))
        else {
            app.notice = Some("A sessão mudou. Revise a transação novamente.".into());
            return true;
        };
        let activity = &live.activity;
        let counts = app.counts(c);
        let ready = app.transaction_ready(c) && !activity.inspect_after_refresh;
        let mut send = None;
        heading(ui, "Transação, sessões e savepoints");
        ui.strong(c.write_label());
        ui.weak(format!("Sessão local {} · {} editores conectados ou em conexão neste destino · {} de {MAX_TEMPORARY} temporários",
            activity.number,counts.editors,counts.temporary));
        ui.weak(format!(
            "Conexões auxiliares da IDE neste destino · catálogo {} · monitor {} · Central DBA {}",
            counts.catalog, counts.monitors, counts.admin
        ));
        if let Some(start) = activity.observed {
            let age = start.elapsed().as_secs();
            let last = activity.last_command.map_or(age, |t| t.elapsed().as_secs());
            ui.label(format!(
                "Transação observada há {age} s · último envio há {last} s (relógio da IDE)"
            ));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        let names = app
            .tabs
            .iter()
            .filter(|t| activity.tabs.contains(&t.id))
            .map(|t| t.display_name())
            .collect::<Vec<_>>()
            .join(", ");
        if !names.is_empty() {
            ui.add(egui::Label::new(format!("Abas participantes · {names}")).truncate())
                .on_hover_text(names);
        }
        ui.separator();
        let state = activity.transaction;
        if state == Transaction::Idle {
            ui.weak("Os pontos de salvamento ficam disponíveis durante uma transação aberta.");
        } else if state == Transaction::Unknown {
            ui.weak("Estado incerto. Verifique a sessão antes de continuar.");
        } else {
            ui.weak(if c.profile.engine == Engine::MySql {
                "No MySQL, reverter até um ponto descarta os posteriores. Liberar remove somente o ponto escolhido. DDL pode confirmar a transação."
            } else if c.profile.engine == Engine::SqlServer {
                "No SQL Server, reverter até um ponto mantém a transação aberta. Os pontos de salvamento são liberados ao encerrar a transação."
            } else { "A IDE lista os pontos criados aqui e confirmados pelo banco. SQL manual, DDL ou rotinas podem invalidá-los. Reverter ou liberar um ponto descarta também os posteriores." });
        }
        if let Some(request) = self.review {
            let n = match request {
                TxRequest::Release(n) | TxRequest::RollbackTo(n) => n,
                _ => return true,
            };
            let msg = if matches!(request, TxRequest::RollbackTo(_)) {
                "Reverter as alterações de todas as abas desta sessão até"
            } else {
                "Liberar o ponto sem confirmar a transação"
            };
            ui.colored_label(
                ui::palette(ui).danger,
                format!("{msg} {}?", activity.marker(n)),
            );
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        ready && state.allows(request) && activity.savepoints.contains(&n),
                        egui::Button::new("Confirmar"),
                    )
                    .clicked()
                {
                    send = Some(request);
                }
                if ui.button("Voltar").clicked() {
                    self.review = None;
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Verificar estado"))
                    .clicked()
                {
                    send = Some(TxRequest::Inspect);
                }
                if let Some(n) = activity.sequence.checked_add(1)
                    && ui
                        .add_enabled(
                            ready && state == Transaction::Open && activity.savepoints.len() < 64,
                            egui::Button::new("Criar savepoint"),
                        )
                        .clicked()
                {
                    send = Some(TxRequest::Savepoint(n));
                }
            });
            egui::ScrollArea::vertical()
                .max_height((max - 120.).max(80.))
                .show(ui, |ui| {
                    for &n in activity.savepoints.iter().rev() {
                        ui.horizontal_wrapped(|ui| {
                            ui.monospace(activity.marker(n));
                            let rollback = TxRequest::RollbackTo(n);
                            let release = TxRequest::Release(n);
                            if ui
                                .add_enabled(
                                    ready && state.allows(rollback),
                                    egui::Button::new("Reverter até aqui…"),
                                )
                                .clicked()
                            {
                                self.review = Some(rollback);
                            }
                            if !matches!(c.profile.engine, Engine::Oracle | Engine::SqlServer)
                                && ui
                                    .add_enabled(
                                        ready && state.allows(release),
                                        egui::Button::new("Liberar…"),
                                    )
                                    .clicked()
                            {
                                self.review = Some(release);
                            }
                        });
                    }
                });
        }
        if let Some(request) = send
            && let Some(live) = app
                .connections
                .iter_mut()
                .find(|c| Some(c.id) == connection)
                .and_then(|c| c.live.as_mut())
                .filter(|l| self.session.same_session(&l.info.context))
        {
            app.notice = live.transaction_request(request).err();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn counts_only_live_or_connecting_editors_on_the_same_target() {
        let mut profiles = vec![database::Profile::default(); MAX_TEMPORARY + 2];
        profiles[1].database = "different".into();
        let mut app = App::new(
            &Default::default(),
            Ok(settings::Settings {
                profiles,
                ..Default::default()
            }),
        );
        for (index, c) in app.connections.iter_mut().enumerate() {
            c.saved = index == 0;
            c.connecting = Some(crate::model::Session::with_catalog(Default::default()));
        }
        let counts = app.counts(&app.connections[0]);
        assert_eq!(counts.temporary, MAX_TEMPORARY);
        assert_eq!(counts.editors, MAX_TEMPORARY + 1);
        assert!(app.check_temporary_limit(&app.connections[0]).is_err());
        app.connections[2].connecting = None;
        assert!(app.check_temporary_limit(&app.connections[0]).is_ok());
    }
}

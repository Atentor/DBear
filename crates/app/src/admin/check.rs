//! Re-sample exactly the report used to prepare a generated change. A changed
//! selection, profile, session, partial response or failed read invalidates it.
use super::{App, Center, Id, Reader, Report, ReportView, SessionContext};
use crate::model::Dialog;

pub(crate) struct Expected {
    report: Report,
    owner: SessionContext,
    rows: Vec<Vec<Option<String>>>,
}
impl Expected {
    // A restored review never inherits the authority of the original physical session.
    pub(crate) fn expired() -> Box<Self> {
        Self::structure(database::WorkspaceContext::default().into(), vec![])
    }
    pub(super) fn structure(owner: SessionContext, rows: Vec<Vec<Option<String>>>) -> Box<Self> {
        Box::new(Self {
            report: Report::Structure,
            owner,
            rows,
        })
    }
    pub(super) fn from_center(center: &Center) -> Option<Box<Self>> {
        if center.report != Report::Settings {
            return None;
        }
        Some(Box::new(Self {
            owner: center.owner.clone()?,
            report: center.report,
            rows: vec![
                center
                    .data
                    .as_ref()?
                    .rows
                    .get(center.grid.selected_row()?)?
                    .clone(),
            ],
        }))
    }
    fn unchanged(&self, now: &[Vec<Option<String>>]) -> bool {
        if self.report == Report::Settings {
            self.rows.iter().all(|r| now.contains(r))
        } else {
            self.rows == now
        }
    }
}
pub(crate) struct Check {
    tab: Id,
    connection: Id,
    reader: Reader,
    query: String,
    sql: String,
    all: bool,
}

impl App {
    pub(crate) fn validate_change(&mut self, sql: &str, all: bool) -> bool {
        let Some(tab) = self.tab().filter(|t| t.pristine_generated()) else {
            return true;
        };
        let Some(expected) = &tab.expected else {
            return true;
        };
        let Some(conn) = self.connection(tab.connection) else {
            return false;
        };
        if conn.profile.read_only
            || conn
                .live
                .as_ref()
                .is_none_or(|l| !expected.owner.same_session(&l.info.context))
        {
            self.notice =
                Some("O destino mudou ou está protegido. Refaça a coleta antes de aplicar.".into());
            return false;
        }
        let result = Reader::open(conn, &self.ctx, Some(expected.report)).and_then(|reader| {
            Ok(Check {
                tab: tab.id,
                connection: conn.id,
                reader,
                query: expected.report.sql(conn.profile.engine, None)?,
                sql: sql.to_string(),
                all,
            })
        });
        match result {
            Ok(check) => self.dialog = Some(Dialog::CheckChange(Box::new(check))),
            Err(e) => self.notice = Some(e),
        }
        false
    }
    pub(crate) fn change_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::CheckChange(mut check)) = self.dialog.take() else {
            return;
        };
        let modal = ui::dialog(ctx, egui::Id::unique("check-admin-change"), 460., |ui| {
            ui.heading("Conferindo o destino");
            ui.label("Verificando se a definição mudou desde a coleta original…");
            if ui.button("Cancelar").clicked() {
                ui.close();
            }
        });
        if modal.should_close() {
            check.reader.session.cancel();
            return;
        }
        match check.reader.poll(&check.query, ctx) {
            Ok(Some(set)) => {
                let valid = self.tab().is_some_and(|t| {
                    t.id == check.tab
                        && t.connection == Some(check.connection)
                        && t.pristine_generated()
                        && t.expected.as_ref().is_some_and(|e| e.unchanged(&set.rows))
                }) && !check.reader.partial
                    && self.connection(Some(check.connection)).is_some_and(|c| {
                        !c.profile.read_only
                            && c.live
                                .as_ref()
                                .is_some_and(|l| l.info.context.same_session(&check.reader.owner))
                    });
                if !valid {
                    self.notice=Some("Os dados de referência ou o destino mudaram. Nada enviado. Atualize a Central DBA e gere o SQL novamente.".into());
                    return;
                }
                // This one approval is consumed synchronously. Every subsequent
                // execution must go through the check again.
                let target = self.tab_mut().unwrap().expected.take();
                self.execute_checked(check.all, Some((check.tab, check.connection, &check.sql)));
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == check.tab) {
                    t.expected = target;
                }
            }
            Ok(None) => self.dialog = Some(Dialog::CheckChange(check)),
            Err(e) => {
                self.notice = Some(format!(
                    "Não foi possível confirmar o destino. Nada enviado. {e}"
                ))
            }
        }
    }
}

#[test]
fn changed_or_removed_column_invalidates_preview() {
    let before = vec![vec![
        Some("T".into()),
        Some("ID".into()),
        Some("integer".into()),
    ]];
    let check = Expected::structure(database::WorkspaceContext::default().into(), before.clone());
    assert!(check.unchanged(&before));
    let mut changed = before;
    changed[0][2] = Some("text".into());
    assert!(!check.unchanged(&changed));
    assert!(!check.unchanged(&[]));
}

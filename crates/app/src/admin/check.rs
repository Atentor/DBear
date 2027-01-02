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
        let owner = center.owner.clone()?;
        let source = &center.data.as_ref()?.rows;
        let sql_server = owner.engine == database::Engine::SqlServer;
        let rows = match center.report {
            // A reviewed batch can contain rows other than the current selection.
            Report::Roles | Report::Grants | Report::Access if sql_server => source.clone(),
            Report::Settings => vec![source.get(center.grid.selected_row()?)?.clone()],
            Report::Tables | Report::Indexes | Report::Constraints if sql_server => {
                let mut row = source.get(center.grid.selected_row()?)?.clone();
                // The UI interpolates a local Δ bytes after the size column.
                if center.report == Report::Tables && row.len() == 13 {
                    row.remove(3);
                }
                vec![row]
            }
            _ => return None,
        };
        Some(Box::new(Self {
            owner,
            report: center.report,
            rows,
        }))
    }
    fn unchanged(&self, now: &[Vec<Option<String>>]) -> bool {
        match self.report {
            Report::Settings | Report::Constraints => self.rows.iter().all(|r| now.contains(r)),
            Report::Tables | Report::Indexes => {
                // Live counts, page use and statistics timestamps change naturally.
                // Include physical IDs and schema changes in the comparison.
                let (len, variable) = if self.report == Report::Tables {
                    (12, 2..6)
                } else {
                    (20, 11..16)
                };
                self.rows.iter().all(|before| {
                    before.len() == len
                        && now.iter().any(|row| {
                            row.len() == len
                                && row
                                    .iter()
                                    .zip(before)
                                    .enumerate()
                                    .all(|(i, (a, b))| variable.contains(&i) || a == b)
                        })
                })
            }
            _ => self.rows == now,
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
                query: expected
                    .report
                    .sql(conn.profile.engine, Some(&expected.owner.schema))?,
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

#[test]
fn mssql_generated_changes_reject_replaced_targets_but_allow_counters_to_advance() {
    let mut check = Expected::structure(database::WorkspaceContext::default().into(), vec![]);
    for (report, len, metric, id) in [(Report::Tables, 12, 3, 11), (Report::Indexes, 20, 11, 17)] {
        check.report = report;
        check.rows = vec![vec![Some("1".into()); len]];
        let mut current = check.rows.clone();
        current[0][metric] = Some("42".into());
        assert!(check.unchanged(&current));
        current[0][id] = Some("2".into());
        assert!(!check.unchanged(&current));
        assert!(!check.unchanged(&[]));
    }
    check.report = Report::Access;
    check.rows = vec![
        vec![Some("principal A".into())],
        vec![Some("principal B".into())],
    ];
    assert!(!check.unchanged(&check.rows[0..1]));
}

//! Report navigation belongs to one physical login. Never retain result sets in
//! the history. Use the latest column masks even when going back to an old filter.
use super::{Center, Engine, Report, ReportView, ResultSet, actions::Actions};
use data_grid::ReportViewState;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Browser {
    back: Vec<Visit>,
    forward: Vec<Visit>,
    views: HashMap<Report, View>,
    queues: HashMap<Report, Actions>,
    restore: Option<View>,
    filter: Option<(usize, String)>,
    pub(super) select: Option<Identity>,
    pub(super) panel: Panel,
    pub(super) compact: bool,
    pub(super) search: String,
    pub(super) reveal: bool,
}
#[derive(Default, Copy, Clone, PartialEq, Eq)]
pub(super) enum Panel {
    #[default]
    None,
    Details,
    Actions,
}
struct Visit {
    report: Report,
    view: Option<View>,
}
#[derive(Clone)]
struct View {
    columns: Vec<String>,
    state: ReportViewState,
    identity: Option<Identity>,
}
#[derive(Clone)]
pub(super) struct Identity(Vec<String>);
impl Identity {
    fn capture(report: Report, set: &ResultSet, row: usize) -> Option<Self> {
        let width = match report {
            Report::Tables | Report::Structure => 2,
            // PRIMARY and named MySQL indexes can recur on several tables.
            Report::Indexes => 3,
            Report::Settings | Report::Roles => 1,
            Report::Access => 4,
            Report::Partitions => 3,
            _ => return None,
        };
        Some(Self(
            set.rows
                .get(row)?
                .get(..width)?
                .iter()
                .cloned()
                .collect::<Option<Vec<_>>>()?,
        ))
    }
    pub(super) fn find(&self, set: &ResultSet) -> Option<usize> {
        let mut rows = set.rows.iter().enumerate().filter(|(_, row)| {
            row.len() >= self.0.len()
                && row
                    .iter()
                    .zip(&self.0)
                    .all(|(value, s)| value.as_ref() == Some(s))
        });
        let index = rows.next()?.0;
        rows.next().is_none().then_some(index)
    }
}
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Link {
    pub(super) report: Report,
    pub(super) name: &'static str,
    pub(super) column: usize,
    pub(super) value: String,
}
impl Browser {
    pub(super) fn reset(&mut self) {
        self.panel = Panel::None;
        self.restore = None;
        self.filter = None;
        self.select = None;
    }
    pub(super) fn previous(&self) -> Option<&'static str> {
        self.back.last().map(|v| v.report.title())
    }
    pub(super) fn next(&self) -> Option<&'static str> {
        self.forward.last().map(|v| v.report.title())
    }
    pub(super) fn pending(&self, report: Report) -> usize {
        self.queues.get(&report).map_or(0, Actions::pending)
    }
    pub(super) fn apply(
        &mut self,
        report: Report,
        set: &ResultSet,
        grid: &mut data_grid::DataGrid,
    ) {
        if let Some(mut view) = self.restore.take().filter(|v| v.columns == set.columns) {
            if let Some(latest) = self.views.get(&report).filter(|v| v.columns == set.columns) {
                view.state.with_masks_from(&latest.state);
            }
            grid.restore_report_view(view.state);
            self.select = view.identity;
        }
        if let Some((column, value)) = self.filter.take() {
            self.select = None;
            grid.set_report_filter(Some(column), &value, true);
        }
    }
}
impl Center {
    fn bookmark(&mut self) -> Visit {
        let report = self.report;
        let view = if report.restricted() {
            None
        } else if let Some(set) = self.data.as_ref() {
            let identity = self
                .grid
                .selected_row()
                .filter(|_| self.grid.masked_count() == 0)
                .and_then(|row| Identity::capture(report, set, row));
            let view = View {
                columns: set.columns.clone(),
                state: self.grid.report_view(),
                identity,
            };
            self.browser.views.insert(report, view.clone());
            Some(view)
        } else {
            self.browser.restore.take()
        };
        Visit { report, view }
    }
    fn load_visit(&mut self, next: Visit) {
        if self.actions.pending() > 0 {
            self.actions.clear_selection();
            self.browser
                .queues
                .insert(self.report, std::mem::take(&mut self.actions));
        }
        self.change(next.report);
        self.actions = self.browser.queues.remove(&next.report).unwrap_or_default();
        self.browser.restore = next.view;
        self.browser.reveal = true;
        self.browser.search.clear();
    }
    pub(super) fn visit(&mut self, next: Report, link: Option<Link>) {
        if next == self.report && link.is_none() {
            if !next.restricted() || self.authorized {
                self.request();
            }
            return;
        }
        let old = self.bookmark();
        self.browser.back.push(old);
        if self.browser.back.len() > 32 {
            self.browser.back.remove(0);
        }
        self.browser.forward.clear();
        let view = self.browser.views.get(&next).cloned();
        self.load_visit(Visit { report: next, view });
        if let Some(link) = link {
            self.browser.filter = Some((link.column, link.value));
        }
    }
    pub(super) fn go(&mut self, back: bool) {
        let Some(next) = (if back {
            self.browser.back.pop()
        } else {
            self.browser.forward.pop()
        }) else {
            return;
        };
        let old = self.bookmark();
        if back {
            self.browser.forward.push(old);
        } else {
            self.browser.back.push(old);
        }
        self.load_visit(next);
    }
}

// Columns here are physical projection indices, never display or sorted positions.
// Each link is a local equality filter applied after the destination report loads.
pub(super) fn links(
    report: Report,
    engine: Engine,
    schema: &str,
    set: &ResultSet,
    index: usize,
) -> Vec<Link> {
    use Report::*;
    let Some(row) = set.rows.get(index) else {
        return vec![];
    };
    let cell = |n: usize| row.get(n).and_then(Option::as_deref);
    let pg = engine == Engine::PostgreSql;
    let mssql = engine == Engine::SqlServer;
    let mut out = Vec::new();
    let mut add = |r: Report, name: &'static str, col: usize, value: Option<&str>| {
        if report != r
            && let Some(s) = value.filter(|s| !s.is_empty())
        {
            out.push(Link {
                report: r,
                name,
                column: col,
                value: s.into(),
            })
        }
    };
    let table = match report {
        Access if mssql && cell(7) != Some("USER_TABLE") => None,
        Tables | Access if cell(0) == Some(schema) => cell(1),
        Indexes
            if cell(0) == Some(schema)
                && (engine != Engine::Oracle || cell(11) == Some(schema)) =>
        {
            cell(2)
        }
        Structure | Constraints => cell(0),
        DefaultAccess if pg && cell(0) == Some(schema) => cell(1),
        Dependencies if cell(0) == Some("FK") => cell(1),
        Partitions if cell(0) == Some(schema) => cell(1),
        _ => None,
    };
    if let Some(t) = table {
        add(Tables, "Estatísticas da tabela", 1, Some(t));
        add(Indexes, "Índices", 2, Some(t));
        add(Structure, "Colunas", 0, Some(t));
        add(Constraints, "Constraints", 0, Some(t));
        add(Access, "Permissões", 1, Some(t));
        if pg {
            add(DefaultAccess, "Políticas", 1, Some(t));
        }
        if !pg {
            add(Partitions, "Partições", 1, Some(t));
        }
        add(Dependencies, "Dependências diretas", 1, Some(t));
    }
    match report {
        Roles | Grants | Access | DefaultAccess if report != DefaultAccess || mssql => {
            let role = cell(if matches!(report, Access | DefaultAccess) {
                2
            } else {
                0
            });
            add(Roles, "Usuário ou papel", 0, role);
            add(Grants, "Papéis herdados", 0, role);
            add(Access, "Objetos concedidos", 2, role);
            if mssql {
                add(DefaultAccess, "Permissões no banco e schema", 2, role);
                if report == Grants {
                    add(Roles, "Papel concedido", 0, cell(1));
                }
                if report == Access
                    && cell(0) == Some(schema)
                    && matches!(
                        cell(7),
                        Some(
                            "VIEW"
                                | "SQL_STORED_PROCEDURE"
                                | "SQL_SCALAR_FUNCTION"
                                | "SQL_INLINE_TABLE_VALUED_FUNCTION"
                                | "SQL_TABLE_VALUED_FUNCTION"
                        )
                    )
                {
                    add(Code, "Código do objeto", 0, cell(1));
                    add(Dependencies, "Dependências diretas", 1, cell(1));
                }
            } else if !pg {
                add(DefaultAccess, "Privilégios de sistema", 0, role);
            }
        }
        Files if mssql => add(Space, "Ocupação do filegroup", 2, cell(4)),
        Space if mssql => add(Files, "Arquivos do filegroup", 4, cell(2)),
        Files if engine == Engine::Oracle => {
            add(Space, "Uso do tablespace", 0, cell(0));
            add(Tables, "Tabelas", 7, cell(0));
        }
        Space if engine == Engine::Oracle => {
            add(Files, "Arquivos do tablespace", 0, cell(0));
            add(Tables, "Tabelas", 7, cell(0));
        }
        Partitions if pg && cell(2) == Some(schema) => {
            add(Tables, "Estatísticas da tabela pai", 1, cell(3))
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn set(values: &[&str]) -> ResultSet {
        ResultSet {
            rows: vec![values.iter().map(|s| Some(s.to_string())).collect()],
            columns: values.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }
    #[test]
    fn mssql_links_follow_the_grantee_and_preserve_object_type() {
        let engine = Engine::SqlServer;
        let proc = set(&[
            "s",
            "p",
            "u",
            "EXECUTE",
            "GRANT",
            "dbo",
            "",
            "SQL_STORED_PROCEDURE",
        ]);
        let items = links(Report::Access, engine, "s", &proc, 0);
        assert!(
            items
                .iter()
                .any(|l| l.report == Report::DefaultAccess && l.column == 2 && l.value == "u")
        );
        assert!(
            items
                .iter()
                .any(|l| l.report == Report::Code && l.value == "p")
        );
        assert!(
            !items
                .iter()
                .any(|l| matches!(l.report, Report::Tables | Report::Indexes))
        );
        let permissions = set(&["SCHEMA", "s", "u", "SELECT", "GRANT", "dbo"]);
        assert!(
            links(Report::DefaultAccess, engine, "s", &permissions, 0)
                .iter()
                .any(|l| l.report == Report::Roles && l.value == "u")
        );
    }
    #[test]
    fn related_objects_are_exact_and_local() {
        let s = set(&["SC", "I", "Pedido"]);
        assert!(links(Report::Indexes, Engine::Oracle, "SC", &s, 0).is_empty());
        assert!(links(Report::Tables, Engine::PostgreSql, "other", &s, 0).is_empty());
        let links = links(Report::Indexes, Engine::PostgreSql, "SC", &s, 0);
        assert!(
            links
                .iter()
                .any(|l| l.report == Report::Tables && l.column == 1 && l.value == "Pedido")
        );
        assert!(!links.iter().any(|l| l.report == Report::Indexes));
    }
    #[test]
    fn back_and_forward_have_a_limit_and_restricted_reports_require_new_consent() {
        let mut c = Center::default();
        c.visit(Report::Ash, None);
        c.authorized = true;
        c.visit(Report::Tables, None);
        c.go(true);
        assert_eq!(c.report, Report::Ash);
        assert!(!c.authorized && !c.refresh);
        c.go(false);
        assert_eq!(c.report, Report::Tables);
        for _ in 0..40 {
            c.visit(Report::Access, None);
            c.visit(Report::Structure, None);
        }
        assert_eq!(c.browser.back.len(), 32);
        c.go(true);
        c.visit(Report::Top, None);
        assert!(c.browser.next().is_none());
    }
    #[test]
    fn previous_selection_uses_unique_identity() {
        let mut s = set(&["sc", "pedido", "1"]);
        let key = Identity::capture(Report::Tables, &s, 0).unwrap();
        s.rows
            .insert(0, vec![Some("sc".into()), Some("outro".into())]);
        assert_eq!(key.find(&s), Some(1));
        s.rows.push(s.rows[1].clone());
        assert_eq!(key.find(&s), None);
    }
}

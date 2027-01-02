//! Resolve a report row in the originating workspace. A name is only a lookup
//! key. The inspector is opened after confirming kind, identity and child.
use super::{App, Connection, Engine, Id, Report, ResultSet, SessionContext};
use crate::model::{NavigationFocus, catalog_reader::Reader};
use database::{Catalog, CatalogScope, DbObject, ObjectKind as Kind};
use explorer::{Action, Group, Target as Node};

#[derive(Clone)]
enum Match {
    Exact(Kind),
    Relation,
    View,
    OracleGrant,
    Routine(String),
}

#[derive(Clone)]
struct Object {
    name: String,
    kind: Match,
    oid: Option<u32>,
}

#[derive(Clone)]
enum Child {
    Column(String),
    Item(&'static str, String),
}

#[derive(Clone)]
pub(super) struct Target {
    owner: SessionContext,
    report: Report,
    object: Object,
    child: Option<Child>,
    related: Option<Object>,
    default: Option<&'static str>,
}

pub(super) fn open_columns(report: Report, engine: Engine) -> &'static [usize] {
    match report {
        Report::Tables | Report::Access => &[1],
        Report::Indexes => &[1, 2],
        Report::Dependencies => &[1, 4],
        Report::Partitions if engine != Engine::PostgreSql => &[1, 2],
        Report::Partitions => &[1, 3],
        Report::DefaultAccess if engine == Engine::PostgreSql => &[1, 2],
        Report::Structure | Report::Constraints => &[0, 1],
        Report::Code => &[0],
        _ => &[],
    }
}

fn kind(s: &str, pg: bool) -> Option<Match> {
    use Kind::*;
    Some(match s {
        "TABLE" | "FK" | "r" | "p" => Match::Exact(Table),
        "VIEW" if pg => Match::View,
        "VIEW" | "v" => Match::Exact(View),
        "MATERIALIZED VIEW" | "m" => Match::Exact(MaterializedView),
        "f" => Match::Exact(ForeignTable),
        "FUNCTION" if pg => Match::Routine(String::new()), // trigger function
        "FUNCTION" => Match::Exact(Function),
        "PROCEDURE" => Match::Exact(Procedure),
        "EVENT" => Match::Exact(Event),
        "PACKAGE" => Match::Exact(Package),
        "PACKAGE BODY" => Match::Exact(PackageBody),
        "TYPE" => Match::Exact(DataType),
        "INDEX" | "i" | "I" => Match::Exact(Index),
        "SYNONYM" => Match::Exact(Synonym),
        "TRIGGER" if pg => Match::Relation,
        "TRIGGER" => Match::Exact(Trigger),
        "SEQUENCE" | "S" => Match::Exact(Sequence),
        _ => return None,
    })
}

pub(super) fn target(
    report: Report,
    engine: Engine,
    set: &ResultSet,
    row: usize,
    owner: &SessionContext,
) -> Option<Target> {
    if owner.engine != engine || owner.schema.is_empty() {
        return None;
    }
    let row = set.rows.get(row)?;
    let value = |n: usize| {
        row.get(n)?
            .as_deref()
            .filter(|s| !s.is_empty() && !s.contains('\0'))
    };
    let local = |n| value(n) == Some(owner.schema.as_str());
    let pg = engine == Engine::PostgreSql;
    let object = |n, kind| {
        Some(Object {
            name: value(n)?.to_owned(),
            kind,
            oid: None,
        })
    };
    let mut related = None;
    let mut child = None;
    let mut default = None;
    let mut primary = match report {
        Report::Tables if local(0) => object(1, Match::Relation)?,
        Report::Indexes if local(0) && matches!(engine, Engine::MySql | Engine::SqlServer) => {
            // Index names (notably PRIMARY) are local to each MySQL table.
            child = Some(Child::Item("Índices", value(1)?.into()));
            object(2, Match::Exact(Kind::Table))?
        }
        Report::Indexes if local(0) => {
            if pg || local(11) {
                related = object(2, Match::Relation);
            }
            object(1, Match::Exact(Kind::Index))?
        }
        Report::Partitions if local(0) => {
            if pg && local(2) {
                related = object(3, Match::Exact(Kind::Table));
            }
            if !pg {
                default = Some("Partições");
            }
            object(1, Match::Relation)?
        }
        Report::Structure => {
            child = Some(Child::Column(value(1)?.into()));
            object(0, Match::Relation)?
        }
        Report::Constraints => {
            let fk = matches!(
                value(if engine == Engine::Oracle { 4 } else { 2 })?,
                "f" | "R" | "FOREIGN KEY"
            );
            child = Some(Child::Item(
                if fk {
                    "Chaves estrangeiras"
                } else {
                    "Restrições"
                },
                value(1)?.into(),
            ));
            object(0, Match::Relation)?
        }
        Report::Dependencies => {
            let ty = value(0)?;
            if local(3)
                && (engine != Engine::Oracle || matches!(row.get(6), Some(None)))
                && (engine != Engine::SqlServer || (value(6).is_none() && value(7).is_none()))
                && let Some(k) = value(5).and_then(|v| kind(v, pg))
            {
                related = object(4, k);
            }
            if ty == "TRIGGER" && pg {
                child = Some(Child::Item("Triggers", value(2)?.into()));
            }
            object(1, kind(ty, pg)?)?
        }
        Report::Code if pg => {
            let args = row.get(1)?.as_deref()?;
            object(
                0,
                if args == "VIEW" {
                    Match::Exact(Kind::View)
                } else {
                    Match::Routine(args.into())
                },
            )?
        }
        Report::Code => object(0, kind(value(1)?, false)?)?,
        Report::Access if local(0) => {
            default = Some("Permissões");
            object(
                1,
                if engine == Engine::SqlServer {
                    Match::Exact(match value(7)? {
                        "USER_TABLE" => Kind::Table,
                        "VIEW" => Kind::View,
                        "SQL_STORED_PROCEDURE" | "CLR_STORED_PROCEDURE" => Kind::Procedure,
                        "SQL_SCALAR_FUNCTION"
                        | "SQL_TABLE_VALUED_FUNCTION"
                        | "SQL_INLINE_TABLE_VALUED_FUNCTION"
                        | "CLR_SCALAR_FUNCTION"
                        | "CLR_TABLE_VALUED_FUNCTION" => Kind::Function,
                        "SEQUENCE_OBJECT" => Kind::Sequence,
                        "SYNONYM" => Kind::Synonym,
                        _ => return None,
                    })
                } else if engine != Engine::Oracle {
                    Match::Relation
                } else {
                    Match::OracleGrant
                },
            )?
        }
        Report::DefaultAccess if pg && local(0) => {
            child = Some(Child::Item("Políticas", value(2)?.into()));
            object(1, Match::Relation)?
        }
        _ => return None,
    };
    if engine == Engine::SqlServer {
        // Names can be reused between the report and a fresh catalog lookup.
        let field = match report {
            Report::Tables => row.len().checked_sub(1),
            Report::Indexes => Some(16),
            Report::Constraints => Some(12),
            Report::Access => Some(9),
            _ => None,
        };
        if let Some(i) = field {
            primary.oid = Some(value(i)?.parse().ok()?);
        }
    }
    Some(Target {
        owner: owner.clone(),
        report,
        object: primary,
        child,
        related,
        default,
    })
}

impl Target {
    /// Resolve secondary names using the same checks as the inspector menu.
    /// Never fall back to the primary object when a related name is unavailable.
    pub(super) fn for_cell(self, column: usize) -> Option<(Self, Option<&'static str>)> {
        let engine = self.owner.engine;
        if !open_columns(self.report, engine).contains(&column) {
            return None;
        }
        let page = match (self.report, column) {
            (Report::Indexes, 2)
            | (Report::Structure | Report::Constraints, 0)
            | (Report::DefaultAccess, 1) => "Tabela",
            (Report::Partitions, 1) if engine != Engine::PostgreSql => "Tabela",
            (Report::Partitions, 3) => "Tabela pai",
            (Report::Dependencies, 4) => "Referência",
            _ => return Some((self, None)),
        };
        self.pages().contains(&page).then_some((self, Some(page)))
    }
    pub(super) fn label(&self) -> String {
        let label = format!("{}.{}", self.owner.schema, self.object.name);
        match &self.child {
            Some(Child::Column(name) | Child::Item(_, name)) => format!("{label} · {name}"),
            None => {
                if let Match::Routine(args) = &self.object.kind {
                    format!("{label}({args})")
                } else {
                    label
                }
            }
        }
    }
    pub(super) fn pages(&self) -> &'static [&'static str] {
        match self.report {
            Report::Structure | Report::Constraints | Report::DefaultAccess => {
                &["Tabela", "Dados", "DDL", "Impacto"]
            }
            Report::Indexes if matches!(self.owner.engine, Engine::MySql | Engine::SqlServer) => {
                &["Tabela", "Colunas", "DDL", "Impacto"]
            }
            Report::Indexes if self.related.is_some() => &["Tabela", "Colunas", "DDL", "Impacto"],
            Report::Indexes => &["Colunas", "DDL", "Impacto"],
            Report::Partitions if self.related.is_some() => {
                &["Tabela pai", "Dados", "DDL", "Impacto"]
            }
            Report::Partitions if self.owner.engine != Engine::PostgreSql => {
                &["Tabela", "Dados", "DDL", "Impacto"]
            }
            Report::Partitions => &["Dados", "DDL", "Impacto"],
            Report::Tables => &[
                "Dados",
                "Colunas",
                "DDL",
                "Diagrama",
                "Impacto",
                "Permissões",
            ],
            Report::Access
                if self.owner.engine == Engine::SqlServer
                    && !matches!(self.object.kind, Match::Exact(Kind::Table | Kind::View)) =>
            {
                &["DDL", "Impacto"]
            }
            Report::Access if self.owner.engine != Engine::Oracle => &["Dados", "DDL", "Impacto"],
            Report::Dependencies if self.related.is_some() => &["Referência", "DDL", "Impacto"],
            Report::Code if self.owner.engine == Engine::Oracle => {
                &["Fonte", "DDL", "Erros", "Impacto"]
            }
            _ => &["DDL", "Impacto"],
        }
    }

    fn resolve(mut self, page: Option<&'static str>) -> Option<(Self, Option<&'static str>)> {
        let Some(page) = page else {
            let default = self.default;
            return Some((self, default));
        };
        if !self.pages().contains(&page) {
            return None;
        }
        self.child = None;
        let requested = match page {
            "Tabela"
                if self.report != Report::Indexes
                    || matches!(self.owner.engine, Engine::MySql | Engine::SqlServer) =>
            {
                None
            }
            "Tabela" | "Tabela pai" | "Referência" => {
                self.object = self.related.take()?;
                None
            }
            other => Some(other),
        };
        Some((self, requested))
    }

    fn lookup(&self) -> CatalogScope {
        CatalogScope::Lookup {
            schema: Some(self.owner.schema.clone()),
            name: self.object.name.clone(),
        }
    }

    fn identify<'a>(&self, catalog: &'a Catalog) -> Result<Option<&'a DbObject>, String> {
        if !catalog.matches_context(&self.owner) {
            return Err("Catálogo de outro workspace.".into());
        }
        let mut objects = catalog
            .schemas
            .iter()
            .flat_map(|s| &s.objects)
            .filter(|obj| self.object.matches(obj));
        let found = objects.next();
        if objects.next().is_some() {
            return Err(
                "Há mais de um objeto compatível. Confira o tipo e a assinatura no Explorador."
                    .into(),
            );
        }
        Ok(found)
    }
    fn inspector(
        &self,
        catalog: &Catalog,
        obj: &DbObject,
        page: Option<&'static str>,
    ) -> Result<Action, String> {
        let schema = &self.owner.schema;
        let node = match &self.child {
            None => Node::Object(schema, obj),
            Some(Child::Column(name)) => Node::Column(
                schema,
                obj,
                obj.columns
                    .iter()
                    .find(|c| &c.name == name)
                    .ok_or("Coluna indisponível. Atualize o relatório.")?,
            ),
            Some(Child::Item(section, name)) => {
                if !obj
                    .sections
                    .get(*section)
                    .is_some_and(|items| items.contains(name))
                {
                    return Err("O item não consta mais no catálogo. Atualize o relatório.".into());
                }
                Node::Item(Group::table(section, schema, obj), name)
            }
        };
        let Some(Action::Inspect { spec, .. }) = node.open(catalog) else {
            return Err("Inspetor indisponível para este item.".into());
        };
        if let Some(page) = page {
            let available = match page {
                "Dados" => spec.data.is_some(),
                "Diagrama" => spec.diagram.is_some(),
                _ => spec.sections.iter().any(|(title, _)| *title == page),
            };
            if !available {
                return Err(format!(
                    "A seção {page} não está disponível para este objeto."
                ));
            }
        }
        Ok(Action::Inspect { spec, page })
    }
}

impl Object {
    fn matches(&self, obj: &DbObject) -> bool {
        use Kind::*;
        if self.oid.is_some_and(|oid| oid != obj.oid) {
            return false;
        }
        if let Match::Routine(args) = &self.kind {
            return matches!(obj.kind, Function | Procedure)
                && obj.routine_name.as_ref() == Some(&self.name)
                && (obj.name == format!("{}({args})", self.name)
                    || obj.name == format!("{}({args})", super::ident(&self.name)));
        }
        if self.name != obj.name {
            return false;
        }
        match self.kind {
            Match::Exact(kind) => obj.kind == kind,
            Match::Relation => matches!(obj.kind, Table | ForeignTable | MaterializedView | View),
            Match::View => matches!(obj.kind, View | MaterializedView),
            Match::OracleGrant => !matches!(obj.kind, Index | Trigger | PackageBody),
            Match::Routine(_) => false,
        }
    }
}

const CHANGED: &str =
    "O objeto mudou ou deixou de estar visível. Atualize o catálogo e o relatório antes de abrir.";

#[derive(Default)]
pub(super) struct Navigation(Option<Box<Pending>>);
impl Navigation {
    pub(super) fn pending(&self) -> bool {
        self.0.is_some()
    }
    pub(super) fn cancel(&mut self) {
        self.0 = None;
    }
}

struct Pending {
    reader: Reader,
    origin: NavigationFocus,
    revision: u64,
    connection: Id,
    target: Target,
    page: Option<&'static str>,
    updated: Option<std::time::Instant>,
    known: Option<(Kind, u32)>,
    roots: Option<Catalog>,
    names: Option<(CatalogScope, Catalog)>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.reader.cancel_link();
    }
}
impl Pending {
    fn poll(
        &mut self,
        conn: &mut Connection,
        ctx: &egui::Context,
    ) -> Result<Option<Action>, String> {
        let Some((scope, fragment)) = self.reader.poll_link(conn, ctx, &self.target.owner)? else {
            return Ok(None);
        };
        if scope == CatalogScope::Roots {
            // A collapsed explorer may never have requested its initial tree.
            self.roots = Some(fragment);
            self.reader.begin_link(conn, self.target.lookup(), ctx)?;
            ctx.request_repaint();
            return Ok(None);
        }
        let item = self.target.identify(&fragment)?.ok_or(CHANGED)?;
        let identity = (item.kind, item.oid);
        if self.known.is_some_and(|known| known != identity) {
            return Err(CHANGED.into());
        }
        let live = conn.live.as_mut().ok_or(CHANGED)?;
        if self
            .target
            .identify(&live.catalog)?
            .is_some_and(|obj| (obj.kind, obj.oid) != identity)
        {
            return Err(CHANGED.into());
        }

        // Object queries include column and child identities. Keep the name
        // lookup private until both reads succeed. A cancelled click must not
        // publish an incomplete branch as loaded.
        if scope == self.target.lookup() {
            let Some(Action::Inspect { spec, .. }) =
                Node::Object(&self.target.owner.schema, item).open(&fragment)
            else {
                return Err(CHANGED.into());
            };
            let details = spec.scope(&fragment);
            if matches!(details, CatalogScope::Object(..)) {
                self.known = Some(identity);
                self.names = Some((scope, fragment));
                self.reader.begin_link(conn, details, ctx)?;
                ctx.request_repaint();
                return Ok(None);
            }
        } else if self.names.is_none()
            || !matches!(&scope,CatalogScope::Object(owner,kind,oid,name)
            if owner==&self.target.owner.schema && (*kind,*oid)==identity && name==&item.name)
        {
            return Err(CHANGED.into());
        }

        let action = self.target.inspector(&fragment, item, self.page)?;
        if !live.catalog.loaded(&CatalogScope::Roots) {
            live.catalog
                .merge(CatalogScope::Roots, self.roots.take().ok_or(CHANGED)?);
        }
        if let Some((scope, names)) = self.names.take() {
            live.catalog.merge(scope, names);
        }
        live.catalog.merge(scope, fragment);
        self.reader.return_link(live);
        conn.tree.invalidate_catalog();
        Ok(Some(action))
    }
}

impl App {
    pub(super) fn navigate_admin(&mut self, id: Id, target: Target, page: Option<&'static str>) {
        let Some((target, page)) = target.resolve(page) else {
            return;
        };
        let origin = self.navigation_focus();
        let Some(tab) = self
            .tabs
            .iter_mut()
            .find(|t| Some(t.id) == origin.tab && t.connection == Some(id))
        else {
            return;
        };
        let Some(center) = &mut tab.admin else { return };
        center.navigation.cancel();
        let Some(conn) = self.connections.iter_mut().find(|c| c.id == id) else {
            return;
        };
        let Some(live) = &conn.live else { return };
        if self.dialog.is_some()
            || center.busy()
            || center.refresh
            || center.error.is_some()
            || center.report != target.report
            || !target.owner.same_session(&live.info.context)
            || !center
                .owner
                .as_ref()
                .is_some_and(|owner| target.owner.same_session(owner))
            || live.reconciling_oracle()
        {
            self.notice = Some(
                "A origem mudou ou está sendo atualizada. Selecione o objeto novamente.".into(),
            );
            return;
        }
        let known = match target.identify(&live.catalog) {
            Ok(obj) => obj.map(|o| (o.kind, o.oid)),
            Err(e) => {
                self.notice = Some(e);
                return;
            }
        };
        let mut reader = Reader::default();
        let first = if live.catalog.loaded(&CatalogScope::Roots) {
            target.lookup()
        } else {
            CatalogScope::Roots
        };
        if let Err(e) = reader.begin_link(conn, first, &self.ctx) {
            self.notice = Some(format!("Não foi possível consultar o catálogo. {e}"));
            return;
        }
        center.navigation.0 = Some(Box::new(Pending {
            reader,
            origin,
            revision: self.navigation_revision,
            connection: id,
            target,
            page,
            updated: center.updated,
            known,
            roots: None,
            names: None,
        }));
        self.ctx.request_repaint();
    }

    pub(super) fn poll_admin_navigation(&mut self) {
        let focus = self.navigation_focus();
        let mut resolved = None;
        for tab in &mut self.tabs {
            let Some(center) = tab.admin.as_mut() else {
                continue;
            };
            let Some(mut job) = center.navigation.0.take() else {
                continue;
            };
            let id = job.connection;
            if job.origin != focus
                || job.revision != self.navigation_revision
                || tab.connection != Some(id)
                || Some(tab.id) != self.active
                || center.updated != job.updated
                || center.report != job.target.report
                || !center
                    .owner
                    .as_ref()
                    .is_some_and(|owner| owner.same_session(&job.target.owner))
                || center.busy()
                || center.refresh
                || center.error.is_some()
            {
                continue;
            }
            let Some(conn) = self.connections.iter_mut().find(|c| c.id == id) else {
                continue;
            };
            let Some(live) = conn.live.as_ref() else {
                continue;
            };
            if !live.info.context.same_session(&job.target.owner) || live.reconciling_oracle() {
                continue;
            }
            if self.dialog.is_some() {
                center.navigation.0 = Some(job);
                continue;
            }
            match job.poll(conn, &self.ctx) {
                Ok(Some(action)) => resolved = Some((id, action)),
                Ok(None) => center.navigation.0 = Some(job),
                Err(error) => {
                    self.notice = Some(format!(
                        "Não foi possível abrir {}. {error}",
                        job.target.label()
                    ))
                }
            }
        }
        if let Some((id, action)) = resolved {
            if let Some(live) = self
                .connections
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.live.as_ref())
            {
                for tab in self.tabs.iter_mut().filter(|t| t.connection == Some(id)) {
                    if !tab.running()
                        && let Action::Inspect { spec, .. } = &action
                        && tab
                            .object
                            .as_ref()
                            .is_some_and(|o| o.spec.same_object(spec))
                    {
                        tab.sync_object(&live.catalog);
                    }
                    tab.editor.catalog_updated();
                }
            }
            self.object_action(&self.ctx.clone(), id, action);
        }
    }
}

#[cfg(test)]
pub(super) fn integration(app: &mut App, table: &str) {
    use crate::model::Output;
    let tab = app.tab().unwrap();
    let origin = tab.id;
    let id = tab.connection.unwrap();
    let center = tab.admin.as_ref().unwrap();
    let owner = center.owner.as_ref().unwrap();
    let set = center.data.as_ref().unwrap();
    let row = set
        .rows
        .iter()
        .position(|r| {
            r[0].as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(table))
        })
        .unwrap();
    let item = target(Report::Structure, owner.engine, set, row, owner).unwrap();
    let mut parent = None;
    for page in [None, Some("Tabela"), Some("Dados")] {
        // The first inspector read also delivers the CREATE invalidation from
        // the setup session. Wait until the refreshed catalog is published.
        let refresh = std::time::Instant::now();
        while app
            .connection(Some(id))
            .unwrap()
            .live
            .as_ref()
            .unwrap()
            .reconciling_oracle()
        {
            app.poll();
            assert!(app.notice.is_none(), "catalog: {:?}", app.notice);
            assert!(refresh.elapsed() < std::time::Duration::from_secs(35));
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        app.navigate_admin(id, item.clone(), page);
        let start = std::time::Instant::now();
        loop {
            app.poll();
            assert!(app.notice.is_none(), "navigation: {:?}", app.notice);
            if let Some(tab) = app.tab()
                && tab.id != origin
                && !tab.running()
            {
                assert_eq!(tab.connection, Some(id));
                if let Output::Error(error) = &tab.output {
                    panic!("navigation: {error}");
                }
                assert!(matches!(tab.output, Output::Finished(_)));
                let object = tab.object.as_ref().unwrap();
                assert_eq!(object.spec.owner(), Some(item.owner.schema.as_str()));
                match page {
                    None => assert!(object.spec.title.eq_ignore_ascii_case("id")),
                    Some("Tabela") => {
                        assert!(object.spec.title.eq_ignore_ascii_case(table));
                        parent = Some(tab.id);
                    }
                    Some("Dados") => {
                        assert_eq!(Some(tab.id), parent);
                        assert_eq!(object.page_label(), "Dados");
                    }
                    _ => unreachable!(),
                }
                break;
            }
            assert!(
                start.elapsed() < std::time::Duration::from_secs(35),
                "navigation timed out: {page:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        app.activate(Some(origin));
    }
}

#[cfg(test)]
mod tests;

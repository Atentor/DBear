//! The tree shares its scroll area with other connections. Keep just the
//! positions of expanded rows, so scrolling can jump straight to a viewport.
//! The owning connection invalidates this projection when it merges metadata.
use super::{Group, Tree, group, section_icon};
use database::{Catalog, CatalogScope, DbObject, Engine, ObjectKind as Kind};
use egui::Id;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use theme::Icon;

#[derive(Clone, Copy)]
pub(super) struct ObjectAt {
    schema: usize,
    object: usize,
}

impl ObjectAt {
    pub fn get(self, catalog: &Catalog) -> (&str, &DbObject) {
        let schema = &catalog.schemas[self.schema];
        (&schema.name, &schema.objects[self.object])
    }
}

#[derive(Clone, Copy)]
enum Owner {
    Root,
    Schema(usize, Kind),
    Object { at: ObjectAt, show_all: bool },
}

pub(super) struct Folder {
    pub depth: usize,
    pub key: Id,
    pub parent: Id,
    pub open: bool,
    name: &'static str,
    owner: Owner,
}

impl Folder {
    pub fn icon(&self, label: &str) -> Icon {
        if let Owner::Schema(_, kind) = self.owner {
            return group(kind).1;
        }
        section_icon(label).unwrap_or(if self.open {
            Icon::FolderOpen
        } else {
            Icon::Folder
        })
    }

    pub fn group<'a>(&self, catalog: &'a Catalog) -> Group<'a> {
        match self.owner {
            Owner::Root => Group::new(match self.name {
                "Servidor" | "Banco" => "Informações do sistema",
                label => label,
            }),
            Owner::Schema(i, _) => Group::schema(self.name, &catalog.schemas[i].name),
            Owner::Object { at, .. } => {
                let (schema, obj) = at.get(catalog);
                Group::table(self.name, schema, obj)
            }
        }
    }

    pub fn items<'a>(&self, catalog: &'a Catalog) -> &'a [String] {
        let sections = match self.owner {
            Owner::Object { at, .. } => &at.get(catalog).1.sections,
            _ => &catalog.sections,
        };
        sections.get(self.name).map_or(&[], Vec::as_slice)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Row {
    Database { open: bool, multiple: bool },
    Other(usize),
    Schema(usize, bool),
    Folder(usize),
    Item(usize, usize),
    Object(ObjectAt, bool),
    Column(ObjectAt, usize),
    Empty(usize),
    Loading(usize),
    PendingGroup(usize, Kind),
    PendingObject(ObjectAt),
    PendingSection(usize),
    NoMatches,
}

// Keep the starting row of each contiguous run. The scroll area still sees
// the full logical height, but only the viewport needs individual rows.
#[derive(Default)]
pub(super) struct Rows {
    runs: Vec<(usize, Row)>,
    len: usize,
}

impl Rows {
    pub fn len(&self) -> usize {
        self.len
    }

    fn push(&mut self, row: Row) {
        self.run(row, 1);
    }

    fn run(&mut self, row: Row, count: usize) {
        if count > 0 {
            self.runs.push((self.len, row));
            self.len += count;
        }
    }

    pub fn range(&self, range: Range<usize>) -> impl Iterator<Item = Row> {
        let mut run = self
            .runs
            .partition_point(|(start, _)| *start <= range.start);
        range.map(move |i| {
            while self.runs.get(run).is_some_and(|(start, _)| *start <= i) {
                run += 1;
            }
            let (start, row) = self.runs[run - 1];
            let offset = i - start;
            match row {
                Row::Object(mut at, false) => {
                    at.object += offset;
                    Row::Object(at, false)
                }
                Row::Column(at, col) => Row::Column(at, col + offset),
                Row::Item(folder, item) => Row::Item(folder, item + offset),
                _ => {
                    debug_assert_eq!(offset, 0);
                    row
                }
            }
        })
    }
}

// Retain the provider order even for mixed kinds. A contiguous group of
// tables costs one range plus the positions of explicitly expanded objects.
#[derive(Default)]
struct SchemaIndex {
    groups: BTreeMap<Kind, Vec<(Range<usize>, bool)>>,
    expanded: BTreeSet<usize>,
}

#[derive(Default)]
pub(super) struct ObjectIndex {
    database: String,
    schemas: BTreeMap<usize, SchemaIndex>,
}

impl ObjectIndex {
    pub fn set_expanded(&mut self, at: ObjectAt, open: bool) {
        if let Some(schema) = self.schemas.get_mut(&at.schema) {
            if open {
                schema.expanded.insert(at.object);
            } else {
                schema.expanded.remove(&at.object);
            }
        }
    }
}

impl SchemaIndex {
    fn build(
        tree: &Tree,
        schema: &database::Schema,
        schema_id: Id,
        schema_match: bool,
        parents: Option<&HashSet<String>>,
    ) -> Self {
        let mut index = Self::default();
        let needle = tree.search.active.as_str();
        for (i, obj) in schema.objects.iter().enumerate() {
            let all = schema_match || contains(&obj.name, needle);
            if !all
                && !obj.columns.iter().any(|c| contains(&c.name, needle))
                && !obj.sections.values().flatten().any(|s| contains(s, needle))
                && !(expandable(obj.kind) && parents.is_some_and(|p| p.contains(&obj.name)))
            {
                continue;
            }
            let ranges = index.groups.entry(obj.kind).or_default();
            if let Some((range, previous)) = ranges.last_mut()
                && range.end == i
                && *previous == all
            {
                range.end += 1;
            } else {
                ranges.push((i..i + 1, all));
            }
            if expandable(obj.kind) && tree.expanded(schema_id.with(obj.kind).with(obj.oid)) {
                index.expanded.insert(i);
            }
        }
        index
    }
}

impl Row {
    pub fn demand(&self, catalog: &Catalog) -> Option<CatalogScope> {
        match *self {
            Self::PendingGroup(i, kind) => {
                Some(CatalogScope::Group(catalog.schemas[i].name.clone(), kind))
            }
            Self::PendingObject(at) => {
                let (name, obj) = at.get(catalog);
                Some(details(name, obj))
            }
            Self::PendingSection(_) => Some(CatalogScope::Sections),
            _ => None,
        }
    }
}

pub(super) struct Projection {
    pub database: String,
    pub rows: Rows,
    pub folders: Vec<Folder>,
    pub request: Option<CatalogScope>,
    pub viewport: Option<Range<usize>>,
}

pub(super) fn schema_key(name: &str) -> Id {
    Id::unique(("schema", name))
}

pub(super) fn object_key(schema: &str, obj: &DbObject) -> Id {
    schema_key(schema).with(obj.kind).with(obj.oid)
}

// In MySQL the database is the schema, so its object folders are direct children.
pub(super) fn object_depth(engine: Engine) -> usize {
    if engine == Engine::MySql { 4 } else { 6 }
}

pub(super) fn expandable(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Table | Kind::ForeignTable | Kind::View | Kind::MaterializedView | Kind::Package
    )
}

pub(super) fn details(schema: &str, obj: &DbObject) -> CatalogScope {
    CatalogScope::Object(schema.into(), obj.kind, obj.oid, obj.name.clone())
}

fn kinds(engine: Engine) -> impl Iterator<Item = Kind> {
    [
        Kind::Table,
        Kind::ForeignTable,
        Kind::View,
        Kind::MaterializedView,
        Kind::Index,
        Kind::Function,
        Kind::Procedure,
        Kind::Sequence,
        Kind::DataType,
        Kind::Aggregate,
        Kind::Package,
        Kind::PackageBody,
        Kind::Synonym,
        Kind::Trigger,
        Kind::Event,
    ]
    .into_iter()
    .filter(move |kind| match engine {
        Engine::PostgreSql => !matches!(
            kind,
            Kind::Package | Kind::PackageBody | Kind::Synonym | Kind::Trigger | Kind::Event
        ),
        Engine::Oracle => !matches!(kind, Kind::ForeignTable | Kind::Aggregate | Kind::Event),
        Engine::SqlServer => matches!(
            kind,
            Kind::Table
                | Kind::View
                | Kind::Function
                | Kind::Procedure
                | Kind::Sequence
                | Kind::DataType
                | Kind::Aggregate
                | Kind::Synonym
                | Kind::Trigger
        ),
        Engine::MySql => matches!(
            kind,
            Kind::Table
                | Kind::View
                | Kind::Procedure
                | Kind::Function
                | Kind::Trigger
                | Kind::Event
        ),
    })
}

impl Tree {
    /// Resolve a staged Oracle refresh against its fresh identities. The
    /// displayed projection may still refer to the previous catalog.
    pub fn search_scope(&self, catalog: &Catalog) -> Option<CatalogScope> {
        if catalog.engine == Engine::PostgreSql
            || self.search.deadline.is_some()
            || !catalog.loaded(&CatalogScope::Roots)
        {
            return None;
        }
        request(catalog, &self.search.active)
    }

    /// Refresh the user's expansion, not the temporary expansion forced by a
    /// filter. A restored off-screen branch still waits for viewport demand.
    pub fn expanded_scopes(&self, database: &str, catalog: &Catalog) -> Vec<CatalogScope> {
        let root = Id::unique("server");
        let db = root.with(("db", database));
        let expanded = |key: Id| self.open_nodes.contains_key(&key.value());
        if catalog.engine == Engine::PostgreSql
            || !expanded(root.with("dbs"))
            || !expanded(db)
            || (catalog.engine != Engine::MySql && !expanded(db.with("schemas")))
        {
            return Vec::new();
        }
        let mut visible = HashSet::new();
        if self.search.active.is_empty()
            && let Some(view) = &self.projection
            && let Some(viewport) = &view.viewport
            && !viewport.is_empty()
        {
            visible.extend(
                view.rows
                    .range(viewport.start..(viewport.end + 1).min(view.rows.len()))
                    .filter_map(|r| r.demand(catalog)),
            );
        }
        let mut scopes = Vec::new();
        for schema in &catalog.schemas {
            let id = schema_key(&schema.name);
            if catalog.engine != Engine::MySql && !expanded(id) {
                continue;
            }
            let mut open = BTreeSet::new();
            for kind in kinds(catalog.engine) {
                if !expanded(id.with(kind)) {
                    continue;
                }
                let group = CatalogScope::Group(schema.name.clone(), kind);
                if catalog.loaded(&group) || visible.contains(&group) {
                    scopes.push(group);
                    open.insert(kind);
                }
            }
            if !open.is_empty() {
                for obj in &schema.objects {
                    if expandable(obj.kind)
                        && open.contains(&obj.kind)
                        && expanded(id.with(obj.kind).with(obj.oid))
                    {
                        let scope = details(&schema.name, obj);
                        if catalog.loaded(&scope) || visible.contains(&scope) {
                            scopes.push(scope);
                        }
                    }
                }
            }
        }
        scopes
    }
}

fn request(catalog: &Catalog, needle: &str) -> Option<CatalogScope> {
    if !catalog.loaded(&CatalogScope::Roots) {
        return Some(CatalogScope::Roots);
    }
    if needle.is_empty() || catalog.loaded(&CatalogScope::Full) {
        return None;
    }
    if catalog.engine == Engine::PostgreSql {
        return Some(CatalogScope::Full);
    }
    if !catalog.loaded(&CatalogScope::Names) {
        return Some(CatalogScope::Names);
    }
    let owners: Vec<_> = catalog
        .schemas
        .iter()
        .filter(|s| s.objects.iter().any(|o| expandable(o.kind)))
        .map(|s| s.name.clone())
        .collect();
    if !owners.is_empty() {
        let search = CatalogScope::Search(needle.into(), owners);
        if !catalog.loaded(&search) {
            return Some(search);
        }
    }
    (!catalog.loaded(&CatalogScope::Sections)).then_some(CatalogScope::Sections)
}

fn contains(value: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if value.is_ascii() {
        value
            .as_bytes()
            .windows(needle.len())
            .any(|s| s.eq_ignore_ascii_case(needle.as_bytes()))
    } else {
        value.contains(needle) || value.to_lowercase().contains(needle)
    }
}

impl Projection {
    pub fn build(tree: &mut Tree, database: &str, catalog: &Catalog) -> Self {
        if tree.index.database != database {
            tree.index.database = database.into();
            tree.index.schemas.clear();
        }
        let mut view = Self {
            database: database.into(),
            rows: Rows::default(),
            folders: Vec::new(),
            request: None,
            viewport: None,
        };
        let needle = tree.search.active.as_str();
        let search = !needle.is_empty();
        view.request = request(catalog, needle);
        let mut found = false;
        let oracle = catalog.engine == Engine::Oracle;
        let root = Id::unique("server");
        let db = root.with(("db", database));
        let visible = |names: &[&str]| {
            !search
                || names.iter().any(|name| {
                    contains(name, needle)
                        || catalog
                            .sections
                            .get(*name)
                            .is_some_and(|items| items.iter().any(|item| contains(item, needle)))
                })
        };
        let label = if oracle {
            "Serviços e instâncias"
        } else {
            "Bancos de dados"
        };
        if view.folder(tree, 1, root.with("dbs"), label, root, search) {
            let multiple = catalog.databases.iter().any(|name| name != database);
            let open = tree.branch_open(db, search);
            found |= search && contains(database, needle);
            view.rows.push(Row::Database { open, multiple });
            if open {
                if catalog.engine == Engine::MySql
                    || view.folder(tree, 3, db.with("schemas"), "Esquemas", db, search)
                {
                    let mut index = std::mem::take(&mut tree.index);
                    found |= view.schemas(tree, catalog, &mut index);
                    tree.index = index;
                }
                if catalog.engine == Engine::PostgreSql {
                    for name in [
                        "Triggers de evento",
                        "Publicações",
                        "Assinaturas",
                        "Extensões",
                    ] {
                        found |=
                            view.section(tree, catalog, 3, (db.with(name), name), Owner::Root, db);
                    }
                }
                let storage: &[&str] = if catalog.engine == Engine::SqlServer {
                    &["Grupos de arquivos"]
                } else if catalog.engine != Engine::PostgreSql {
                    &["Espaços de tabelas"]
                } else {
                    &["Espaços de tabelas", "Servidores estrangeiros"]
                };
                if visible(storage)
                    && view.folder(tree, 3, db.with("storage"), "Armazenamento", db, search)
                {
                    for &name in storage {
                        found |= view.section(
                            tree,
                            catalog,
                            4,
                            (db.with(name), name),
                            Owner::Root,
                            db.with("storage"),
                        );
                    }
                }
                found |= view.section(
                    tree,
                    catalog,
                    3,
                    (db.with("info"), "Banco"),
                    Owner::Root,
                    db,
                );
                found |= view.section(
                    tree,
                    catalog,
                    3,
                    (
                        db.with("roles"),
                        if catalog.engine == Engine::MySql {
                            "Usuários"
                        } else {
                            "Papéis"
                        },
                    ),
                    Owner::Root,
                    db,
                );
            }
            if catalog.engine.capabilities().list_databases {
                for (i, name) in catalog.databases.iter().enumerate() {
                    if name != database && contains(name, needle) {
                        found = true;
                        view.rows.push(Row::Other(i));
                    }
                }
            }
        }
        let admin: &[&str] = if oracle
            && catalog.loaded(&CatalogScope::Sections)
            && !catalog.sections.contains_key("Bloqueios")
        {
            &["Sessões"]
        } else {
            &["Sessões", "Bloqueios"]
        };
        if visible(admin) && view.folder(tree, 1, root.with("admin"), "Administrar", root, search) {
            for &name in admin {
                found |= view.section(
                    tree,
                    catalog,
                    2,
                    (root.with(name), name),
                    Owner::Root,
                    root.with("admin"),
                );
            }
        }
        found |= view.section(
            tree,
            catalog,
            1,
            (root.with("info"), "Servidor"),
            Owner::Root,
            root,
        );
        if search && view.request.is_some() {
            view.rows.push(Row::Loading(1));
        } else if search && !found && tree.search.collapsed.is_empty() {
            view.rows.push(Row::NoMatches);
        }
        view
    }

    fn add_folder(&mut self, folder: Folder) -> bool {
        let open = folder.open;
        self.rows.push(Row::Folder(self.folders.len()));
        self.folders.push(folder);
        open
    }

    fn folder(
        &mut self,
        tree: &Tree,
        depth: usize,
        key: Id,
        name: &'static str,
        parent: Id,
        auto_open: bool,
    ) -> bool {
        self.add_folder(Folder {
            depth,
            key,
            name,
            parent,
            owner: Owner::Root,
            open: tree.branch_open(key, auto_open),
        })
    }

    fn section(
        &mut self,
        tree: &Tree,
        catalog: &Catalog,
        depth: usize,
        (key, name): (Id, &'static str),
        owner: Owner,
        parent: Id,
    ) -> bool {
        let needle = match owner {
            Owner::Object { show_all: true, .. } => "",
            _ => tree.search.active.as_str(),
        };
        let searching = !needle.is_empty();
        let folder = Folder {
            depth,
            key,
            parent,
            owner,
            name,
            open: tree.branch_open(key, searching),
        };
        let items = folder.items(catalog);
        let all = !searching || contains(folder.group(catalog).label, needle);
        let mut matches = items
            .iter()
            .enumerate()
            .filter(|(_, s)| all || contains(s, needle))
            .peekable();
        if !all && matches.peek().is_none() {
            return false;
        }
        let index = self.folders.len();
        if self.add_folder(folder) {
            if matches!(owner, Owner::Root) && !catalog.loaded(&CatalogScope::Sections) {
                self.rows.push(Row::PendingSection(depth + 1));
                return true;
            }
            if items.is_empty() {
                self.rows.push(Row::Empty(depth + 1));
            }
            if all {
                self.rows.run(Row::Item(index, 0), items.len());
            } else {
                for (i, _) in matches {
                    self.rows.push(Row::Item(index, i));
                }
            }
        }
        true
    }

    fn schemas(&mut self, tree: &Tree, catalog: &Catalog, index: &mut ObjectIndex) -> bool {
        let needle = tree.search.active.as_str();
        let searching = !needle.is_empty();
        // Look up open objects directly in the catalog's set. Reuse both
        // strings across checks, including a workspace with many open tables.
        let mut lookup = CatalogScope::Object(String::new(), Kind::Table, 0, String::new());
        let mut has_details = |owner: &str, obj: &DbObject| {
            let Some(loaded) = &catalog.partial else {
                return true;
            };
            let CatalogScope::Object(schema, kind, oid, name) = &mut lookup else {
                unreachable!()
            };
            schema.clear();
            schema.push_str(owner);
            *kind = obj.kind;
            *oid = obj.oid;
            name.clone_from(&obj.name);
            loaded.contains(&lookup)
        };
        let all_names = catalog.loaded(&CatalogScope::Names);
        // Never use a previous filter's hits while its replacement is pending.
        let parents = catalog
            .search_parents
            .as_ref()
            .filter(|_| searching && matches!(self.request, None | Some(CatalogScope::Sections)));
        // A column search can expand every table. Match the static labels
        // once, and skip absent sections without building a folder for each.
        let sections = [
            "Restrições",
            "Chaves estrangeiras",
            "Referências",
            "Índices",
            "Triggers",
            "Políticas",
            "Regras",
        ]
        .map(|name| (name, contains(name, needle)));
        let mut found = false;
        let flat = catalog.engine == Engine::MySql;
        let depth = object_depth(catalog.engine);
        for (i, schema) in catalog.schemas.iter().enumerate() {
            let schema_id = schema_key(&schema.name);
            if !flat && !searching && !tree.expanded(schema_id) {
                self.rows.push(Row::Schema(i, false));
                continue;
            }
            let schema_match = contains(&schema.name, needle);
            let indexed = index.schemas.entry(i).or_insert_with(|| {
                SchemaIndex::build(
                    tree,
                    schema,
                    schema_id,
                    schema_match,
                    parents.and_then(|p| p.get(&schema.name)),
                )
            });
            if !schema_match && indexed.groups.is_empty() {
                continue;
            }
            found = true;
            let parent = if flat {
                Id::unique("server").with(("db", self.database.as_str()))
            } else {
                let open = tree.branch_open(schema_id, searching);
                self.rows.push(Row::Schema(i, open));
                if !open {
                    continue;
                }
                schema_id
            };
            for kind in kinds(catalog.engine) {
                let objects = indexed.groups.get(&kind).map_or(&[][..], Vec::as_slice);
                if searching && objects.is_empty() {
                    continue;
                }
                let key = schema_id.with(kind);
                let loaded =
                    all_names || catalog.loaded(&CatalogScope::Group(schema.name.clone(), kind));
                if !self.add_folder(Folder {
                    key,
                    parent,
                    depth: depth - 1,
                    name: group(kind).0,
                    owner: Owner::Schema(i, kind),
                    open: tree.branch_open(key, searching),
                }) {
                    continue;
                }
                if !loaded {
                    self.rows.push(Row::PendingGroup(i, kind));
                } else if objects.is_empty() {
                    self.rows.push(Row::Empty(depth));
                }
                for (range, all) in objects {
                    let mut first = range.start;
                    let open = |object: usize| {
                        let obj = &schema.objects[object];
                        let object_key = key.with(obj.oid);
                        if !*all && !tree.branch_open(object_key, true) {
                            return;
                        }
                        let start = ObjectAt {
                            schema: i,
                            object: first,
                        };
                        self.rows.run(Row::Object(start, false), object - first);
                        first = object + 1;
                        let at = ObjectAt { schema: i, object };
                        self.rows.push(Row::Object(at, true));
                        if has_details(&schema.name, obj) {
                            self.children(tree, catalog, at, object_key, *all, &sections);
                        } else {
                            self.rows.push(Row::PendingObject(at));
                        }
                    };
                    if expandable(kind) {
                        if *all {
                            indexed
                                .expanded
                                .range(range.clone())
                                .copied()
                                .for_each(open);
                        } else {
                            range.clone().for_each(open);
                        }
                    }
                    let start = ObjectAt {
                        schema: i,
                        object: first,
                    };
                    self.rows.run(Row::Object(start, false), range.end - first);
                }
            }
        }
        found
    }

    fn children(
        &mut self,
        tree: &Tree,
        catalog: &Catalog,
        at: ObjectAt,
        key: Id,
        all: bool,
        sections: &[(&'static str, bool)],
    ) {
        let (_, obj) = at.get(catalog);
        let owner = Owner::Object { at, show_all: all };
        let depth = object_depth(catalog.engine) + 1;
        if obj.kind == Kind::Package {
            self.section(
                tree,
                catalog,
                7,
                (key.with("procedures"), "Procedimentos"),
                owner,
                key,
            );
            return;
        }
        let mut cols = obj
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| all || contains(&c.name, &tree.search.active))
            .peekable();
        let cols_key = key.with("cols");
        if (all || cols.peek().is_some())
            && self.add_folder(Folder {
                key: cols_key,
                name: "Colunas",
                owner,
                parent: key,
                depth,
                open: tree.branch_open(cols_key, !all),
            })
        {
            if all {
                self.rows.run(Row::Column(at, 0), obj.columns.len());
            } else {
                for (i, _) in cols {
                    self.rows.push(Row::Column(at, i));
                }
            }
        }
        for &(name, label_match) in sections {
            if !all && !label_match && !obj.sections.contains_key(name) {
                continue;
            }
            if catalog.engine != Engine::PostgreSql && matches!(name, "Regras" | "Políticas")
                || catalog.engine == Engine::MySql && obj.kind == Kind::View
                || catalog.engine == Engine::SqlServer
                    && obj.kind == Kind::View
                    && !matches!(name, "Índices" | "Triggers")
            {
                continue;
            }
            self.section(tree, catalog, depth, (key.with(name), name), owner, key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_database_exposes_groups_directly_and_collapses_children() {
        let db = "loja";
        let catalog = Catalog {
            engine: Engine::MySql,
            default_schema: db.into(),
            schemas: vec![database::Schema {
                name: db.into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut tree = Tree::default();
        let root = Id::unique("server");
        let database = root.with(("db", db));
        tree.set_branch_open(root.with("dbs"), root, true);
        tree.set_branch_open(database, root.with("dbs"), true);
        let view = Projection::build(&mut tree, db, &catalog);
        assert!(!view.folders.iter().any(|f| matches!(
            f.name,
            "Esquemas" | "Servidores estrangeiros" | "Packages" | "Publicações"
        )));
        let group = view.folders.iter().find(|f| f.name == "Tabelas").unwrap();
        assert_eq!(group.depth, 3);
        assert_eq!(group.parent, database);
        tree.set_branch_open(group.key, group.parent, true);
        assert!(
            tree.expanded_scopes(db, &catalog)
                .contains(&CatalogScope::Group(db.into(), Kind::Table))
        );
        tree.set_branch_open(database, root.with("dbs"), false);
        assert!(!tree.expanded(group.key));
    }

    #[test]
    fn compact_runs_keep_virtual_offsets_across_expanded_objects() {
        let at = ObjectAt {
            schema: 7,
            object: 3,
        };
        let mut rows = Rows::default();
        rows.run(Row::Object(at, false), 100_000);
        rows.push(Row::Object(at, true));
        rows.run(Row::Column(at, 0), 400);
        rows.run(Row::Item(2, 0), 80_000);
        assert_eq!(rows.len(), 180_401);
        assert_eq!(rows.runs.len(), 4);
        let mut boundary = rows.range(99_999..100_002);
        assert!(
            matches!(boundary.next(), Some(Row::Object(last, false)) if last.object == 100_002 && last.schema == 7)
        );
        assert!(matches!(boundary.next(), Some(Row::Object(_, true))));
        assert!(matches!(boundary.next(), Some(Row::Column(_, 0))));
        assert!(matches!(
            rows.range(100_400..100_401).next(),
            Some(Row::Column(_, 399))
        ));
        assert!(matches!(
            rows.range(180_400..180_401).next(),
            Some(Row::Item(2, 79_999))
        ));
    }
}

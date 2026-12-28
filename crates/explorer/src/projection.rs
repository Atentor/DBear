//! The tree shares its scroll area with other connections. Keep just the
//! positions of expanded rows, so scrolling can jump straight to a viewport.
//! The owning connection invalidates this projection when it merges metadata.
use super::{Group, Tree, group};
use database::{Catalog, CatalogScope, DbObject, Engine, ObjectKind as Kind};
use egui::Id;
use std::collections::{BTreeMap, HashSet};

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
    Schema(usize),
    Object { at: ObjectAt, show_all: bool },
}

pub(super) struct Folder {
    pub depth: usize,
    pub key: Id,
    pub open: bool,
    pub forced: bool,
    name: &'static str,
    owner: Owner,
}

impl Folder {
    pub fn group<'a>(&self, catalog: &'a Catalog) -> Group<'a> {
        match self.owner {
            Owner::Root => Group::new(match self.name {
                "Servidor" | "Banco" => "Informações do sistema",
                label => label,
            }),
            Owner::Schema(i) => Group::schema(self.name, &catalog.schemas[i].name),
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

pub(super) enum Row {
    Database { open: bool, multiple: bool },
    Other(usize),
    Schema(usize, bool),
    Folder(usize),
    Item(usize, usize),
    Object(ObjectAt, bool),
    Column(ObjectAt, usize),
    Empty(usize, Option<Kind>),
    Loading(usize),
    PendingGroup(usize, Kind),
    PendingObject(ObjectAt),
    PendingSection(usize),
    NoMatches,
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
    pub rows: Vec<Row>,
    pub folders: Vec<Folder>,
    pub request: Option<CatalogScope>,
}

pub(super) fn schema_key(name: &str) -> Id {
    Id::unique(("schema", name))
}

pub(super) fn object_key(schema: &str, obj: &DbObject) -> Id {
    schema_key(schema).with(obj.kind).with(obj.oid)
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
    pub fn build(tree: &Tree, database: &str, catalog: &Catalog) -> Self {
        let mut view = Self {
            database: database.into(),
            rows: Vec::new(),
            folders: Vec::new(),
            request: None,
        };
        let needle = tree.search.active.as_str();
        let search = !needle.is_empty();
        if search && !catalog.loaded(&CatalogScope::Full) {
            view.request = Some(CatalogScope::Full);
        } else if !catalog.loaded(&CatalogScope::Roots) {
            view.request = Some(CatalogScope::Roots);
        }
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
        if view.folder(tree, 1, root.with("dbs"), label, true, search) {
            let multiple = catalog.databases.iter().any(|name| name != database);
            let open = search || tree.expanded(db, !multiple);
            found |= search && contains(database, needle);
            view.rows.push(Row::Database { open, multiple });
            if open {
                if view.folder(tree, 3, db.with("schemas"), "Esquemas", true, search) {
                    found |= view.schemas(tree, catalog);
                }
                if !oracle {
                    for name in [
                        "Triggers de evento",
                        "Publicações",
                        "Assinaturas",
                        "Extensões",
                    ] {
                        found |= view.section(tree, catalog, 3, db.with(name), name, Owner::Root);
                    }
                }
                let storage: &[&str] = if oracle {
                    &["Espaços de tabelas"]
                } else {
                    &["Espaços de tabelas", "Servidores estrangeiros"]
                };
                if visible(storage)
                    && view.folder(tree, 3, db.with("storage"), "Armazenamento", false, search)
                {
                    for &name in storage {
                        found |= view.section(tree, catalog, 4, db.with(name), name, Owner::Root);
                    }
                }
                found |= view.section(tree, catalog, 3, db.with("info"), "Banco", Owner::Root);
                found |= view.section(tree, catalog, 3, db.with("roles"), "Papéis", Owner::Root);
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
        if visible(admin) && view.folder(tree, 1, root.with("admin"), "Administrar", false, search)
        {
            for &name in admin {
                found |= view.section(tree, catalog, 2, root.with(name), name, Owner::Root);
            }
        }
        found |= view.section(tree, catalog, 1, root.with("info"), "Servidor", Owner::Root);
        if search && view.request.is_some() {
            view.rows.push(Row::Loading(1));
        } else if search && !found {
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
        default: bool,
        forced: bool,
    ) -> bool {
        self.add_folder(Folder {
            depth,
            key,
            name,
            owner: Owner::Root,
            forced,
            open: forced || tree.expanded(key, default),
        })
    }

    fn section(
        &mut self,
        tree: &Tree,
        catalog: &Catalog,
        depth: usize,
        key: Id,
        name: &'static str,
        owner: Owner,
    ) -> bool {
        let needle = match owner {
            Owner::Object { show_all: true, .. } => "",
            _ => tree.search.active.as_str(),
        };
        let forced = !needle.is_empty();
        let folder = Folder {
            depth,
            key,
            owner,
            name,
            forced,
            open: forced || tree.expanded(key, false),
        };
        let items = folder.items(catalog);
        let all = !forced || contains(folder.group(catalog).label, needle);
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
                self.rows.push(Row::Empty(depth + 1, None));
            }
            self.rows.extend(matches.map(|(i, _)| Row::Item(index, i)));
        }
        true
    }

    fn schemas(&mut self, tree: &Tree, catalog: &Catalog) -> bool {
        let needle = tree.search.active.as_str();
        let searching = !needle.is_empty();
        // Restored expansions may greatly outnumber loaded details. Borrow
        // their identifiers instead of cloning a request per expanded row.
        let loaded_details = catalog.partial.as_ref().map(|scopes| {
            scopes
                .iter()
                .filter_map(|scope| match scope {
                    CatalogScope::Object(owner, kind, oid, name) => {
                        Some((owner.as_str(), *kind, *oid, name.as_str()))
                    }
                    _ => None,
                })
                .collect::<HashSet<_>>()
        });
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
        for (i, schema) in catalog.schemas.iter().enumerate() {
            let schema_id = schema_key(&schema.name);
            let default = schema.name == catalog.default_schema
                || (catalog.engine == Engine::PostgreSql && schema.name == "public")
                || catalog.schemas.len() == 1;
            if !searching && !tree.expanded(schema_id, default) {
                self.rows.push(Row::Schema(i, false));
                continue;
            }
            // Providers and partial refreshes need not agree on object ordering.
            // Group and match each object only once, keeping the provider order.
            let schema_match = contains(&schema.name, needle);
            let mut groups = BTreeMap::<Kind, Vec<(usize, bool)>>::new();
            for (index, obj) in schema.objects.iter().enumerate() {
                let all = schema_match || contains(&obj.name, needle);
                if all
                    || obj.columns.iter().any(|c| contains(&c.name, needle))
                    || obj.sections.values().flatten().any(|s| contains(s, needle))
                {
                    groups.entry(obj.kind).or_default().push((index, all));
                }
            }
            if !schema_match && groups.is_empty() {
                continue;
            }
            found = true;
            self.rows.push(Row::Schema(i, true));
            for kind in [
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
            ] {
                let supported = match catalog.engine {
                    Engine::PostgreSql => !matches!(
                        kind,
                        Kind::Package | Kind::PackageBody | Kind::Synonym | Kind::Trigger
                    ),
                    Engine::Oracle => !matches!(kind, Kind::ForeignTable | Kind::Aggregate),
                };
                if !supported {
                    continue;
                }
                let objects = groups.get(&kind).map_or(&[][..], Vec::as_slice);
                if searching && objects.is_empty() {
                    continue;
                }
                let key = schema_id.with(kind);
                let pending = CatalogScope::Group(schema.name.clone(), kind);
                let loaded = catalog.loaded(&pending);
                let default = kind == Kind::Table && (!loaded || !objects.is_empty());
                if !self.add_folder(Folder {
                    key,
                    depth: 5,
                    name: group(kind).0,
                    owner: Owner::Schema(i),
                    open: searching || tree.expanded(key, default),
                    forced: searching,
                }) {
                    continue;
                }
                if !loaded {
                    self.rows.push(Row::PendingGroup(i, kind));
                } else if objects.is_empty() {
                    self.rows.push(Row::Empty(6, Some(kind)));
                }
                for &(object, all) in objects {
                    let at = ObjectAt { schema: i, object };
                    let obj = &schema.objects[object];
                    let key = key.with(obj.oid);
                    let open = expandable(kind) && (!all || tree.expanded(key, false));
                    self.rows.push(Row::Object(at, open));
                    if open {
                        if loaded_details.as_ref().is_some_and(|loaded| {
                            !loaded.contains(&(
                                schema.name.as_str(),
                                kind,
                                obj.oid,
                                obj.name.as_str(),
                            ))
                        }) {
                            self.rows.push(Row::PendingObject(at));
                        } else {
                            self.children(tree, catalog, at, key, all, &sections);
                        }
                    }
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
        if obj.kind == Kind::Package {
            self.section(
                tree,
                catalog,
                7,
                key.with("procedures"),
                "Procedimentos",
                owner,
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
                depth: 7,
                open: !all || tree.expanded(cols_key, true),
                forced: !all,
            })
        {
            self.rows.extend(cols.map(|(i, _)| Row::Column(at, i)));
        }
        for &(name, label_match) in sections {
            if !all && !label_match && !obj.sections.contains_key(name) {
                continue;
            }
            if catalog.engine == Engine::Oracle && matches!(name, "Regras" | "Políticas") {
                continue;
            }
            self.section(tree, catalog, 7, key.with(name), name, owner);
        }
    }
}

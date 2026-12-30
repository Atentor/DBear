use crate::{Catalog, DbObject, Engine, ObjectKind, Schema};
use std::collections::{HashMap, HashSet};

/// Provider-neutral requests. Never interpolate schema or object names in SQL.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CatalogScope {
    Roots,
    Sections,
    Group(String, ObjectKind),
    Object(String, ObjectKind, u32, String),
    Sizes(Vec<u32>),
    Names,
    /// One exact SQL identifier, already folded or unquoted for the engine.
    /// An omitted schema uses unqualified visibility within the workspace.
    Lookup {
        schema: Option<String>,
        name: String,
    },
    /// Parents of matching children, limited to owners visible in Names.
    Search(String, Vec<String>),
    Full,
}

pub type SearchParents = HashMap<String, HashSet<String>>;

/// A batch response carries only the labels. The merged snapshot uses a
/// lazy OID index and remembers negative answers until the next refresh.
#[derive(Clone, Debug, Default)]
pub struct RelationSizes {
    labels: HashMap<u32, String>,
    positions: Option<HashMap<u32, (usize, usize)>>,
    checked: HashSet<u32>,
}

fn sized(kind: ObjectKind) -> bool {
    matches!(
        kind,
        ObjectKind::Table | ObjectKind::MaterializedView | ObjectKind::Index
    )
}

fn carry_name_details(object: &mut DbObject, previous: &mut DbObject, details: bool) {
    if details {
        std::mem::swap(object, previous);
    } else if let Some(size) = previous.size.take() {
        object.size = Some(size);
    }
}

impl Catalog {
    pub fn matches_context(&self, context: &crate::WorkspaceContext) -> bool {
        self.engine == context.engine
            && self.default_schema == context.schema
            && self.schemas.iter().all(|s| s.name == context.schema)
    }

    pub fn put_relation_size(&mut self, oid: u32, size: String) {
        self.relation_sizes
            .get_or_insert_default()
            .labels
            .insert(oid, size);
    }

    pub fn needs_size(&self, obj: &DbObject) -> bool {
        self.engine == Engine::PostgreSql
            && self.partial.is_some()
            && sized(obj.kind)
            && obj.size.is_none()
            && self
                .relation_sizes
                .as_ref()
                .is_none_or(|c| !c.checked.contains(&obj.oid))
    }

    fn merge_sizes(&mut self, oids: &[u32], mut update: Self) {
        if self.engine != Engine::PostgreSql || self.partial.is_none() {
            return;
        }
        let cache = self.relation_sizes.get_or_insert_default();
        let positions = cache.positions.get_or_insert_with(|| {
            let count = self
                .schemas
                .iter()
                .flat_map(|schema| &schema.objects)
                .filter(|object| sized(object.kind))
                .count();
            let mut index = HashMap::with_capacity(count);
            for (i, schema) in self.schemas.iter().enumerate() {
                for (j, obj) in schema.objects.iter().enumerate() {
                    // pg_proc and pg_type can have the very same OID as pg_class.
                    if sized(obj.kind) {
                        index.insert(obj.oid, (i, j));
                    }
                }
            }
            index
        });
        for oid in oids {
            if let Some(&(i, j)) = positions.get(oid) {
                cache.checked.insert(*oid);
                if let Some(label) = update
                    .relation_sizes
                    .as_mut()
                    .and_then(|r| r.labels.remove(oid))
                {
                    self.schemas[i].objects[j].size = Some(label);
                }
            }
        }
    }

    fn merge_names(&mut self, mut schemas: Vec<Schema>) {
        // Borrow the few identities already loaded instead of constructing a
        // CatalogScope (and allocating two Strings) for every catalog row.
        let expanded: HashMap<_, _> = self
            .partial
            .iter()
            .flatten()
            .filter_map(|scope| {
                if let CatalogScope::Object(owner, kind, oid, name) = scope {
                    Some(((*kind, *oid), (owner.as_str(), name.as_str())))
                } else {
                    None
                }
            })
            .collect();
        let has_metadata = !expanded.is_empty() || self.relation_sizes.is_some();
        let aligned = has_metadata
            && self.schemas.len() == schemas.len()
            && self.schemas.iter().zip(&schemas).all(|(old, new)| {
                old.name == new.name
                    && old.objects.len() == new.objects.len()
                    && old.objects.iter().zip(&new.objects).all(|(old, new)| {
                        old.oid == new.oid && old.kind == new.kind && old.name == new.name
                    })
            });
        if aligned {
            // A names refresh usually returns the same identities in the same order.
            // Validate all positions before transferring anything from the old snapshot.
            for (old, new) in self.schemas.iter_mut().zip(&mut schemas) {
                for (previous, object) in old.objects.iter_mut().zip(&mut new.objects) {
                    let details = expanded.get(&(object.kind, object.oid))
                        == Some(&(new.name.as_str(), object.name.as_str()));
                    carry_name_details(object, previous, details);
                }
            }
        } else if has_metadata {
            let mut existing = HashMap::new();
            for (i, schema) in self.schemas.iter().enumerate() {
                for (j, obj) in schema.objects.iter().enumerate() {
                    let id = (obj.kind, obj.oid);
                    let details =
                        expanded.get(&id) == Some(&(schema.name.as_str(), obj.name.as_str()));
                    if details || obj.size.is_some() {
                        // Keep the objects in place. Moving their full records through
                        // a hash table makes names refreshes expensive after size lookups.
                        existing.insert(id, (i, j, details));
                    }
                }
            }
            'schemas: for schema in &mut schemas {
                for obj in &mut schema.objects {
                    if existing.is_empty() {
                        break 'schemas;
                    }
                    if let Some((i, j, details)) = existing.remove(&(obj.kind, obj.oid))
                        && let old_schema = &mut self.schemas[i]
                        && schema.name == old_schema.name
                        && let old = &mut old_schema.objects[j]
                        && obj.name == old.name
                    {
                        carry_name_details(obj, old, details);
                    }
                }
            }
        }
        if let Some(cache) = self.relation_sizes.as_mut() {
            cache.positions = None;
        }
        self.schemas = schemas;
    }

    fn merge_lookup(&mut self, updates: Vec<Schema>) {
        for fragment in updates.into_iter().filter(|s| !s.objects.is_empty()) {
            let Some(schema) = self.schemas.iter_mut().find(|s| s.name == fragment.name) else {
                self.schemas.push(fragment);
                continue;
            };
            for incoming in fragment.objects {
                let objects = &mut schema.objects;
                let start = objects.partition_point(|o| o.kind < incoming.kind);
                let end = objects.partition_point(|o| o.kind <= incoming.kind);
                let existing = objects[start..end]
                    .iter()
                    .position(|o| o.oid == incoming.oid || o.name == incoming.name);
                if let Some(index) = existing {
                    let current = &mut objects[start + index];
                    if current.oid == incoming.oid && current.name == incoming.name {
                        // A name lookup has no columns or child metadata.
                        continue;
                    }
                    if let Some(loaded) = &mut self.partial {
                        loaded.remove(&CatalogScope::Object(
                            schema.name.clone(),
                            current.kind,
                            current.oid,
                            current.name.clone(),
                        ));
                    }
                    if let Some(cache) = &mut self.relation_sizes
                        && sized(current.kind)
                    {
                        cache.checked.remove(&current.oid);
                    }
                    *current = incoming;
                } else {
                    objects.insert(end, incoming);
                }
                if let Some(cache) = &mut self.relation_sizes {
                    cache.positions = None;
                }
            }
        }
    }

    /// Merge only the requested branch. Empty results are authoritative, too.
    /// A relation that was dropped and recreated must never inherit old details.
    pub fn merge(&mut self, scope: CatalogScope, update: Self) {
        if matches!(scope, CatalogScope::Names | CatalogScope::Group(..))
            && let Some(loaded) = &mut self.partial
        {
            loaded.retain(|s| !matches!(s, CatalogScope::Lookup { .. }));
        }
        // Keep at most one filter. A new list of identities invalidates hits
        // even if a table has been recreated with the very same name.
        if self.search_parents.is_some()
            && matches!(
                scope,
                CatalogScope::Names | CatalogScope::Group(..) | CatalogScope::Search(..)
            )
            && let Some(loaded) = &mut self.partial
        {
            loaded.retain(|s| !matches!(s, CatalogScope::Search(..)));
            self.search_parents = None;
        }
        match &scope {
            CatalogScope::Full => {
                *self = update;
                return;
            }
            CatalogScope::Roots => {
                *self = update;
                self.partial = Some(Default::default());
            }
            CatalogScope::Sections => self.sections = update.sections,
            CatalogScope::Names => {
                if self.engine == Engine::Oracle {
                    self.field_types = update.field_types;
                }
                self.merge_names(update.schemas);
            }
            CatalogScope::Lookup { .. } => self.merge_lookup(update.schemas),
            CatalogScope::Search(..) => {
                self.search_parents = Some(update.search_parents.unwrap_or_default())
            }
            CatalogScope::Sizes(oids) => {
                self.merge_sizes(oids, update);
                // Never cache overlapping batches as independent scopes.
                return;
            }
            CatalogScope::Group(name, kind) => {
                if let Some(schema) = self.schemas.iter_mut().find(|s| s.name == *name) {
                    // Group rows contain identities only. Previously loaded
                    // columns are no longer present, even for unchanged OIDs.
                    if let Some(loaded) = self.partial.as_mut() {
                        loaded.retain(|scope| {
                            !matches!(scope,
                            CatalogScope::Object(owner, k, ..) if owner == name && k == kind)
                        });
                    }
                    if let Some(cache) = self.relation_sizes.as_mut() {
                        cache.positions = None;
                        for obj in schema
                            .objects
                            .iter()
                            .filter(|o| o.kind == *kind && sized(o.kind))
                        {
                            cache.checked.remove(&obj.oid);
                        }
                    }
                    schema.objects.retain(|o| o.kind != *kind);
                    if let Some(fragment) = update.schemas.into_iter().find(|s| s.name == *name) {
                        schema
                            .objects
                            .extend(fragment.objects.into_iter().filter(|o| o.kind == *kind));
                    }
                    schema.objects.sort_by_key(|o| o.kind);
                }
            }
            CatalogScope::Object(name, kind, oid, object) => {
                if let Some(schema) = self.schemas.iter_mut().find(|s| s.name == *name)
                    && let Some(index) = schema
                        .objects
                        .iter()
                        .position(|o| o.kind == *kind && o.oid == *oid && o.name == *object)
                {
                    let found = update
                        .schemas
                        .into_iter()
                        .find(|s| s.name == *name)
                        .and_then(|s| {
                            s.objects
                                .into_iter()
                                .find(|o| o.kind == *kind && o.oid == *oid && o.name == *object)
                        });
                    if let Some(row) = found {
                        schema.objects[index] = row;
                    } else {
                        schema.objects.remove(index);
                        if let Some(cache) = self.relation_sizes.as_mut() {
                            cache.positions = None;
                            if sized(*kind) {
                                cache.checked.remove(oid);
                            }
                        }
                    }
                }
            }
        }
        if let Some(loaded) = &mut self.partial {
            loaded.insert(scope);
        }
    }

    pub fn loaded(&self, scope: &CatalogScope) -> bool {
        self.partial.as_ref().is_none_or(|loaded| {
            if let CatalogScope::Sizes(oids) = scope {
                return oids.iter().all(|oid| {
                    self.relation_sizes
                        .as_ref()
                        .is_some_and(|r| r.checked.contains(oid))
                });
            }
            loaded.contains(scope)
                || (matches!(scope, CatalogScope::Group(..))
                    && loaded.contains(&CatalogScope::Names))
        })
    }
}

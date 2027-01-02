//! Ask the connection owner to resolve missing metadata without ever
//! blocking an edit. Remember intent, never references into a previous catalog.
use crate::{
    SqlEditor,
    completion::{
        context::{Context, Target},
        relation,
    },
};
use database::{Catalog, CatalogScope, Engine, ObjectKind};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogRequest {
    Objects,
    Columns {
        schema: Option<String>,
        name: String,
    },
    Navigate(CatalogScope),
}

#[derive(Clone, Copy)]
pub(super) enum Retry {
    Complete(bool),
    Follow(usize),
}

#[derive(Default)]
pub(super) struct Demand {
    // Remember manual vs automatic completion, without initiating a login.
    before_connection: Option<bool>,
    waiting: Option<(CatalogScope, Retry)>,
    request: Option<CatalogRequest>,
    ready: bool,
}

impl SqlEditor {
    pub fn take_catalog_request(&mut self) -> Option<CatalogRequest> {
        self.demand.request.take()
    }

    /// Call after applying asynchronous catalog updates. Re-evaluate the
    /// original request only when its own scope is available.
    pub fn catalog_updated(&mut self) {
        self.demand.ready = self.demand.waiting.is_some();
    }

    /// Drop stale candidates, but let a pending completion use the new snapshot.
    pub fn catalog_replaced(&mut self) {
        self.completion = None;
        self.demand.ready = self.demand.completing();
    }

    /// A failed or canceled navigation can be retried by the next click.
    pub fn catalog_request_failed(&mut self, scope: &CatalogScope) {
        if self
            .demand
            .waiting
            .as_ref()
            .is_some_and(|(waiting, _)| waiting == scope)
        {
            self.demand = Default::default();
        }
    }
}

impl Demand {
    pub(super) fn disconnect(&mut self) {
        if self.waiting.is_some() {
            *self = Self::default();
        }
    }

    pub(super) fn completing(&self) -> bool {
        self.before_connection.is_some() || matches!(self.waiting, Some((_, Retry::Complete(_))))
    }

    pub(super) fn navigate(&mut self, scope: CatalogScope, byte: usize) {
        self.request = Some(CatalogRequest::Navigate(scope.clone()));
        self.waiting = Some((scope, Retry::Follow(byte)));
        self.ready = false;
    }

    pub(super) fn dismiss_completion(&mut self) {
        if self.completing() {
            *self = Self::default();
        }
    }

    pub(super) fn resume(&mut self, catalog: &Catalog) -> Option<Retry> {
        if let Some(manual) = self.before_connection.take() {
            return Some(Retry::Complete(manual));
        }
        if !self.ready {
            return None;
        }
        self.ready = false;
        let (scope, action) = self.waiting.as_ref()?;
        if !catalog.loaded(scope) {
            if matches!(action, Retry::Follow(_)) {
                self.request = Some(CatalogRequest::Navigate(scope.clone()));
            }
            return None;
        }
        let action = *action;
        *self = Self::default();
        Some(action)
    }

    /// Resolve one source at a time. A late result can populate the catalog
    /// but can never apply a completion or open a link in a different script.
    pub(super) fn request(
        &mut self,
        engine: Engine,
        catalog: Option<&Catalog>,
        ctx: &Context<'_>,
        manual: bool,
    ) {
        if !manual
            && ctx.target == Target::Expression
            && ctx.qualifier.is_none()
            && ctx.sources.is_empty()
            && !ctx.previous.eq_ignore_ascii_case("call")
            && !(engine == Engine::Oracle && ctx.previous.eq_ignore_ascii_case("begin"))
        {
            return;
        }
        let Some(catalog) = catalog else {
            self.before_connection = Some(manual);
            return;
        };
        if catalog.partial.is_none() {
            return;
        }
        let scope = if !catalog.loaded(&CatalogScope::Names) {
            CatalogScope::Names
        } else if let Some(scope) = missing_columns(catalog, ctx) {
            scope
        } else {
            return;
        };
        self.request = Some(match &scope {
            CatalogScope::Object(owner, _, _, name) => CatalogRequest::Columns {
                schema: Some(owner.clone()),
                name: name.clone(),
            },
            _ => CatalogRequest::Objects,
        });
        self.waiting = Some((scope, Retry::Complete(manual)));
        self.ready = false;
    }
}

fn missing_columns(catalog: &Catalog, ctx: &Context<'_>) -> Option<CatalogScope> {
    if ctx.target != Target::Expression || ctx.next == "." || ctx.next == "(" {
        return None;
    }
    let default = match (catalog.default_schema.as_str(), catalog.engine) {
        ("", Engine::PostgreSql) => "public",
        ("", Engine::SqlServer) => "dbo",
        (owner, _) => owner,
    };
    let lookup = |owner: Option<&str>, name: &str, package: bool| {
        let find = |schema: Option<&str>| {
            catalog
                .schemas
                .iter()
                .filter(|s| {
                    schema.is_none_or(|n| crate::relations::matches(catalog.engine, n, &s.name))
                })
                .find_map(|s| {
                    s.objects
                        .iter()
                        .find(|o| {
                            crate::relations::matches(catalog.engine, &o.name, name)
                                && (relation(o) || (package && o.kind == ObjectKind::Package))
                        })
                        .map(|o| (&s.name, o))
                })
        };
        let (schema, object) = find(Some(owner.unwrap_or(default))).or_else(|| {
            if owner.is_some() || catalog.engine == Engine::MySql {
                None
            } else if catalog.engine == Engine::SqlServer {
                find(Some("dbo"))
            } else {
                find((catalog.engine == Engine::Oracle).then_some("PUBLIC"))
            }
        })?;
        let scope =
            CatalogScope::Object(schema.clone(), object.kind, object.oid, object.name.clone());
        (!catalog.loaded(&scope)).then_some(scope)
    };
    let qualifier = ctx.qualifier.as_deref();
    let mut matching = ctx
        .sources
        .iter()
        .filter(|s| {
            qualifier.is_none_or(|q| crate::relations::matches(catalog.engine, s.qualifier(), q))
        })
        .peekable();
    if let Some(q) = qualifier
        && (ctx.owner.is_some() || matching.peek().is_none())
    {
        return lookup(ctx.owner.as_deref(), q, catalog.engine == Engine::Oracle);
    }
    matching.find_map(|s| {
        if ctx.is_cte(catalog.engine, s.schema.as_deref(), &s.name) {
            None
        } else {
            lookup(s.schema.as_deref(), &s.name, false)
        }
    })
}

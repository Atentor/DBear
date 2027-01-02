//! Stage a new Oracle or MySQL snapshot without cloning the old one. Publish it only
//! after roots, expanded groups and the requested object details all succeed.
use super::*;
use std::collections::{HashSet, VecDeque};

#[derive(Default)]
pub(super) struct Refresh {
    pub catalog: Catalog,
    pending: VecDeque<CatalogScope>,
    pub completed: usize,
}

impl Refresh {
    pub fn new(conn: &Connection, tabs: &[Tab], visible: bool) -> Self {
        let live = conn.live.as_ref().unwrap();
        let old = &live.catalog;
        let mut work = if visible {
            conn.tree.expanded_scopes(&live.info.database, old)
        } else {
            Vec::new()
        };
        let mut names = false;
        for tab in tabs.iter().filter(|tab| tab.connection == Some(conn.id)) {
            names |= tab.design.is_some();
            // A restored tab resolves its identity on activation. Its bookmark
            // alone is not a reason to query every accessible schema on F5.
            if let Some(object) = &tab.object
                && !object.needs_metadata()
            {
                let group = object.spec.group_scope(old);
                let known_group = group.is_some();
                if let Some(group) = group {
                    work.push(group);
                }
                match object.spec.scope(old) {
                    CatalogScope::Names if !known_group => names = true,
                    scope @ (CatalogScope::Sections | CatalogScope::Object(..)) => work.push(scope),
                    _ => {}
                }
            }
        }
        if names {
            work.retain(|s| !matches!(s, CatalogScope::Group(..)));
            work.insert(0, CatalogScope::Names);
        }
        let mut seen = HashSet::new();
        work.retain(|s| seen.insert(s.clone()));
        // Resolve renamed objects against fresh identities, never by name alone.
        work.sort_by_key(|s| matches!(s, CatalogScope::Object(..)));
        Self {
            pending: work.into(),
            ..Default::default()
        }
    }

    pub fn next(
        &mut self,
        connection: Id,
        tabs: &[Tab],
        tree: Option<&Tree>,
    ) -> Option<CatalogScope> {
        let cat = &self.catalog;
        if let Some(scope) = tree.and_then(|tree| tree.search_scope(cat)) {
            return Some(scope);
        }
        while let Some(mut scope) = self.pending.pop_front() {
            match &mut scope {
                CatalogScope::Group(owner, _) if !cat.schemas.iter().any(|s| &s.name == owner) => {
                    continue;
                }
                CatalogScope::Object(owner, kind, oid, name) => {
                    let Some(obj) =
                        cat.schemas.iter().find(|s| &s.name == owner).and_then(|s| {
                            s.objects.iter().find(|o| o.kind == *kind && o.oid == *oid)
                        })
                    else {
                        continue;
                    };
                    name.clone_from(&obj.name);
                }
                _ => {}
            }
            if !cat.loaded(&scope) {
                return Some(scope);
            }
        }
        for tab in tabs.iter().filter(|tab| tab.connection == Some(connection)) {
            if let Some(design) = &tab.design
                && let Some(scope) = design.oracle_scope(cat)
            {
                return Some(scope);
            }
            if let Some(object) = &tab.object
                && !object.needs_metadata()
            {
                let scope = object.spec.scope(cat);
                // A missing OID in a freshly loaded group is authoritative.
                if !matches!(scope, CatalogScope::Names) && !cat.loaded(&scope) {
                    return Some(scope);
                }
            }
        }
        None
    }
}

impl Live {
    pub(in crate::model) fn reconciling_oracle(&self) -> bool {
        matches!(
            self.session.engine,
            database::Engine::MySql | database::Engine::Oracle
        ) && (self.reader.refresh.is_some() || self.reader.refresh_requested)
    }

    pub(in crate::model) fn queue_oracle_refresh(&mut self, changed: bool) {
        let reader = &mut self.reader;
        if !changed
            && !reader.failed
            && (reader.refresh.is_some() || matches!(reader.outstanding, Some(CatalogScope::Roots)))
        {
            return;
        }
        self.navigation_reader.restart_pending();
        reader.failed = false;
        reader.refresh_requested = true;
        // A failed context probe can be retried with the existing
        // cursor-preserving transaction check when the editor is idle.
        if !changed && matches!(self.oracle_context, Some(Err(_))) {
            self.activity.inspect_after_refresh = true;
        }
        if changed {
            // Never publish a snapshot started before a committed DDL.
            reader.cancelling = false;
            reader.refresh = None;
            if reader.active() && !reader.discard {
                reader.discard = true;
                if let Some(session) = &reader.session {
                    session.cancel();
                }
            }
        }
    }

    pub(crate) fn refresh_oracle_design(&mut self) {
        self.reader.designer = self.designing.take();
        self.queue_oracle_refresh(true);
    }

    pub(crate) fn refreshing_design(&self) -> bool {
        self.reader.designer.is_some()
    }

    pub(in crate::model) fn fail_refreshing_design(&mut self, tabs: &mut [Tab], error: &str) {
        if let Some(id) = self.reader.designer.take()
            && let Some(form) = tabs
                .iter_mut()
                .find(|t| t.id == id)
                .and_then(|tab| tab.design.as_mut())
        {
            form.catalog_failed(error);
        }
    }
}

//! Auxiliary, read-only catalog session. One outstanding request per profile.
//! Never send a user command or a transaction probe through this channel.
use super::*;
use database::{ObjectKind, SessionPurpose};
use explorer::Action;
use sql_editor::CatalogRequest;
#[cfg(test)]
#[path = "catalog_reader_tests.rs"]
mod tests;

#[derive(Default)]
pub(super) struct Reader {
    session: Option<Session>,
    outstanding: Option<CatalogScope>,
    editor: Option<CatalogScope>,
    action: Option<Action>,
    pub(super) failed: bool,
    pub(super) refresh_requested: bool,
    idle_since: Option<Instant>,
}

impl Reader {
    pub(super) fn active(&self) -> bool {
        self.outstanding.is_some()
    }

    fn receive(&mut self) -> Result<Option<(CatalogScope, Catalog)>, String> {
        let Some(worker) = self.session.as_ref() else {
            return Ok(None);
        };
        match worker.try_recv() {
            Some(Event::Connected(_)) => {
                let scope = self
                    .outstanding
                    .as_ref()
                    .ok_or("Pedido de catálogo ausente.")?;
                worker.send(Command::LoadMetadata(scope.clone()))?;
                Ok(None)
            }
            Some(Event::Error(_)) if matches!(self.outstanding, Some(CatalogScope::Sizes(_))) => {
                self.idle_since = Some(Instant::now());
                Ok(Some((self.outstanding.take().unwrap(), Catalog::default())))
            }
            Some(Event::Catalog(fragment)) => {
                let scope = self
                    .outstanding
                    .take()
                    .ok_or("Resposta de catálogo inesperada.")?;
                self.idle_since = Some(Instant::now());
                Ok(Some((scope, fragment)))
            }
            Some(Event::Disconnected(_)) if !self.active() => {
                self.session = None;
                Ok(None)
            }
            Some(Event::Error(e) | Event::Disconnected(e)) => Err(e),
            Some(_) => Err("Resposta inválida na conexão de catálogo.".into()),
            None => Ok(None),
        }
    }
}

impl Connection {
    pub(super) fn begin_metadata(
        &mut self,
        scope: CatalogScope,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let live = self.live.as_mut().unwrap();
        if let Some(worker) = live.reader.session.as_ref() {
            worker.send(Command::LoadMetadata(scope.clone()))?;
        } else {
            let ctx = ctx.clone();
            let wake = move || ctx.request_repaint();
            let worker = if self.profile.credential_id.is_some() {
                Session::saved(self.profile.clone(), SessionPurpose::Editor, wake)
            } else {
                let password = live
                    .session_password
                    .as_deref()
                    .cloned()
                    .ok_or("Reconecte o perfil para abrir o catálogo.")?;
                Session::open(self.profile.clone(), password, wake, SessionPurpose::Editor)
            };
            live.reader.session = Some(worker);
        }
        live.reader.idle_since = None;
        live.reader.outstanding = Some(scope);
        live.loading = true;
        Ok(())
    }

    fn advance_metadata(
        &mut self,
        ctx: &egui::Context,
        sidebar: bool,
        tabs: &mut [Tab],
        active_index: Option<usize>,
    ) -> Result<Option<Action>, String> {
        let Some(live) = self.live.as_mut() else {
            return Ok(None);
        };
        if live.reader.failed || (live.loading && !live.reader.active()) {
            return Ok(None);
        }
        let update = live.reader.receive()?;
        if let Some((scope, fragment)) = update {
            live.loading = false;
            let sizes = matches!(scope, CatalogScope::Sizes(_));
            live.catalog.merge(scope, fragment);
            if !sizes {
                self.tree.invalidate_catalog();
                for tab in tabs
                    .iter_mut()
                    .filter(|tab| tab.connection == Some(self.id))
                {
                    tab.editor.catalog_updated();
                }
            }
        }
        if live.reader.active() {
            return Ok(None);
        }
        let visible = sidebar && self.open;
        let restored = active_index.and_then(|i| tabs.get_mut(i)).filter(|t| {
            t.connection == Some(self.id)
                && matches!(t.output, Output::Idle)
                && t.object.as_ref().is_some_and(|o| o.needs_metadata())
        });
        let catalog = &live.catalog;
        let scope = if std::mem::take(&mut live.reader.refresh_requested)
            || !catalog.loaded(&CatalogScope::Roots)
                && (visible
                    || live.reader.editor.is_some()
                    || live.reader.action.is_some()
                    || restored.is_some())
        {
            Some(CatalogScope::Roots)
        } else if let Some(action) = &live.reader.action {
            let scope = action_scope(action, catalog).unwrap();
            if catalog.loaded(&scope) {
                return Ok(live.reader.action.take());
            }
            Some(scope)
        } else if let Some(tab) = restored {
            let scope = tab.object.as_ref().unwrap().spec.scope(catalog);
            if !catalog.loaded(&scope) {
                Some(scope)
            } else {
                tab.sync_object(catalog);
                ctx.request_repaint();
                None
            }
        } else if let Some(scope) = live.reader.editor.take().filter(|s| !catalog.loaded(s)) {
            Some(scope)
        } else if visible {
            self.tree
                .request()
                .filter(|scope| !catalog.loaded(scope))
                .cloned()
        } else {
            None
        };
        if let Some(scope) = scope {
            self.begin_metadata(scope, ctx)?;
        } else if let Some(idle) = live.reader.idle_since {
            if let Some(remaining) = Duration::from_secs(60).checked_sub(idle.elapsed()) {
                ctx.request_repaint_after(remaining);
            } else {
                live.reader.session = None;
                live.reader.idle_since = None;
            }
        }
        Ok(None)
    }
}

fn action_scope(action: &Action, catalog: &Catalog) -> Option<CatalogScope> {
    match action {
        Action::Inspect { spec, page } => {
            Some(if *page == Some("Diagrama") && spec.oracle_legacy() {
                CatalogScope::Full
            } else {
                spec.scope(catalog)
            })
        }
        // Designers require cross-schema references, roles, types and enum
        // labels. Never validate them against a partially expanded tree.
        Action::Design(_) | Action::Edit(_) => Some(CatalogScope::Full),
        _ => None,
    }
}

impl App {
    pub(super) fn poll_catalogs(&mut self) {
        let mut actions = Vec::new();
        // No tabs are added or removed until the collected actions run.
        // Resolve the active inspector once, not once per connection.
        let active_index = self
            .active
            .and_then(|id| self.tabs.iter().position(|t| t.id == id));
        for conn in &mut self.connections {
            if let Some((id, _)) = self.pending_relation
                && id == conn.id
                && let Some(live) = &mut conn.live
                && !live.reader.failed
                && !live.catalog.loaded(&CatalogScope::Names)
            {
                live.reader.editor = Some(CatalogScope::Names);
            }
            match conn.advance_metadata(&self.ctx, self.sidebar, &mut self.tabs, active_index) {
                Ok(Some(action)) => actions.push((conn.id, action)),
                Ok(None) => {}
                Err(e) => {
                    let live = conn.live.as_mut().unwrap();
                    live.reader = Reader {
                        failed: true,
                        ..Default::default()
                    };
                    live.loading = false;
                    self.notice = Some(format!(
                        "{} · Catálogo indisponível. Use F5 para atualizar. {e}",
                        conn.profile.name
                    ));
                }
            }
        }
        for (id, action) in actions {
            if self.dialog.is_some() {
                // A late metadata result must not replace a login or a write confirmation.
                if let Some(live) = self
                    .connections
                    .iter_mut()
                    .find(|c| c.id == id)
                    .and_then(|c| c.live.as_mut())
                {
                    live.reader.action = Some(action);
                }
            } else {
                self.object_action(&self.ctx.clone(), id, action);
            }
        }
    }

    pub(crate) fn prepare_action(&mut self, id: Id, mut action: Action) -> Option<Action> {
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
        else {
            return Some(action);
        };
        if let Some(scope) = action_scope(&action, &live.catalog)
            && !live.catalog.loaded(&scope)
        {
            if live.reader.failed {
                self.notice = Some("Atualize o catálogo com F5 antes de continuar.".into());
            } else {
                live.reader.action = Some(action);
                self.ctx.request_repaint();
            }
            return None;
        }
        if let Action::Inspect { spec, .. } = &mut action {
            spec.resolve_index(&live.catalog);
            if !spec.refresh(&live.catalog) {
                self.notice = Some("Objeto indisponível. Atualize o catálogo com F5.".into());
                return None;
            }
        }
        Some(action)
    }

    pub(crate) fn editor_metadata(&mut self, id: Id, request: CatalogRequest) {
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
        else {
            return;
        };
        let scope = match request {
            CatalogRequest::Objects => CatalogScope::Names,
            CatalogRequest::Columns { schema, name } => {
                let Some((s, obj)) = live
                    .catalog
                    .schemas
                    .iter()
                    .filter(|s| schema.as_ref().is_none_or(|n| *n == s.name))
                    .find_map(|s| {
                        s.objects
                            .iter()
                            .find(|o| {
                                o.name == name
                                    && matches!(
                                        o.kind,
                                        ObjectKind::Table
                                            | ObjectKind::View
                                            | ObjectKind::ForeignTable
                                            | ObjectKind::MaterializedView
                                            | ObjectKind::Package
                                            | ObjectKind::Synonym
                                    )
                            })
                            .map(|o| (s, o))
                    })
                else {
                    return;
                };
                CatalogScope::Object(s.name.clone(), obj.kind, obj.oid, name)
            }
        };
        if !live.reader.failed
            && !live.catalog.loaded(&scope)
            && live.reader.editor.as_ref() != Some(&scope)
            && live.reader.outstanding.as_ref() != Some(&scope)
        {
            live.reader.editor = Some(scope);
            self.ctx.request_repaint();
        }
    }
}

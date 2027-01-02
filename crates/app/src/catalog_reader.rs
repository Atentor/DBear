//! Auxiliary, read-only catalog sessions. The editor can look up a link while
//! the Explorer is reading a broader portion of the catalog.
//! Never send a user command or a transaction probe through this channel.
use super::*;
use database::{ObjectKind, SessionPurpose};
use explorer::Action;
use sql_editor::CatalogRequest;
#[path = "catalog_refresh.rs"]
mod refresh;
use refresh::Refresh;
#[cfg(test)]
#[path = "catalog_reader_tests.rs"]
mod tests;

const NAVIGATION_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Default)]
pub(super) struct Reader {
    session: Option<Session>,
    outstanding: Option<CatalogScope>,
    owner: Option<database::SessionContext>,
    retrying: bool,
    retry_deadline: Option<Instant>,
    editor: Option<CatalogScope>,
    action: Option<(NavigationFocus, Action)>,
    pub(super) failed: bool,
    pub(super) refresh_requested: bool,
    refresh: Option<Refresh>,
    designer: Option<Id>,
    discard: bool,
    cancelling: bool,
    started: Option<Instant>,
    connecting: bool,
    deadline: Option<Instant>,
    idle_since: Option<Instant>,
}

fn description(scope: &CatalogScope) -> String {
    match scope {
        CatalogScope::Roots => "Esquemas".into(),
        CatalogScope::Group(schema, kind) => format!("{} · {schema}", explorer::group(*kind).0),
        CatalogScope::Object(schema, _, _, name) => format!("{schema}.{name}"),
        CatalogScope::Sections => "Informações do servidor".into(),
        CatalogScope::Names => "Nomes dos objetos".into(),
        CatalogScope::Lookup { schema, name } => schema
            .as_ref()
            .map_or_else(|| name.clone(), |owner| format!("{owner}.{name}")),
        CatalogScope::Search(..) => "Pesquisa de objetos".into(),
        CatalogScope::Sizes(_) => "Tamanhos".into(),
        CatalogScope::Full => "Catálogo completo".into(),
    }
}

impl Live {
    // Incremental reads leave already resolved objects usable. A full reload
    // can replace their identity or projection, so wait for its result.
    pub(crate) fn replacing_catalog(&self) -> bool {
        self.loading && (!self.reader.active() || self.reader.refresh.is_some())
    }

    pub(crate) fn catalog_progress(&self) -> Option<String> {
        let reader = &self.reader;
        let scope = reader.outstanding.as_ref()?;
        if reader.cancelling || reader.discard {
            return Some("Cancelando leitura do catálogo…".into());
        }
        let seconds = reader.started?.elapsed().as_secs();
        if reader.connecting {
            if reader.retrying {
                return Some(format!("Reconectando ao catálogo… · {seconds} s"));
            }
            return Some(format!("Conectando ao catálogo… · {seconds} s"));
        }
        let stage = reader
            .refresh
            .as_ref()
            .map_or_else(String::new, |r| format!("Etapa {} · ", r.completed + 1));
        let query = reader
            .session
            .as_ref()
            .and_then(Session::operation_status)
            .map_or_else(String::new, |s| format!(" · {}", s.message));
        Some(format!(
            "{stage}{} · {seconds} s{query}",
            description(scope)
        ))
    }

    pub(crate) fn catalog_failed(&self) -> bool {
        self.reader.failed
    }

    pub(crate) fn cancel_catalog(&mut self) {
        if let Some(worker) = &self.reader.session
            && self.reader.active()
        {
            self.reader.cancelling = true;
            self.reader.refresh_requested = false;
            worker.cancel();
        }
    }
}

impl Reader {
    #[cfg(test)]
    pub(super) fn link_fixture(session: Session) -> Self {
        Self {
            session: Some(session),
            ..Self::default()
        }
    }

    // A cancellable link owns its request, independent of explorer and
    // completion queues. Borrow only a completely idle metadata connection.
    pub(super) fn begin_link(
        &mut self,
        conn: &mut Connection,
        scope: CatalogScope,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let live = conn.live.as_mut().ok_or("Conexão encerrada.")?;
        live.info.check_scope(&scope)?;
        for idle in [&mut live.navigation_reader, &mut live.reader] {
            if self.session.is_none()
                && !idle.active()
                && idle.editor.is_none()
                && idle.action.is_none()
                && !idle.refresh_requested
                && !idle.failed
            {
                self.session = idle.session.take();
                idle.idle_since = None;
            }
        }
        self.begin(
            scope,
            ctx,
            &live.info.context,
            Some(NAVIGATION_TIMEOUT),
            || {
                open_catalog_session(
                    &conn.profile,
                    &live.info.context,
                    live.session_password.as_deref(),
                    &live.oracle_context,
                    ctx,
                )
            },
        )
    }

    pub(super) fn poll_link(
        &mut self,
        conn: &Connection,
        ctx: &egui::Context,
        expected: &database::SessionContext,
    ) -> Result<Option<(CatalogScope, Catalog)>, String> {
        let live = conn
            .live
            .as_ref()
            .filter(|l| l.info.context.same_session(expected))
            .ok_or("A sessão de origem mudou.")?;
        let result = self.receive(ctx, expected, Some(NAVIGATION_TIMEOUT), || {
            open_catalog_session(
                &conn.profile,
                expected,
                live.session_password.as_deref(),
                &live.oracle_context,
                ctx,
            )
        })?;
        if let Some(deadline) = self.deadline {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        }
        Ok(result)
    }

    pub(super) fn cancel_link(&mut self) {
        if self.active()
            && let Some(worker) = &self.session
        {
            self.cancelling = true;
            worker.cancel();
        }
    }

    pub(super) fn return_link(&mut self, live: &mut Live) {
        let idle = &mut live.navigation_reader;
        if !idle.active() && idle.editor.is_none() && idle.session.is_none() {
            idle.session = self.session.take();
            idle.idle_since = self.idle_since.take();
        }
    }

    pub(super) fn connected_or_connecting(&self) -> bool {
        self.session.is_some()
    }

    pub(super) fn active(&self) -> bool {
        self.outstanding.is_some()
    }

    pub(super) fn reset_session(&mut self) {
        if !self.active() {
            self.session = None;
            self.idle_since = None;
            self.owner = None;
            self.retrying = false;
            self.retry_deadline = None;
        }
    }

    pub(super) fn restart_pending(&mut self) {
        let editor = self.editor.take().or_else(|| self.outstanding.take());
        *self = Self {
            editor,
            ..Self::default()
        };
    }

    fn begin(
        &mut self,
        scope: CatalogScope,
        ctx: &egui::Context,
        owner: &database::SessionContext,
        timeout: Option<Duration>,
        connect: impl FnOnce() -> Result<Session, String>,
    ) -> Result<(), String> {
        owner.check_scope(&scope)?;
        if self
            .owner
            .as_ref()
            .is_some_and(|old| !old.same_session(owner))
        {
            if self.active() {
                return Err("A sessão de origem mudou.".into());
            }
            self.reset_session();
        }
        if let Some(active) = &self.outstanding {
            return if active == &scope {
                Ok(())
            } else {
                Err("Já existe uma leitura do catálogo em andamento.".into())
            };
        }
        if self.cancelling || self.discard {
            return Err("Leitura cancelada.".into());
        }
        self.retrying = false;
        self.retry_deadline = None;
        let login = self.session.is_none();
        if login {
            self.session = Some(connect()?);
            self.arm(ctx, true, timeout);
        } else {
            self.arm(ctx, false, timeout);
            self.dispatch(&scope, ctx, timeout, connect)?;
        }
        self.idle_since = None;
        self.owner = Some(owner.clone());
        self.outstanding = Some(scope);
        Ok(())
    }

    fn dispatch(
        &mut self,
        scope: &CatalogScope,
        ctx: &egui::Context,
        timeout: Option<Duration>,
        connect: impl FnOnce() -> Result<Session, String>,
    ) -> Result<(), String> {
        let worker = self.session.as_ref().ok_or("Sessão de catálogo ausente.")?;
        if let Err(error) = worker.send(Command::LoadMetadata(scope.clone())) {
            // A closed channel may reject the request before its terminal
            // event has been consumed by the next frame.
            if let Some(Event::Disconnected(reason)) = worker.try_recv() {
                return self.retry(ctx, timeout, reason, connect);
            }
            return Err(error);
        }
        Ok(())
    }

    fn retry(
        &mut self,
        ctx: &egui::Context,
        timeout: Option<Duration>,
        error: String,
        connect: impl FnOnce() -> Result<Session, String>,
    ) -> Result<(), String> {
        if self.connecting
            || self.retrying
            || self.discard
            || self.cancelling
            || self.deadline.is_some_and(|end| Instant::now() >= end)
        {
            return Err(error);
        }
        self.retrying = true;
        self.retry_deadline = self.deadline;
        self.session = None;
        self.session = Some(connect()?);
        self.arm(ctx, true, timeout);
        Ok(())
    }

    fn arm(&mut self, ctx: &egui::Context, login: bool, timeout: Option<Duration>) {
        let start = Instant::now();
        self.connecting = login;
        if !self.retrying {
            self.started = Some(start);
        }
        let limit = if self
            .session
            .as_ref()
            .is_some_and(|s| s.engine == database::Engine::Oracle)
        {
            Some(if login {
                Duration::from_secs(15)
            } else {
                dbear_oracle::catalog_timeout()
            })
        } else {
            timeout
        };
        self.deadline = limit.map(|limit| start + limit);
        if let Some(original) = self.retry_deadline {
            // A new login and its repeated read share the old request's budget.
            self.deadline = Some(self.deadline.map_or(original, |end| end.min(original)));
        }
        if let Some(end) = self.deadline {
            ctx.request_repaint_after(end.saturating_duration_since(start));
        }
    }

    fn receive(
        &mut self,
        ctx: &egui::Context,
        expected: &database::SessionContext,
        timeout: Option<Duration>,
        connect: impl FnOnce() -> Result<Session, String>,
    ) -> Result<Option<(CatalogScope, Catalog)>, String> {
        if self
            .owner
            .as_ref()
            .is_some_and(|owner| !owner.same_session(expected))
        {
            return Err("A sessão de origem mudou.".into());
        }
        let Some(worker) = self.session.as_ref() else {
            return Ok(None);
        };
        let event = worker.try_recv();
        let expired = self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline);
        if event.is_some() || expired {
            if expired && event.is_none() {
                worker.cancel();
            }
            if self.cancelling {
                return Err("Leitura cancelada.".into());
            }
            if self.discard {
                self.discard = false;
                self.outstanding = None;
                self.deadline = None;
                self.reset_session();
                return Ok(None);
            }
            if expired
                && (self.retrying
                    || matches!(
                        event,
                        None | Some(Event::Connected(_) | Event::Disconnected(_))
                    ))
            {
                return Err(format!(
                    "Tempo limite ao carregar {}.",
                    self.outstanding
                        .as_ref()
                        .map_or_else(|| "catálogo".into(), description)
                ));
            }
        }
        match event {
            Some(Event::Connected(info)) => {
                if !self.connecting || info.context.workspace() != expected.workspace() {
                    return Err("O contexto da sessão de metadados difere do workspace.".into());
                }
                let scope = self
                    .outstanding
                    .as_ref()
                    .cloned()
                    .ok_or("Pedido de catálogo ausente.")?;
                expected.check_scope(&scope)?;
                self.arm(ctx, false, timeout);
                self.dispatch(&scope, ctx, timeout, connect)?;
                Ok(None)
            }
            Some(Event::Error(_))
                if !self.connecting && matches!(self.outstanding, Some(CatalogScope::Sizes(_))) =>
            {
                self.deadline = None;
                self.idle_since = Some(Instant::now());
                Ok(Some((self.outstanding.take().unwrap(), Catalog::default())))
            }
            Some(Event::Catalog(fragment)) => {
                if self.connecting || !fragment.matches_context(expected) {
                    return Err("O catálogo retornado pertence a outro schema.".into());
                }
                let scope = self
                    .outstanding
                    .take()
                    .ok_or("Resposta de catálogo inesperada.")?;
                self.deadline = None;
                self.idle_since = Some(Instant::now());
                Ok(Some((scope, fragment)))
            }
            Some(Event::Disconnected(_)) if !self.active() => {
                self.reset_session();
                Ok(None)
            }
            Some(Event::Disconnected(e)) => {
                self.retry(ctx, timeout, e, connect)?;
                Ok(None)
            }
            Some(Event::Error(e)) => Err(e),
            Some(_) => Err("Resposta inválida na conexão de catálogo.".into()),
            None => Ok(None),
        }
    }

    fn editor_scope(&mut self, catalog: &Catalog) -> Option<CatalogScope> {
        let scope = self.editor.as_ref()?;
        if catalog.loaded(scope) {
            self.editor = None;
            return None;
        }
        // A pending completion may have outlived a refresh. Resolve its
        // parent in the new snapshot before marking the details as loaded.
        if let CatalogScope::Object(owner, kind, oid, name) = scope {
            let group = CatalogScope::Group(owner.clone(), *kind);
            if !catalog.loaded(&group) {
                return Some(group);
            }
            if !catalog.schemas.iter().any(|s| {
                &s.name == owner
                    && s.objects
                        .iter()
                        .any(|obj| obj.kind == *kind && obj.oid == *oid && &obj.name == name)
            }) {
                self.editor = None;
                return None;
            }
        }
        // Keep the request until a matching response has been published.
        Some(scope.clone())
    }
}

fn open_catalog_session(
    profile: &Profile,
    owner: &database::SessionContext,
    password: Option<&String>,
    oracle_context: &Option<Result<database::OracleContext, String>>,
    ctx: &egui::Context,
) -> Result<Session, String> {
    let mut profile = profile.clone();
    profile.expected_workspace = Some(Box::new(owner.workspace().clone()));
    let ctx = ctx.clone();
    let wake = move || ctx.request_repaint();
    let purpose = SessionPurpose::Catalog(oracle_context.clone().transpose()?);
    if profile.integrated_login() {
        Ok(Session::open(profile, String::new(), wake, purpose))
    } else if profile.credential_id.is_some() {
        Ok(Session::saved(profile, purpose, wake))
    } else {
        let password = password
            .cloned()
            .ok_or("Reconecte o perfil para abrir o catálogo.")?;
        Ok(Session::open(profile, password, wake, purpose))
    }
}

impl Connection {
    pub(super) fn begin_metadata(
        &mut self,
        scope: CatalogScope,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        let live = self.live.as_mut().unwrap();
        live.reader
            .begin(scope, ctx, &live.info.context, None, || {
                open_catalog_session(
                    &self.profile,
                    &live.info.context,
                    live.session_password.as_deref(),
                    &live.oracle_context,
                    ctx,
                )
            })?;
        live.loading = true;
        Ok(())
    }

    fn advance_navigation(&mut self, ctx: &egui::Context, tabs: &mut [Tab]) -> Result<(), String> {
        let Some(live) = self.live.as_mut() else {
            return Ok(());
        };
        // A schema change has to publish its new snapshot before resolving a
        // pending link. An ordinary Explorer read does not hold up navigation.
        if live.reconciling_oracle() || (live.loading && !live.reader.active()) {
            return Ok(());
        }
        let reader = &mut live.navigation_reader;
        let superseded =
            reader.active() && reader.editor.is_some() && reader.outstanding != reader.editor;
        if superseded && reader.retrying {
            reader.cancel_link();
            reader.restart_pending();
        }
        if let Some((scope, fragment)) =
            reader.receive(ctx, &live.info.context, Some(NAVIGATION_TIMEOUT), || {
                if superseded {
                    return Err("A navegação foi substituída.".into());
                }
                open_catalog_session(
                    &self.profile,
                    &live.info.context,
                    live.session_password.as_deref(),
                    &live.oracle_context,
                    ctx,
                )
            })?
        {
            live.catalog.merge(scope, fragment);
            self.tree.invalidate_catalog();
            for tab in tabs
                .iter_mut()
                .filter(|tab| tab.connection == Some(self.id))
            {
                tab.editor.catalog_updated();
            }
        }
        if reader.active() {
            if let Some(deadline) = reader.deadline {
                ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
            }
            return Ok(());
        }
        if let Some(scope) = reader.editor.clone() {
            if !live.catalog.loaded(&scope) {
                live.info.check_scope(&scope)?;
                // A ready Explorer session can do the lookup without another
                // login. If it is busy, the link gets its own read-only session.
                if reader.session.is_none() && !live.reader.active() {
                    reader.session = live.reader.session.take();
                    live.reader.idle_since = None;
                }
                return reader.begin(
                    scope,
                    ctx,
                    &live.info.context,
                    Some(NAVIGATION_TIMEOUT),
                    || {
                        open_catalog_session(
                            &self.profile,
                            &live.info.context,
                            live.session_password.as_deref(),
                            &live.oracle_context,
                            ctx,
                        )
                    },
                );
            }
            reader.editor = None;
        }
        if let Some(idle) = reader.idle_since {
            if !live.reader.failed && !live.reader.active() && live.reader.session.is_none() {
                live.reader.session = reader.session.take();
                live.reader.idle_since = reader.idle_since.take();
            } else if let Some(remaining) = Duration::from_secs(60).checked_sub(idle.elapsed()) {
                ctx.request_repaint_after(remaining);
            } else {
                reader.reset_session();
            }
        }
        Ok(())
    }

    fn advance_metadata(
        &mut self,
        ctx: &egui::Context,
        sidebar: bool,
        tabs: &mut [Tab],
        active_index: Option<usize>,
    ) -> Result<Option<(NavigationFocus, Action)>, String> {
        let Some(live) = self.live.as_mut() else {
            return Ok(None);
        };
        if live.reader.failed || (live.loading && !live.reader.active()) {
            return Ok(None);
        }
        let update = live.reader.receive(ctx, &live.info.context, None, || {
            open_catalog_session(
                &self.profile,
                &live.info.context,
                live.session_password.as_deref(),
                &live.oracle_context,
                ctx,
            )
        })?;
        live.loading = live.reader.active();
        if let Some((scope, fragment)) = update {
            use crate::ui_diagnostics::{self, Stage};

            let mut timing = ui_diagnostics::measure(Stage::Catalog);
            if ui_diagnostics::enabled() {
                let objects = fragment
                    .schemas
                    .iter()
                    .map(|schema| schema.objects.len())
                    .sum();
                timing.work(objects, 0);
            }
            let sizes = matches!(scope, CatalogScope::Sizes(_));
            let refreshing = live.reader.refresh.is_some();
            if let Some(refresh) = &mut live.reader.refresh {
                refresh.catalog.merge(scope, fragment);
                refresh.completed += 1;
                if let Some(next) =
                    refresh.next(self.id, tabs, (sidebar && self.open).then_some(&self.tree))
                {
                    self.begin_metadata(next, ctx)?;
                    return Ok(None);
                }
                live.catalog = live.reader.refresh.take().unwrap().catalog;
            } else {
                live.catalog.merge(scope, fragment);
            }
            if !sizes {
                self.tree.invalidate_catalog();
                for tab in tabs
                    .iter_mut()
                    .filter(|tab| tab.connection == Some(self.id))
                {
                    if refreshing
                        && tab.object.as_ref().is_some_and(|o| !o.needs_metadata())
                        && (!tab.running() || matches!(tab.output, Output::Waiting { .. }))
                    {
                        tab.sync_object(&live.catalog);
                    }
                    tab.editor.catalog_updated();
                }
            }
            if refreshing && live.reader.designer.is_some() {
                return Ok(None);
            }
        }
        if live.reader.active() {
            // Other repaints can supersede the original timer. The deadline
            // must also fire when the explorer is hidden or collapsed.
            if let Some(deadline) = live.reader.deadline {
                ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
            }
            return Ok(None);
        }
        let visible = sidebar && self.open;
        if live.reader.refresh_requested
            && matches!(
                live.session.engine,
                database::Engine::Oracle | database::Engine::MySql
            )
        {
            if matches!(live.oracle_context, Some(Err(_)))
                && (live.activity.inspect_after_refresh || live.activity.pending.is_some())
            {
                return Ok(None);
            }
            live.reader.refresh_requested = false;
            let refresh = Refresh::new(self, tabs, visible);
            self.live.as_mut().unwrap().reader.refresh = Some(refresh);
            self.begin_metadata(CatalogScope::Roots, ctx)?;
            return Ok(None);
        }
        let design = active_index
            .and_then(|i| tabs.get(i))
            .filter(|t| t.connection == Some(self.id))
            .and_then(|tab| tab.design.as_ref())
            .and_then(|form| form.oracle_scope(&live.catalog));
        let restored = active_index.and_then(|i| tabs.get_mut(i)).filter(|t| {
            t.connection == Some(self.id)
                && matches!(t.output, Output::Idle)
                && t.design.is_none()
                && !t.grid.dirty()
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
        } else if let Some((_, action)) = &live.reader.action {
            let Some(scope) = action_scope(action, catalog) else {
                return Ok(live.reader.action.take());
            };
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
        } else if design.is_some() {
            design
        } else if let Some(scope) = live.reader.editor_scope(catalog) {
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
        Action::Edit(spec) | Action::OpenScript(spec) if spec.replaceable_definition() => {
            // The object editor reads and verifies its definition by OBJECT_ID.
            // Its identity may already be present in a partially loaded schema.
            if spec.target(catalog).is_some() {
                None
            } else {
                Some(spec.group_scope(catalog).unwrap_or(CatalogScope::Names))
            }
        }
        Action::Inspect { spec, .. } | Action::OpenScript(spec) => Some(spec.scope(catalog)),
        Action::Design(_) | Action::Edit(_)
            if catalog.engine != database::Engine::PostgreSql
                && !catalog.loaded(&CatalogScope::Names) =>
        {
            Some(CatalogScope::Names)
        }
        Action::Edit(spec) if catalog.engine != database::Engine::PostgreSql => {
            Some(spec.scope(catalog))
        }
        Action::Design(spec) if catalog.engine != database::Engine::PostgreSql => Some(
            spec.parent
                .and_then(|id| explorer::ObjectSpec::relation(catalog, id))
                .map_or(CatalogScope::Roots, |parent| parent.scope(catalog)),
        ),
        // PostgreSQL designers also require roles, enum labels and cross-schema references.
        Action::Design(_) | Action::Edit(_) => Some(CatalogScope::Full),
        _ => None,
    }
}

impl App {
    pub(super) fn poll_catalogs(&mut self) {
        const CATALOG_BUDGET: Duration = Duration::from_millis(2);

        let mut actions = Vec::new();
        let mut designs = Vec::new();
        // No tabs are added or removed until the collected actions run.
        // Resolve the active inspector once, not once per connection.
        let active_index = self
            .active
            .and_then(|id| self.tabs.iter().position(|t| t.id == id));
        let focus = self.navigation_focus();
        if self
            .pending_relation
            .is_some_and(|(_, _, origin)| origin != focus)
        {
            self.pending_relation = None;
        }
        let started = Instant::now();
        let count = self.connections.len();
        let start = self.catalog_poll_start.min(count.saturating_sub(1));
        for offset in 0..count {
            let index = (start + offset) % count;
            if offset > 0 && started.elapsed() >= CATALOG_BUDGET {
                self.catalog_poll_start = index;
                self.ctx.request_repaint();
                break;
            }
            let conn = &mut self.connections[index];
            if let Some(live) = &mut conn.live
                && live
                    .reader
                    .action
                    .as_ref()
                    .is_some_and(|(origin, _)| *origin != focus)
            {
                live.reader.action = None;
            }
            if let Some((id, _, _)) = self.pending_relation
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
                    if live.reconciling_oracle() {
                        // Do not issue queued inspector SQL by name when we
                        // could not revalidate its OID. Never touch user SQL.
                        for tab in &mut self.tabs {
                            if tab.connection == Some(conn.id)
                                && tab.object.is_some()
                                && matches!(tab.output, Output::Waiting { .. })
                            {
                                tab.output = Output::Error(
                                    "Não foi possível confirmar a identidade do objeto. Atualize o catálogo e tente novamente.".into()
                                );
                            }
                        }
                    }
                    live.fail_refreshing_design(&mut self.tabs, &e);
                    live.reader = Reader {
                        failed: true,
                        ..Default::default()
                    };
                    live.loading = false;
                    self.notice = Some(format!(
                        "{} · Catálogo não atualizado. Tente novamente no Explorador. {e}",
                        conn.profile.name
                    ));
                }
            }
            if let Err(error) = conn.advance_navigation(&self.ctx, &mut self.tabs) {
                let live = conn.live.as_mut().unwrap();
                let mut reader = std::mem::take(&mut live.navigation_reader);
                let scope = reader.outstanding.take().or_else(|| reader.editor.clone());
                let superseded = reader.editor.is_some() && reader.editor != scope;
                if superseded {
                    live.navigation_reader.editor = reader.editor.take();
                    self.ctx.request_repaint();
                }
                if let Some(scope) = scope {
                    for tab in self
                        .tabs
                        .iter_mut()
                        .filter(|tab| tab.connection == Some(conn.id))
                    {
                        tab.editor.catalog_request_failed(&scope);
                    }
                    if !superseded {
                        self.notice = Some(format!(
                            "{} · Não foi possível abrir {}. {error}",
                            conn.profile.name,
                            description(&scope)
                        ));
                    }
                }
            }
            if let Some(live) = &mut conn.live
                && !live.reader.active()
                && !live.reader.refresh_requested
                && let Some(tab) = live.reader.designer.take()
            {
                designs.push((conn.id, tab));
            }
        }
        for (id, tab) in designs {
            self.finish_design(id, tab);
        }
        for (id, (origin, action)) in actions {
            if self.navigation_focus() != origin {
                continue;
            }
            if self.dialog.is_some() {
                // A late metadata result must not replace a login or a write confirmation.
                if let Some(live) = self
                    .connections
                    .iter_mut()
                    .find(|c| c.id == id)
                    .and_then(|c| c.live.as_mut())
                {
                    live.reader.action = Some((origin, action));
                }
            } else {
                self.object_action(&self.ctx.clone(), id, action);
            }
        }
    }

    pub(crate) fn prepare_action(&mut self, id: Id, mut action: Action) -> Option<Action> {
        let origin = self.navigation_focus();
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
        else {
            return Some(action);
        };
        let owner = match &action {
            Action::Design(spec) => spec.schema.as_deref(),
            Action::Debug(target) => Some(target.schema.as_str()),
            Action::Inspect { spec, .. } | Action::Edit(spec) | Action::OpenScript(spec) => {
                spec.owner()
            }
            Action::Maintenance { object, .. } => object.as_ref().and_then(|o| o.owner()),
            Action::Change(change) => change.object.as_ref().and_then(|o| o.owner()),
            _ => None,
        };
        if let Some(owner) = owner
            && let Err(error) = live.info.check_owner(owner)
        {
            self.notice = Some(error);
            return None;
        }
        if let Some(scope) = action_scope(&action, &live.catalog)
            && !live.catalog.loaded(&scope)
        {
            if live.reader.failed {
                self.notice = Some("Atualize o catálogo antes de continuar.".into());
            } else {
                live.reader.action = Some((origin, action));
                self.ctx.request_repaint();
            }
            return None;
        }
        if let Action::Inspect { spec, .. } | Action::OpenScript(spec) = &mut action {
            spec.resolve_index(&live.catalog);
            if !spec.refresh(&live.catalog) {
                self.notice = Some("Objeto indisponível. Atualize o catálogo.".into());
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
            CatalogRequest::Navigate(scope) => {
                let reader = &mut live.navigation_reader;
                if live.catalog.loaded(&scope) || reader.editor.as_ref() == Some(&scope) {
                    return;
                }
                reader.editor = Some(scope);
                self.ctx.request_repaint();
                return;
            }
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
        self.request_scope(id, scope);
    }

    pub(crate) fn request_scope(&mut self, id: Id, scope: CatalogScope) {
        if let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
            && !live.reader.failed
            && !live.catalog.loaded(&scope)
            && live.reader.editor.as_ref() != Some(&scope)
            && live.reader.outstanding.as_ref() != Some(&scope)
        {
            live.reader.editor = Some(scope);
            self.ctx.request_repaint();
        }
    }
}

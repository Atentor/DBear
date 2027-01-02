//! Keep the draft, validation and PostgreSQL response bound to the originating tab.
use super::*;
use crate::model::Tab;
use explorer::{Change, Target};

impl Designer {
    pub(crate) fn title(&self) -> &'static str {
        self.spec.title
    }

    pub(crate) fn icon(&self) -> Icon {
        self.spec.icon
    }

    pub(crate) fn shortcut_save(&self) -> bool {
        self.phase == Phase::Draft
            && !matches!(self.spec.kind, "DROP" | "MAINTENANCE")
            && !self.other_database()
    }

    pub(super) fn other_database(&self) -> bool {
        matches!(&self.form, Form::Change(c) if c.database)
    }

    fn rename_to(&self) -> Option<&str> {
        match &self.form {
            Form::Change(change) => change.new_name.as_deref(),
            Form::Oracle(form) => form.rename_to(),
            Form::Component(form) => Some(form.name()),
            Form::Table(_) if self.spec.kind == "EDIT COLUMN" => Some(&self.name),
            _ => None,
        }
    }

    fn host(
        &self,
        catalog: &Catalog,
        active: Option<&Tab>,
    ) -> Option<(Box<ObjectSpec>, Option<&'static str>)> {
        let current = active.and_then(|t| t.object.as_deref());
        if let Some(source) = &self.source {
            if let Some(o) = current {
                if o.spec.same_object(source) {
                    return Some((source.clone(), None));
                }
                if o.spec.diagram.is_some()
                    && o.spec
                        .selected_item(catalog, o.page_label(), &source.title)
                        .is_some_and(|child| child.same_object(source))
                {
                    return Some((o.spec.clone(), Some(o.page_label())));
                }
            }
            return Some((source.clone(), None));
        }
        let page = self.section()?;
        let parent = self.spec.parent?;
        if self.spec.kind == "EDIT COLUMN"
            && let Some(o) = current
            && let Some(Target::Column(_, obj, col)) = o.spec.target(catalog)
            && obj.oid == parent
            && self.name == col.name
        {
            return Some((o.spec.clone(), None));
        }
        let spec = ObjectSpec::relation(catalog, parent)?;
        Some((spec, Some(page)))
    }
}

pub(crate) fn editable(spec: &ObjectSpec, catalog: &Catalog) -> bool {
    spec.edit_table(catalog).is_some()
        || spec.edit_column(catalog, None).is_some()
        || spec.replaceable_definition()
        || (matches!(catalog.engine, Engine::MySql | Engine::SqlServer) && spec.inline_script())
        || (catalog.engine == Engine::PostgreSql
            && (ComponentForm::new(spec, catalog).is_some()
                || AlterForm::new(spec, catalog).is_some()))
}

impl App {
    pub(crate) fn start_design(&mut self, id: Id, mut spec: Design) {
        let Some(engine) = self.connection(Some(id)).map(|c| c.profile.engine) else {
            return;
        };
        if spec.schema.is_none()
            && let Some(live) = self.connection(Some(id)).and_then(|c| c.live.as_ref())
        {
            spec.schema = Some(live.info.schema.clone());
        }
        let instance = self.design_id();
        self.attach_design(id, Designer::new_for(spec, instance, engine));
    }

    pub(crate) fn start_tool(
        &mut self,
        id: Id,
        title: &'static str,
        sql: String,
        object: Option<Box<ObjectSpec>>,
    ) {
        let draft = Designer::operation(
            "MAINTENANCE",
            title,
            Icon::Wrench,
            Form::Maintenance(sql),
            object,
            self.design_id(),
        );
        self.attach_design(id, draft);
    }

    pub(crate) fn start_change(&mut self, id: Id, mut change: Change) {
        let (kind, icon) = if change.new_name.is_some() {
            ("RENAME", Icon::Pencil)
        } else {
            ("DROP", Icon::Trash2)
        };
        let source = change.object.take();
        let mut draft = Designer::operation(
            kind,
            change.label,
            icon,
            Form::Change(Box::new(change)),
            source,
            self.design_id(),
        );
        if let Some(live) = self.connection(Some(id)).and_then(|c| c.live.as_ref())
            && let Some(Target::Column(_, _, col)) =
                draft.source.as_ref().and_then(|s| s.target(&live.catalog))
        {
            draft.spec.column = Some(col.clone());
        }
        self.attach_design(id, draft);
    }

    pub(crate) fn start_edit(&mut self, id: Id, object: Box<ObjectSpec>) {
        let Some(live) = self.connection(Some(id)).and_then(|c| c.live.as_ref()) else {
            return;
        };
        let catalog = &live.catalog;
        if let Some(spec) = object
            .edit_table(catalog)
            .or_else(|| object.edit_column(catalog, None))
        {
            self.start_design(id, spec);
            return;
        }
        if catalog.engine != Engine::PostgreSql {
            if object.inline_script() {
                self.open_object(id, object, Some("Script"));
            }
            return;
        }
        let tab = self.tab().filter(|t| t.connection == Some(id));
        let form = if let Some(mut component) = ComponentForm::new(&object, catalog) {
            if let Some(tab) = tab
                && let Some(o) = &tab.object
                && let Some(row) = tab.grid.selected_row()
                && let Output::Finished(result) = &tab.output
                && let Some(set) = result.sets.first()
                && set
                    .rows
                    .get(row)
                    .and_then(|r| r.first())
                    .and_then(Option::as_deref)
                    == Some(&object.title)
                && o.spec
                    .selected_item(catalog, o.page_label(), &object.title)
                    .is_some_and(|s| s.same_object(&object))
            {
                component.prefill(set, row);
            }
            Form::Component(Box::new(component))
        } else if let Some(mut form) = AlterForm::new(&object, catalog) {
            if let Some(properties) = tab.and_then(|t| t.properties(&object)) {
                form.prefill(properties);
            }
            Form::Alter(Box::new(form))
        } else {
            self.notice = Some("Objeto indisponível para edição. Atualize o catálogo.".into());
            return;
        };
        let draft = Designer::operation(
            "ALTER",
            "Editar propriedades",
            object.icon,
            form,
            Some(object),
            self.design_id(),
        );
        self.attach_design(id, draft);
    }

    fn design_id(&mut self) -> egui::Id {
        egui::Id::unique(("object-editor", self.id()))
    }

    fn attach_design(&mut self, id: Id, mut draft: Designer) {
        if !self.connect(id) {
            return;
        }
        let host = self
            .connection(Some(id))
            .and_then(|c| c.live.as_ref())
            .and_then(|live| {
                draft.host(
                    &live.catalog,
                    self.tab().filter(|t| t.connection == Some(id)),
                )
            });
        if draft.spec.kind == "EDIT COLUMN" {
            draft.source = self
                .connection(Some(id))
                .and_then(|c| c.live.as_ref())
                .and_then(|live| {
                    ObjectSpec::relation(&live.catalog, draft.spec.parent?)?.selected_item(
                        &live.catalog,
                        "Colunas",
                        &draft.name,
                    )
                });
        }
        if let Some((spec, page)) = host {
            if let Some(tab) = self.tabs.iter().find(|t| {
                t.connection == Some(id)
                    && t.object.as_ref().is_some_and(|o| o.spec.same_object(&spec))
            }) {
                let tab_id = tab.id;
                if tab.design.is_some() || tab.dirty() || tab.running() || tab.compiling_oracle() {
                    self.activate(Some(tab_id));
                    self.notice =
                        Some("Conclua a operação atual ou reverta as alterações desta aba.".into());
                    return;
                }
                let current = tab.object.as_ref().unwrap().page_label();
                let page = page.unwrap_or(if matches!(current, "Dados" | "Diagrama") {
                    "Propriedades"
                } else {
                    current
                });
                self.activate(Some(tab_id));
                if page != current {
                    self.open_object(id, spec, Some(page));
                }
            } else {
                self.open_object(id, spec, page);
            }
        } else {
            let title = if draft.spec.kind == "MAINTENANCE" {
                draft.title().to_owned()
            } else {
                format!("Criar {}", draft.title().to_lowercase())
            };
            self.add_tab(title, String::new(), Some(id), None);
        }
        self.notice = None;
        self.confirmation = None;
        self.tab_mut().unwrap().design = Some(Box::new(draft));
    }

    pub(crate) fn save_design(&mut self, explicit: bool) {
        self.save_reviewed_design(explicit, None);
    }

    pub(crate) fn save_reviewed_design(
        &mut self,
        explicit: bool,
        review: Option<(Id, database::SessionContext, String)>,
    ) {
        let Some(tab) = self.tabs.iter_mut().find(|t| Some(t.id) == self.active) else {
            return;
        };
        let Some(form) = &mut tab.design else { return };
        if form.phase != Phase::Draft || form.other_database() || !explicit && !form.shortcut_save()
        {
            return;
        }
        let Some((live, autocommit, production, read_only)) = self
            .connections
            .iter_mut()
            .find(|c| Some(c.id) == tab.connection)
            .and_then(|c| {
                Some((
                    c.live.as_mut()?,
                    c.profile.autocommit,
                    c.profile.production,
                    c.profile.read_only,
                ))
            })
        else {
            if let Some(id) = tab.connection {
                self.connect(id);
            }
            return;
        };
        if read_only {
            form.error = Some(crate::model::admin::READ_ONLY.into());
            return;
        }
        if live.busy()
            || live.refreshing_design()
            || form.oracle_scope(&live.catalog).is_some()
            || matches!(tab.output, Output::Waiting { .. } | Output::Running(_))
        {
            self.notice = Some("Aguarde a conexão ficar disponível e salve novamente.".into());
            return;
        }
        if form.spec.schema.is_some()
            && let Err(error) = live.info.check_owner(&form.schema)
        {
            form.error = Some(error);
            return;
        }
        if let Some(source) = &form.source
            && source.target(&live.catalog).is_none()
        {
            form.error = Some("O objeto de origem não está no catálogo deste workspace.".into());
            return;
        }
        self.notice = None;
        match form.sql(&live.catalog) {
            Ok(sql)
                if review.as_ref().is_some_and(|(id, session, text)| {
                    *id != tab.id || !session.same_session(&live.info.context) || text != &sql
                }) =>
            {
                form.error = Some("A sessão ou o SQL mudou. Revise a operação novamente.".into());
            }
            Ok(sql) if production && review.is_none() => {
                self.dialog = Some(crate::model::Dialog::ReviewDesign(
                    tab.id,
                    live.info.context.clone(),
                    sql,
                ));
            }
            Ok(sql) => form.apply(live, tab.id, sql, autocommit),
            // The editor already displays validation errors and disables Save.
            Err(_) if form.preview || !form.name.is_empty() || form.source.is_some() => {}
            Err(err) => form.error = Some(err),
        }
    }

    pub(crate) fn stop_design(&mut self) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| Some(t.id) == self.active)
            && let Some(form) = &mut tab.design
            && form.phase == Phase::Running
            && !form.stop_requested
            && let Some(live) = self
                .connections
                .iter()
                .find(|c| Some(c.id) == tab.connection)
                .and_then(|c| c.live.as_ref())
            && live.designing == Some(tab.id)
        {
            live.session.cancel();
            form.stop_requested = true;
        }
    }

    pub(crate) fn revert_design(&mut self) {
        let Some(tab) = self.tab_mut() else { return };
        if tab.design.as_ref().is_none_or(|f| f.pending()) {
            return;
        }
        tab.design = None;
        let id = tab.id;
        if tab.object.is_none() {
            self.close_tab(id, true);
        }
        self.notice = None;
    }

    pub(crate) fn finish_design(&mut self, connection: Id, id: Id) {
        let Some((live, profile)) = self
            .connections
            .iter()
            .find(|c| c.id == connection)
            .and_then(|c| Some((c.live.as_ref()?, &c.profile)))
        else {
            return;
        };
        let catalog = &live.catalog;
        // A SQL tab can start a paged read while Oracle refreshes the
        // designer. Do not replace its cursor with an automatic inspector SQL.
        let reload = matches!(profile.engine, Engine::PostgreSql | Engine::SqlServer)
            || (live.running.is_none() && !self.tabs.iter().any(|t| {
                t.connection == Some(connection)
                    && (t.occupies_editor()
                        || matches!(&t.output, Output::Finished(result) if result.cursor.is_some()))
            }));
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        let Some(form) = tab.design.take() else {
            return;
        };
        let target = form.source.as_deref();
        let name = form
            .rename_to()
            .unwrap_or_else(|| target.map_or(form.name.as_str(), |s| &s.title));
        let message = match form.spec.kind {
            _ if matches!(profile.engine, Engine::PostgreSql | Engine::SqlServer)
                && !profile.autocommit =>
            {
                format!("{name} · Alterações aplicadas à transação. Use Commit ou Rollback.")
            }
            "DATABASE" => format!("Banco {name} criado. Use uma nova conexão para acessá-lo."),
            "DROP" => format!("{name} · Exclusão aplicada à sessão."),
            "MAINTENANCE" => format!("{} · Concluído.", form.title()),
            _ => format!("{} · {name} · Alterações salvas na sessão.", form.title()),
        };
        self.confirmation = Some((
            format!("{}  ·  {message}", profile.name),
            std::time::Instant::now(),
        ));
        let mut close = Vec::new();
        if tab.object.is_none() {
            if let Some(spec) =
                ObjectSpec::created(catalog, form.spec.kind, &form.schema, &form.name)
            {
                tab.bind_object(spec, reload);
            } else {
                close.push(id);
            }
        }
        for t in self
            .tabs
            .iter_mut()
            .filter(|t| t.connection == Some(connection))
        {
            let Some(o) = t.object.as_ref() else { continue };
            if t.running() || t.dirty() {
                continue;
            }
            if let Some(source) = target
                && o.spec.same_object(source)
            {
                if form.spec.kind == "DROP" {
                    close.push(t.id);
                    continue;
                }
                if let Some(name) = form.rename_to()
                    && let Some(spec) = source.renamed(catalog, name)
                {
                    t.bind_object(spec, reload);
                    continue;
                }
            }
            if t.id == id
                || target.is_some_and(|source| o.spec.same_object(source))
                || (o.spec.diagram.is_some()
                    && o.spec.diagram == form.spec.parent
                    && !o.data_page())
            {
                t.sync_object(catalog);
                if reload {
                    t.reload_properties();
                }
            }
        }
        for id in close {
            self.close_tab(id, true);
        }
    }
}

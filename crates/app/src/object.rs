//! Object inspectors share the profile's session, but never run the SQL editor
//! or add their metadata queries to its history.
use crate::{diagram, model::*};
use database::{Catalog, Command, QueryResult, ResultSet};
use egui::{Align, FontId, Layout, Rect, RichText, ScrollArea, Sense, Ui, UiBuilder, vec2};
use explorer::ObjectSpec;
use serde::{Deserialize, Serialize};
use theme::{Icon, bold};
use ui::{Kind, action, bar, glyph, palette, tool};

#[path = "object/script.rs"]
mod script;
#[path = "object/server.rs"]
mod server;

const BATCH: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Page {
    Properties(usize),
    Data(usize),
    All,
    Diagram,
    Script,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ObjectBookmark {
    identity: explorer::ObjectIdentity,
    section: String,
    offset: usize,
    #[serde(default, skip_serializing_if = "diagram::Positions::is_empty")]
    positions: diagram::Positions,
}

pub(crate) struct ObjectState {
    pub spec: Box<ObjectSpec>,
    resume_section: Option<String>,
    page: Page,
    detail: usize,
    offset: usize,
    more: bool,
    server: server::Server,
    next_offset: usize,
    pub(crate) fetching: bool,
    paused: bool,
    summary: Option<ResultSet>,
    diagram: diagram::Diagram,
    legacy_diagram: Option<ResultSet>,
    missing: bool,
    pub(crate) rebind: bool,
    script_applied: bool,
}

impl ObjectState {
    pub(crate) fn session_closed(&mut self) {
        self.rebind = true;
        self.server.invalidate_anchor();
        self.more = false;
        self.fetching = false;
        self.legacy_diagram = None;
        self.summary = None;
    }

    pub(crate) fn needs_metadata(&self) -> bool {
        self.resume_section.is_some() && self.missing
    }
    pub(crate) fn bookmark(&self) -> ObjectBookmark {
        ObjectBookmark {
            identity: self.spec.identity(),
            positions: self.diagram.offsets.clone(),
            section: self
                .resume_section
                .clone()
                .unwrap_or_else(|| self.page_label().into()),
            offset: match self.page {
                Page::Data(offset) => offset,
                _ if self.resume_section.is_some() => self.offset,
                _ => 0,
            },
        }
    }

    pub(crate) fn restore(bookmark: ObjectBookmark, profile: &database::Profile) -> Box<Self> {
        let mut state = Self::new(ObjectSpec::offline(bookmark.identity, profile));
        state.diagram.offsets = bookmark.positions;
        state.missing = true;
        if bookmark.section == "Script" && state.spec.inline_script() {
            state.page = Page::Script;
        }
        state.resume_section = Some(bookmark.section);
        if bookmark.offset.checked_add(BATCH + 1).is_some() {
            state.offset = bookmark.offset;
        }
        Box::new(state)
    }

    fn awaiting_catalog(&self, conn: &Connection) -> bool {
        self.missing
            || conn.live.as_ref().is_none_or(|live| {
                live.replacing_catalog() || self.spec.target(&live.catalog).is_none()
            })
    }

    pub(crate) fn data_page(&self) -> bool {
        matches!(self.page, Page::Data(_) | Page::All)
    }

    pub(crate) fn all_rows(&self) -> bool {
        self.page == Page::All
    }

    fn new(spec: Box<ObjectSpec>) -> Self {
        Self {
            spec,
            resume_section: None,
            page: Page::Properties(0),
            detail: 0,
            offset: 0,
            more: false,
            server: Default::default(),
            next_offset: 0,
            fetching: false,
            paused: false,
            summary: None,
            diagram: Default::default(),
            legacy_diagram: None,
            missing: false,
            rebind: false,
            script_applied: false,
        }
    }

    fn requested(&self, label: &str) -> Page {
        match label {
            "Dados" if self.spec.data.is_some() => Page::Data(0),
            "Diagrama" if self.spec.diagram.is_some() => Page::Diagram,
            "Script" if self.spec.inline_script() => Page::Script,
            _ => Page::Properties(
                self.spec
                    .sections
                    .iter()
                    .position(|(name, _)| *name == label)
                    .unwrap_or(0),
            ),
        }
    }

    pub fn page_label(&self) -> &'static str {
        match self.page {
            Page::Properties(index) => self
                .spec
                .sections
                .get(index)
                .map_or("Propriedades", |section| section.0),
            Page::Data(_) | Page::All => "Dados",
            Page::Diagram => "Diagrama",
            Page::Script => "Script",
        }
    }

    fn query(&self) -> String {
        match self.page {
            Page::Properties(index) => {
                let sql = &self.spec.sections[index].1;
                match &self.spec.summary {
                    Some(summary) => format!("{summary}\n{sql}"),
                    None => sql.clone(),
                }
            }
            Page::Data(offset) => self.batch_query(offset),
            Page::All => self.data_sql(None),
            Page::Diagram => self.diagram.query(&self.spec),
            Page::Script => self
                .spec
                .editable_script_query()
                .map(|(_, query)| query)
                .unwrap_or_default(),
        }
    }

    fn batch_query(&self, offset: usize) -> String {
        self.data_sql(Some((BATCH + 1, offset)))
    }

    fn take_batch(&mut self, set: &mut ResultSet, offset: usize) {
        self.more = set.rows.len() > BATCH;
        set.rows.truncate(BATCH);
        self.next_offset = offset + set.rows.len();
        self.server.capture(&self.spec, set, self.next_offset);
        self.paused = false;
    }

    pub fn receive(&mut self, result: &mut QueryResult) -> Result<(), String> {
        if let Page::Properties(_) = self.page
            && self.spec.summary.is_some()
        {
            if result.sets.first().is_none_or(|set| set.rows.is_empty()) {
                return Err("Objeto indisponível. Atualize o catálogo da conexão.".into());
            }
            self.summary = Some(result.sets.remove(0));
        }
        let Some(set) = result.sets.first_mut() else {
            return Err("O servidor não retornou a seção solicitada.".into());
        };
        if self.page_label() == "DDL" && self.spec.engine() == database::Engine::MySql {
            crate::designer::definition::mysql_ddl(set);
        } else if self.page_label() == "DDL" && self.spec.engine() == database::Engine::SqlServer {
            dbear_mssql::module_ddl(set)?;
        }
        match self.page {
            Page::Diagram => {
                self.legacy_diagram = None;
                self.diagram.partial = result.truncated;
            }
            Page::Data(offset) => {
                self.take_batch(set, offset);
                if result.truncated {
                    self.paused = true;
                    self.more = !set.rows.is_empty();
                }
            }
            Page::All => {
                self.more = false;
                self.next_offset = set.rows.len();
            }
            Page::Properties(_) if self.page_label() == "Geral" && set.rows.len() == 1 => {
                // Key/value rows also expose long definitions through the grid's cell viewer.
                let values = set.rows.pop().unwrap();
                set.rows = set
                    .columns
                    .drain(..)
                    .zip(values)
                    .map(|(name, value)| vec![Some(name), value])
                    .collect();
                set.columns = vec!["Propriedade".into(), "Valor".into()];
            }
            _ => {}
        }
        Ok(())
    }
}

impl Tab {
    pub(crate) fn grid_ddl(&self, rows: &[usize]) -> Option<(String, String)> {
        let object = self.object.as_ref()?;
        if object.missing || self.design.is_some() || !matches!(object.page, Page::Properties(_)) {
            return None;
        }
        let Output::Finished(result) = &self.output else {
            return None;
        };
        let section = object.page_label();
        let query = object
            .spec
            .section_row_ddl(section, result.sets.first()?, rows)?;
        Some((format!("DDL · {} · {section}", object.spec.title), query))
    }

    pub(crate) fn displayed_ddl(&self) -> Option<&str> {
        let object = self.object.as_ref()?;
        let Output::Finished(result) = &self.output else {
            return None;
        };
        if object.missing
            || object.page_label() != "DDL"
            || result.truncated
            || result.cursor.is_some()
        {
            return None;
        }
        let [set] = result.sets.as_slice() else {
            return None;
        };
        let [row] = set.rows.as_slice() else {
            return None;
        };
        let [Some(ddl)] = row.as_slice() else {
            return None;
        };
        (!ddl.trim().is_empty()).then_some(ddl.as_str())
    }

    pub(crate) fn finish_more(&mut self, result: Result<QueryResult, String>) {
        use crate::ui_diagnostics::{self, Stage};

        let mut timing = ui_diagnostics::measure(Stage::Grid);
        let Some(o) = &mut self.object else { return };
        o.fetching = false;
        let Output::Finished(current) = &mut self.output else {
            return;
        };
        let mut batch = match result {
            Ok(result) => result,
            Err(error) => {
                o.paused = true;
                self.grid.failed(error, false);
                return;
            }
        };
        let set = &mut current.sets[0];
        if batch.truncated {
            current.truncated = true;
            current.notices.push_str(&batch.notices);
            o.paused = true;
            self.grid.failed(
                "Lote parcial. Restrinja a consulta para ver os dados restantes.".into(),
                false,
            );
            return;
        }
        if batch.sets.len() != 1
            || batch.sets[0].columns != set.columns
            || batch.sets[0].column_types != set.column_types
            || batch.grid.as_ref().and_then(|g| g.as_ref().ok())
                != current.grid.as_ref().and_then(|g| g.as_ref().ok())
        {
            o.paused = true;
            self.grid.failed(
                "A estrutura do resultado mudou. Atualize a aba Dados.".into(),
                false,
            );
            return;
        }
        timing.work(batch.sets[0].rows.len(), batch.budget.bytes());
        current.retain_more(&mut batch);
        let mut next = batch.sets.remove(0);
        o.take_batch(&mut next, o.next_offset);
        if batch.truncated {
            current.truncated = true;
            current.notices.push_str(&batch.notices);
            o.paused = true;
            o.more = true;
        }
        self.grid.append(&mut current.sets[0], next.rows);
    }

    pub(crate) fn properties(&self, spec: &ObjectSpec) -> Option<&ResultSet> {
        let o = self.object.as_ref().filter(|o| o.spec.same_object(spec))?;
        if let Some(summary) = &o.summary {
            return Some(summary);
        }
        if o.page_label() == "Geral"
            && let Output::Finished(result) = &self.output
        {
            return result.sets.first();
        }
        None
    }

    pub(crate) fn bind_object(&mut self, spec: Box<ObjectSpec>, reload: bool) {
        if self.object.is_some() && !self.dirty() {
            self.clear_object_script();
        }
        self.name.clone_from(&spec.title);
        self.object = Some(Box::new(ObjectState::new(spec)));
        if reload {
            self.reload_properties();
        } else {
            self.output = Output::Idle;
        }
    }

    pub(crate) fn reload_properties(&mut self) {
        if let Some(o) = &self.object
            && !o.missing
            && o.resume_section.is_none()
            && !o.data_page()
            && o.page != Page::Script
        {
            self.output = Output::Waiting {
                sql: o.query(),
                script: false,
            };
        }
    }

    pub(crate) fn sync_object(&mut self, catalog: &Catalog) {
        let Some(o) = &mut self.object else { return };
        // Preserve the original projection while edits are pending. The worker
        // checks the table and column identities again before applying any write.
        if self.grid.dirty() || self.design.is_some() {
            return;
        }
        let old = o.spec.path.clone();
        o.legacy_diagram = None;
        o.spec.resolve_index(catalog);
        o.missing = !o.spec.refresh(catalog);
        o.rebind = false;
        if o.missing {
            o.summary = None;
            self.output = Output::Error(
                "Objeto ausente no catálogo. Atualize a conexão ou confira suas permissões.".into(),
            );
            return;
        }
        self.name.clone_from(&o.spec.title);
        if let Some(label) = &o.resume_section {
            // Match by label, since section order may vary between server versions.
            // Only the visible tab will request its page. Never replay "Exibir todos".
            o.page = match o.requested(label) {
                Page::Properties(index) => {
                    o.detail = index;
                    Page::Properties(index)
                }
                Page::Data(_) => Page::Data(o.offset),
                page => page,
            };
            self.output = Output::Idle;
        } else if let Output::Waiting { sql, .. } = &mut self.output {
            *sql = o.query();
        } else if old != o.spec.path {
            o.summary = None;
            self.output = Output::Idle;
            if !self.dirty() {
                self.clear_object_script();
            }
        }
    }
}

impl App {
    pub(crate) fn open_object(
        &mut self,
        id: Id,
        spec: Box<ObjectSpec>,
        page: Option<&'static str>,
    ) {
        if let Some(tab) = self.tabs.iter().find(|tab| {
            tab.connection == Some(id)
                && tab
                    .object
                    .as_ref()
                    .is_some_and(|o| o.spec.same_object(&spec))
        }) {
            let tab_id = tab.id;
            let reload = tab.design.is_none()
                && !tab.running()
                && (page.is_some() || !matches!(tab.output, Output::Finished(_)));
            self.activate(Some(tab_id));
            if !reload {
                return;
            }
        } else {
            self.add_tab(
                spec.title.clone(),
                String::new(),
                Some(id),
                Some(Box::new(ObjectState::new(spec))),
            );
        }
        let object = self.tab().unwrap().object.as_ref().unwrap();
        self.load_page(page.map_or(object.page, |label| object.requested(label)));
    }

    fn load_page(&mut self, page: Page) {
        let Some(tab) = self.tab().filter(|t| !t.running()) else {
            return;
        };
        if tab.design.is_some() && !matches!(page, Page::Properties(_)) {
            self.notice =
                Some("Salve ou reverta as alterações antes de sair de Propriedades.".into());
            return;
        }
        if tab.grid.dirty() {
            self.notice = Some(
                "Salve ou reverta as alterações da grade antes de trocar de seção ou página."
                    .into(),
            );
            return;
        }
        let Some(id) = tab.connection else { return };
        if page == Page::Script
            && tab
                .object
                .as_ref()
                .is_some_and(|o| o.page == Page::Script && o.resume_section.is_none())
        {
            return;
        }
        if page == Page::Diagram
            && let Some(o) = &tab.object
            && o.spec.oracle_legacy()
            && self
                .connection(Some(id))
                .and_then(|c| c.live.as_ref())
                .is_some_and(|l| !l.catalog.loaded(&o.spec.scope(&l.catalog)))
        {
            let request = explorer::Action::Inspect {
                spec: o.spec.clone(),
                page: Some("Diagrama"),
            };
            self.object_action(&self.ctx.clone(), id, request);
            return;
        }
        if let Some(o) = &tab.object
            && o.resume_section.is_some()
            && let Some(conn) = self.connection(Some(id))
            && o.awaiting_catalog(conn)
        {
            self.refresh(id);
            return;
        }
        if !self.connect(id) {
            return;
        }
        let tab = self.tab_mut().unwrap();
        let o = tab.object.as_mut().unwrap();
        if o.missing {
            self.refresh(id);
            return;
        }
        o.resume_section = None;
        o.page = page;
        match page {
            Page::Properties(index) => o.detail = index,
            Page::Data(offset) => o.offset = offset,
            Page::All => o.offset = 0,
            Page::Diagram => {}
            Page::Script => {
                tab.output = Output::Idle;
                if tab.original.is_empty() {
                    self.load_object_script();
                }
                self.schedule_workspace();
                return;
            }
        }
        tab.retrying = false;
        // poll() dispatches this once, even when another tab is still running.
        tab.output = Output::Waiting {
            sql: o.query(),
            script: false,
        };
        self.ctx.request_repaint();
    }

    pub(crate) fn reload_object(&mut self) {
        if let Some(o) = self.tab().and_then(|t| t.object.as_ref()) {
            if o.page == Page::Script && o.resume_section.is_none() {
                self.load_object_script();
            } else {
                self.load_page(o.page);
            }
        }
    }

    fn load_more(&mut self, connection: Id) {
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == connection)
            .and_then(|c| c.live.as_mut())
            .filter(|l| !l.busy())
        else {
            return;
        };
        let Some(tab) = self.tabs.iter_mut().find(|t| Some(t.id) == self.active) else {
            return;
        };
        let Some(o) = &mut tab.object else { return };
        match live.session.send_scoped(
            &live.info.context,
            Command::TableData(o.batch_query(o.next_offset)),
            None,
        ) {
            Ok(()) => {
                o.fetching = true;
                live.running = Some(tab.id);
            }
            Err(error) => tab.finish_more(Err(error)),
        }
    }

    pub(crate) fn object_workspace(&mut self, ui: &mut Ui) {
        let tab = self.tab().unwrap();
        let id = tab.id;
        let connection = tab.connection.unwrap();
        let conn = self
            .connections
            .iter()
            .find(|c| c.id == connection)
            .unwrap();
        let profile = &conn.profile;
        let read_only = profile.read_only;
        let catalog = conn.live.as_ref().map(|l| &l.catalog);
        let path = format!(
            "{}  /  {}  /  {}",
            profile.name,
            profile.database,
            tab.object.as_ref().unwrap().spec.path
        );
        let object = tab.object.as_ref().unwrap();
        if let Some(section) = &object.resume_section {
            if !object.awaiting_catalog(conn) {
                self.load_page(object.page);
                return;
            }
            let loading =
                conn.connecting.is_some() || conn.live.as_ref().is_some_and(|l| l.loading);
            let online = conn.live.is_some();
            let retry = egui::Frame::NONE.inner_margin(14.).show(ui, |ui| {
                ui.label(RichText::new(section).font(bold(14.)));
                ui.label(&path);
                ui.add_space(8.);
                if loading {
                    ui.horizontal(|ui| {
                        ui::busy(ui);
                        ui.label("Carregando catálogo…");
                    });
                    return false;
                }
                let (icon, label) = if online {
                    if let Output::Error(message) = &tab.output {
                        ui.colored_label(palette(ui).danger, message);
                    }
                    (Icon::RefreshCw, "Atualizar catálogo")
                } else {
                    (Icon::Plug, "Reconectar")
                };
                action(ui, icon, label, Kind::Plain)
                    .on_hover_text(
                        shortcuts::bindings(ui.ctx()).tooltip(shortcuts::Action::Refresh, label),
                    )
                    .clicked()
            });
            if retry.inner {
                self.refresh(connection);
            }
            if self
                .tab()
                .is_some_and(|tab| tab.object_script_page() && !tab.original.is_empty())
            {
                self.script_workspace(ui);
            }
            return;
        }
        if let Some(cat) = catalog
            && !cat.loaded(&database::CatalogScope::Names)
            && matches!(object.spec.target(cat), Some(explorer::Target::Schema(_)))
            && !matches!(object.page_label(), "Geral" | "DDL")
        {
            self.editor_metadata(connection, sql_editor::CatalogRequest::Objects);
        }
        let command = ui
            .push_id(("object", id), |ui| {
                ui.set_width(ui.available_width());
                let live = self
                    .connections
                    .iter()
                    .find(|c| c.id == connection)
                    .and_then(|c| c.live.as_ref());
                let tab = self.tabs.iter_mut().find(|tab| tab.id == id).unwrap();
                let (mut body, task) = tab.object_layout(ui, &path, live);
                if tab.object_script_page() {
                    self.object_script_workspace(&mut body);
                    task
                } else {
                    tab.show_object(&mut body, &path, live, task, read_only)
                }
            })
            .inner;
        match command {
            Some(Task::Load(page)) => self.load_page(page),
            Some(Task::Reload) => self.reload_object(),
            Some(Task::More) => self.load_more(connection),
            Some(Task::Cancel) => self.cancel(),
            Some(Task::Menu(explorer::Action::Refresh)) => self.reload_object(),
            Some(Task::Menu(cmd)) => self.object_action(ui.ctx(), connection, cmd),
            Some(Task::Relation(oid)) => self.open_relation(connection, oid),
            Some(Task::Metadata(scope)) => self.request_scope(connection, scope),
            Some(Task::SectionQuery(sql)) => {
                self.new_tab(None, sql, Some(connection));
            }
            None => {}
        }
    }
}

enum Task {
    Metadata(database::CatalogScope),
    Load(Page),
    Reload,
    More,
    Cancel,
    SectionQuery(String),
    Menu(explorer::Action),
    Relation(u32),
}

impl Tab {
    fn object_layout(
        &mut self,
        ui: &mut Ui,
        path: &str,
        live: Option<&Live>,
    ) -> (Ui, Option<Task>) {
        let p = palette(ui);
        let busy = self.running();
        let catalog = live.map(|l| &l.catalog);
        let script_available = live.is_some() || self.displayed_ddl().is_some();
        let o = self.object.as_mut().unwrap();
        let mut task = None;
        let header_height = 36.;
        let header = Rect::from_min_size(
            ui.next_widget_position(),
            vec2(ui.available_width(), header_height),
        );
        bar(ui, header_height, 6., p.surface, |ui| {
            let has_script = o.spec.has_script() && !o.spec.inline_script();
            let has_server_tools = o.data_page()
                && matches!(&self.output, Output::Finished(result)
                    if result.sets.first().is_some_and(|set| !set.columns.is_empty()));
            let full_width = if has_script { 535. } else { 395. };
            let narrow =
                ui.available_width() < full_width + if has_server_tools { 185. } else { 0. };
            for (page, icon, title) in [
                (Page::Properties(o.detail), Icon::ListTree, "Propriedades"),
                (Page::Data(o.offset), Icon::Table2, "Dados"),
                (Page::Diagram, Icon::Network, "Diagrama"),
            ] {
                if matches!(page, Page::Data(_)) && o.spec.data.is_none()
                    || page == Page::Diagram && o.spec.diagram.is_none()
                {
                    continue;
                }
                let selected = page == o.page
                    || (o.page == Page::All && matches!(page, Page::Data(_)))
                    || (o.page == Page::Script && matches!(page, Page::Properties(_)));
                if action(
                    ui,
                    icon,
                    if narrow && !selected { "" } else { title },
                    if selected {
                        Kind::Selected
                    } else {
                        Kind::Plain
                    },
                )
                .on_hover_text(title)
                .clicked()
                    && !selected
                    && !busy
                {
                    task = Some(Task::Load(page));
                }
            }
            if has_script && !o.spec.inline_script() {
                let reading = live.is_some_and(|live| live.reading_object_script(&o.spec));
                let enabled = script_available && !o.missing && !reading;
                let label = if reading {
                    "Abrindo…"
                } else {
                    "Abrir script"
                };
                let open = ui
                    .add_enabled_ui(enabled, |ui| action(ui, Icon::FileCode, label, Kind::Plain))
                    .inner;
                open.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
                if open
                    .on_hover_text("Abrir a definição do objeto no editor de scripts")
                    .clicked()
                {
                    task = Some(Task::Menu(explorer::Action::OpenScript(o.spec.clone())));
                }
            }
            if has_server_tools {
                o.server.toggle(ui, narrow);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let object_catalog = catalog.filter(|_| !o.missing);
                if let Some(catalog) = object_catalog {
                    ui.menu_button(theme::icon(Icon::Ellipsis, 16., p.muted), |ui| {
                        if let Some(cmd) = o.spec.show_menu(ui, catalog) {
                            task = Some(Task::Menu(cmd));
                        }
                    })
                    .response
                    .on_hover_text("Ações do objeto");
                }
                if self.saving == Some(Saving::Sent) {
                    ui::busy(ui);
                } else if busy {
                    if tool(
                        ui,
                        Icon::Square,
                        &shortcuts::bindings(ui.ctx())
                            .tooltip(shortcuts::Action::Cancel, "Cancelar"),
                    ) {
                        task = Some(Task::Cancel);
                    }
                } else if tool(
                    ui,
                    Icon::RefreshCw,
                    &shortcuts::bindings(ui.ctx())
                        .tooltip(shortcuts::Action::Refresh, "Atualizar seção"),
                ) {
                    task = Some(Task::Reload);
                }
                if o.page != Page::Script
                    && tool(
                        ui,
                        Icon::SquareTerminal,
                        "Abrir consulta desta seção no editor SQL",
                    )
                {
                    let sql = match o.page {
                        Page::Data(offset) => o.data_sql(Some((BATCH, offset))),
                        Page::Properties(index) => o.spec.sections[index].1.clone(),
                        Page::Diagram | Page::All => o.query(),
                        Page::Script => unreachable!(),
                    };
                    task = Some(Task::SectionQuery(sql));
                }
                if let Some(catalog) = object_catalog
                    && !busy
                    && self.design.is_none()
                    && !self.grid.dirty()
                    && let Some(cmd) = edit_tools(ui, &o.spec, catalog)
                {
                    task = Some(Task::Menu(cmd));
                }
                if ui.available_width() > 120. {
                    ui::spacer(ui);
                    ui.add(
                        egui::Label::new(RichText::new(path).size(12.).color(p.muted)).truncate(),
                    )
                    .on_hover_text(path);
                }
            });
        });
        ui::hline(ui, header.translate(vec2(0., -0.5)));
        if matches!(o.page, Page::Properties(_)) && o.spec.summary.is_some() {
            summary(ui, o.summary.as_ref());
        }
        if o.page_label() == "Impacto" && o.spec.engine() == database::Engine::SqlServer {
            ui.small("Dependências diretas registradas no banco atual e chaves estrangeiras visíveis para esta conta.");
        } else if o.page_label() == "Impacto" && o.spec.engine() == database::Engine::MySql {
            ui.small("Views e chaves estrangeiras com referência direta visível para esta conta.");
        } else if o.page_label() == "Impacto" {
            ui.small("Dependentes visíveis até 5 níveis, no máximo 500 vínculos. SQL dinâmico, referências externas ou sem permissão podem faltar. Confira antes de alterar ou excluir.");
        }
        let mut area = ui.available_rect_before_wrap();
        ui.allocate_space(area.size());
        if matches!(o.page, Page::Properties(_) | Page::Script)
            && (o.spec.sections.len() > 1 || o.spec.inline_script())
        {
            let width = if area.width() > 570. { 172. } else { 40. };
            let sidebar = area.with_max_x(area.left() + width);
            let mut child = ui.new_child(UiBuilder::new().max_rect(sidebar));
            child.set_clip_rect(sidebar.intersect(ui.clip_rect()));
            let labels = o
                .spec
                .sections
                .iter()
                .map(|s| s.0)
                .chain(o.spec.inline_script().then_some("Script"))
                .chain(o.spec.is_database().then_some("Sessões"));
            let selected = if o.page == Page::Script {
                o.spec.sections.len()
            } else {
                o.detail
            };
            if let Some(index) = section_nav(&mut child, labels, selected) {
                if index == o.spec.sections.len() {
                    if o.spec.inline_script() && !busy {
                        task = Some(Task::Load(Page::Script));
                    } else if o.spec.is_database() {
                        task = Some(Task::Menu(explorer::Action::Sessions(None)));
                    }
                } else if !busy {
                    task = Some(Task::Load(Page::Properties(index)));
                }
            }
            area.min.x += width;
        }
        let mut body = ui.new_child(UiBuilder::new().max_rect(area));
        body.set_clip_rect(area.intersect(ui.clip_rect()));
        (body, task)
    }

    fn show_object(
        &mut self,
        ui: &mut Ui,
        path: &str,
        live: Option<&Live>,
        mut task: Option<Task>,
        read_only: bool,
    ) -> Option<Task> {
        let p = palette(ui);
        let busy = self.running();
        let catalog = live.map(|l| &l.catalog);
        let o = self.object.as_mut().unwrap();
        match &mut self.output {
            Output::Waiting { .. } | Output::Running(_) => {
                bar(ui, 38., 12., p.surface, |ui| {
                    ui::busy(ui);
                    ui.colored_label(
                        p.muted,
                        if matches!(self.output, Output::Waiting { .. }) {
                            "Aguardando a conexão…"
                        } else {
                            "Carregando…"
                        },
                    );
                });
            }
            Output::Idle | Output::Error(_) => {
                egui::Frame::NONE.inner_margin(14.).show(ui, |ui| {
                    if let Output::Error(err) = &self.output {
                        if o.data_page() && o.server.active() && ui.button("Limpar consulta do servidor e recarregar").clicked(){o.server=Default::default();task=Some(Task::Load(Page::Data(0)));}
                        ui.colored_label(p.danger, err);
                        if o.spec.engine() == database::Engine::Oracle && o.page_label() == "DDL" {
                            if err.contains("ORA-39212") || err.contains("ORA-31605") {
                                ui.label("O servidor não conseguiu gerar o DDL. Peça ao administrador para verificar os estilos XSL do DBMS_METADATA.");
                            }
                            if let Some(index) = o.spec.sections.iter().position(|(name, _)| *name == "Fonte")
                                && action(ui, Icon::FileCode, "Ver código-fonte", Kind::Plain).clicked()
                            {
                                task = Some(Task::Load(Page::Properties(index)));
                            }
                        }
                    }
                    ui.add_space(8.);
                    if action(ui, Icon::RefreshCw, "Atualizar", Kind::Plain).clicked() {
                        task = Some(Task::Load(o.page));
                    }
                });
            }
            Output::Finished(result) => {
                let set = &mut result.sets[0];
                if o.data_page()
                    && let Some(next) = o.server.controls(
                        ui,
                        &o.spec,
                        set,
                        !busy && !self.grid.dirty() && !o.fetching,
                    )
                {
                    task = Some(next);
                }
                if result.truncated {
                    ui.colored_label(
                        p.warning,
                        "Resultado parcial. Confira o limite da grade ou o estado da leitura.",
                    );
                }
                if o.page == Page::Diagram {
                    let set = if o.spec.oracle_legacy()
                        && let Some(catalog) = catalog
                    {
                        if o.legacy_diagram.is_none()
                            && let Some(scope) = diagram::legacy_scope(set, catalog)
                        {
                            ui.weak("O diagrama precisa dos metadados das tabelas relacionadas.");
                            return task.or(Some(Task::Metadata(scope)));
                        }
                        o.legacy_diagram.get_or_insert_with(|| {
                            diagram::legacy_rows(set, catalog, o.spec.diagram.unwrap())
                        })
                    } else {
                        set
                    };
                    if let Some(oid) = o.diagram.show(ui, set) {
                        task = Some(Task::Relation(oid));
                    }
                    if std::mem::take(&mut o.diagram.reload) {
                        task = Some(Task::Reload);
                    }
                } else {
                    let ddl = (o.page_label() == "DDL")
                        .then(|| set.rows.first()?.first()?.as_deref())
                        .flatten();
                    let header_height = 32.;
                    let header = Rect::from_min_size(
                        ui.next_widget_position(),
                        vec2(ui.available_width(), header_height),
                    );
                    bar(ui, header_height, 9., p.subtle, |ui| {
                        let n = set.rows.len();
                        if o.page == Page::All {
                            if self.fetch.is_some() {
                                ui::busy(ui);
                            }
                            ui.label(format!("{n} linhas carregadas"));
                        } else if let Page::Data(offset) = o.page {
                            let prev = ui
                                .add_enabled_ui(offset > 0 && !busy, |ui| {
                                    tool(ui, Icon::ChevronLeft, "Página anterior")
                                })
                                .inner;
                            if prev {
                                task = Some(Task::Load(Page::Data(offset.saturating_sub(BATCH))));
                            }
                            ui.label(if n == 0 {
                                "0 linhas".into()
                            } else {
                                format!("{} – {}", offset + 1, offset + n)
                            });
                            let next = ui
                                .add_enabled_ui(o.more && !busy, |ui| {
                                    tool(
                                        ui,
                                        Icon::ChevronRight,
                                        &shortcuts::bindings(ui.ctx()).tooltip(
                                            shortcuts::Action::FetchNext,
                                            "Próxima página",
                                        ),
                                    ) || crate::workspace::paging_key(
                                        ui,
                                        shortcuts::Action::FetchNext,
                                    )
                                })
                                .inner;
                            if next {
                                task = Some(Task::Load(Page::Data(o.next_offset)));
                            }
                            if o.fetching {
                                ui::busy(ui);
                            } else if (o.more || offset > 0) && !busy {
                                ui::spacer(ui);
                                if crate::workspace::show_all_button(ui) {
                                    task = Some(Task::Load(Page::All));
                                }
                            }
                        } else {
                            ui.label(RichText::new(o.page_label()).font(bold(13.)));
                            if ddl.is_none() {
                                ui.colored_label(
                                    p.muted,
                                    if n == 1 {
                                        "1 item".into()
                                    } else {
                                        format!("{n} itens")
                                    },
                                );
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if let Some(catalog) = catalog
                                && !o.missing
                                && !o.data_page()
                                && self.design.is_none()
                            {
                                if let Some(design) = o.spec.section_design(catalog, o.page_label())
                                {
                                    let label = format!("Criar {}", design.title.to_lowercase());
                                    if action(
                                        ui,
                                        Icon::Plus,
                                        if ui.available_width() > 170. {
                                            &label
                                        } else {
                                            ""
                                        },
                                        Kind::Plain,
                                    )
                                    .on_hover_text(&label)
                                    .clicked()
                                    {
                                        task = Some(Task::Menu(explorer::Action::Design(
                                            Box::new(design),
                                        )));
                                    }
                                }
                                let item = self
                                    .grid
                                    .selected_row()
                                    .and_then(|idx| set.rows.get(idx))
                                    .and_then(|row| row.first())
                                    .and_then(Option::as_deref);
                                if let Some(name) = item
                                    && ui.available_width() > 55.
                                    && (o.spec.diagram.is_some()
                                        || o.page_label() == "Procedimentos")
                                    && matches!(
                                        o.page_label(),
                                        "Colunas"
                                            | "Índices"
                                            | "Restrições"
                                            | "Procedimentos"
                                            | "Chaves estrangeiras"
                                            | "Triggers"
                                            | "Políticas"
                                            | "Regras"
                                    )
                                {
                                    ui.menu_button(
                                        theme::icon(Icon::Ellipsis, 16., p.muted),
                                        |ui| {
                                            if let Some(spec) =
                                                o.spec.selected_item(catalog, o.page_label(), name)
                                            {
                                                ui.strong(name);
                                                if let Some(action) = spec.show_menu(ui, catalog) {
                                                    task = Some(Task::Menu(action));
                                                }
                                            } else {
                                                ui.label(
                                                    "Atualize o catálogo para acessar as ações.",
                                                );
                                            }
                                        },
                                    )
                                    .response
                                    .on_hover_text(format!("Ações de {name}"));
                                }
                                if let Some(name) = item
                                    && let Some(spec) =
                                        o.spec.selected_item(catalog, o.page_label(), name)
                                    && let Some(cmd) = edit_tools(ui, &spec, catalog)
                                {
                                    task = Some(Task::Menu(cmd));
                                }
                            }
                            if let Some(sql) = ddl
                                && tool(ui, Icon::Copy, "Copiar DDL")
                            {
                                ui.ctx().copy_text(sql.to_owned());
                            }
                            if ui.available_width() > 90. {
                                ui.label(
                                    RichText::new(milliseconds(result.elapsed))
                                        .size(12.)
                                        .color(p.muted),
                                );
                            }
                        });
                    });
                    ui::hline(ui, header.translate(vec2(0., -0.5)));
                    if let Some(sql) = ddl {
                        ui.push_id(o.page, |ui| {
                            ScrollArea::both().auto_shrink([false; 2]).show(ui, |ui| {
                                egui::Frame::NONE.inner_margin(12.).show(ui, |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(sql).font(theme::script_font()),
                                        )
                                        .extend()
                                        .selectable(true),
                                    );
                                });
                            });
                        });
                    } else {
                        ui.push_id(o.page, |ui| {
                            if o.data_page() {
                                let locked = read_only.then(|| Err(admin::READ_ONLY.into()));
                                self.grid.interactive(
                                    ui,
                                    set,
                                    locked.as_ref().or(result.grid.as_ref()),
                                    self.saving.is_some(),
                                    path,
                                    None,
                                );
                                if o.more
                                    && ui.ctx().memory(|m| m.top_modal_layer().is_none())
                                    && !o.paused
                                    && !busy
                                    && !o.missing
                                    && self.grid.near_end()
                                    && task.is_none()
                                {
                                    task = Some(Task::More);
                                }
                            } else if let Some(catalog) = catalog
                                && !o.missing
                                && self.design.is_none()
                            {
                                let row_action = |row: usize, key| {
                                    let Some(spec) = set
                                        .rows
                                        .get(row)
                                        .and_then(|r| r.first())
                                        .and_then(Option::as_deref)
                                        .and_then(|name| {
                                            o.spec.selected_item(catalog, o.page_label(), name)
                                        })
                                    else {
                                        return false;
                                    };
                                    let cmd = match key {
                                        data_grid::RowAction::Rename => spec.change(catalog, true),
                                        data_grid::RowAction::Delete => spec.change(catalog, false),
                                        _ if o.spec.diagram.is_some()
                                            && crate::designer::editor::editable(
                                                &spec, catalog,
                                            ) =>
                                        {
                                            Some(explorer::Action::Edit(spec))
                                        }
                                        _ => Some(explorer::Action::Inspect { spec, page: None }),
                                    };
                                    if let Some(cmd) = cmd {
                                        task = Some(Task::Menu(cmd));
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if o.spec.section_has_row_ddl(o.page_label()) {
                                    self.grid.show_object_rows(ui, set, row_action);
                                } else {
                                    self.grid.show_rows(ui, set, row_action);
                                }
                            } else {
                                self.grid.show(ui, set);
                            }
                        });
                    }
                }
            }
        }

        task
    }
}

fn summary(ui: &mut Ui, set: Option<&ResultSet>) {
    let p = palette(ui);
    let cols = if ui.available_width() < 430. { 2 } else { 4 };
    let height = 10. + 41. * (8 / cols) as f32;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui::hline(ui, rect.translate(vec2(0., -0.5)));
    let Some(set) = set else {
        return;
    };
    let width = (rect.width() - 12.) / cols as f32;
    for (i, (label, value)) in set.columns.iter().zip(&set.rows[0]).enumerate() {
        let at = rect.min
            + vec2(
                12. + width * (i % cols) as f32,
                6. + 41. * (i / cols) as f32,
            );
        let field = Rect::from_min_size(at, vec2(width - 15., 40.));
        let value = value.as_deref().filter(|v| !v.is_empty()).unwrap_or("—");
        let resp = ui.interact(field, ui.make_persistent_id(("summary", i)), Sense::click());
        let painter = ui.painter().with_clip_rect(field);
        painter.text(
            at,
            egui::Align2::LEFT_TOP,
            label,
            FontId::proportional(12.),
            p.muted,
        );
        let color = if resp.hovered() { p.accent } else { p.text };
        let mut job = egui::text::LayoutJob::simple_singleline(value.into(), bold(13.), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(field.width());
        let galley = painter.layout_job(job);
        painter.galley(at + vec2(0., 16.), galley, color);
        if resp
            .on_hover_text(format!("{label}  ·  {value}\nClique para copiar"))
            .clicked()
        {
            ui.ctx().copy_text(value.to_owned());
        }
    }
}

fn edit_tools(ui: &mut Ui, spec: &ObjectSpec, catalog: &Catalog) -> Option<explorer::Action> {
    if spec.can_drop
        && tool(ui, Icon::Trash2, &format!("Excluir {}", spec.title))
        && let Some(drop) = spec.change(catalog, false)
    {
        return Some(drop);
    }
    if crate::designer::editor::editable(spec, catalog)
        && tool(ui, Icon::Pencil, &format!("Editar {}", spec.title))
    {
        return Some(explorer::Action::Edit(Box::new(spec.clone())));
    }
    None
}

pub(crate) fn section_nav<'a>(
    ui: &mut Ui,
    labels: impl Iterator<Item = &'a str>,
    active_index: usize,
) -> Option<usize> {
    let p = palette(ui);
    let rect = ui.available_rect_before_wrap();
    ui.painter().rect_filled(rect, 0, p.subtle);
    let border_inset = vec2(0.5, 0.);
    ui::rule(
        ui,
        rect.right_top() - border_inset,
        rect.right_bottom() - border_inset,
    );
    let mut selected = None;
    ScrollArea::vertical()
        .auto_shrink([false; 2])
        .show(ui, |ui| {
            ui.add_space(5.);
            for (index, label) in labels.enumerate() {
                let (r, resp) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 27.), Sense::click());
                let active = index == active_index;
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                let icon = match label {
                    "Colunas" | "Atributos" => Icon::Columns2,
                    "Restrições" => Icon::Shield,
                    "Chaves estrangeiras" => Icon::KeyRound,
                    "Índices" => Icon::ListOrdered,
                    "Dependências" => Icon::Network,
                    "Referências" => Icon::Link2,
                    "Partições" => Icon::Layers,
                    "Triggers" => Icon::Zap,
                    "Regras" => Icon::List,
                    "Políticas" | "Permissões" => Icon::Lock,
                    "Estatísticas" => Icon::ChartColumn,
                    "Sessões" => Icon::Activity,
                    "DDL" => Icon::FileCode,
                    "Script" => Icon::CodeXml,
                    "Parâmetros" => Icon::Braces,
                    "Tabelas" | "Objetos" => Icon::Table2,
                    "Geral" => Icon::Info,
                    _ => Icon::Folder,
                };
                if active || resp.hovered() {
                    ui.painter().rect_filled(
                        r.shrink2(vec2(5., 1.)),
                        4,
                        if active { p.tint } else { p.hover },
                    );
                }
                glyph(
                    ui,
                    r.left_center() + vec2(20., 0.),
                    icon,
                    14.,
                    if active { p.accent } else { p.muted },
                );
                if r.width() > 60. {
                    ui::text(
                        ui,
                        r.left_center() + vec2(34., 0.),
                        label,
                        if active {
                            bold(13.)
                        } else {
                            FontId::proportional(13.)
                        },
                        if active { p.accent } else { p.text },
                    );
                }
                if resp.on_hover_text(label).clicked() && !active {
                    selected = Some(index);
                }
            }
        });
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{DbObject, ObjectKind, Profile, Schema};

    pub(super) fn tables() -> Catalog {
        let mut catalog = Catalog::default();
        for (oid, schema) in [(10, "vendas"), (11, "financeiro")] {
            let table = DbObject {
                oid,
                name: "itens".into(),
                kind: ObjectKind::Table,
                columns: vec![],
                table_options: None,
                sections: Default::default(),
                size: None,
                routine_name: None,
                return_type: None,
                routine_args: None,
                is_domain: false,
                ordered_set: false,
            };
            catalog.schemas.push(Schema {
                name: schema.into(),
                objects: vec![table],
            });
        }
        catalog
    }

    #[test]
    fn legacy_bookmark_resolves_the_original_owner_even_with_an_identical_oid() {
        let mut catalog = tables();
        let spec = ObjectSpec::relation(&catalog, 10).unwrap();
        let mut bookmark = serde_json::to_value(spec.identity()).unwrap();
        bookmark.as_object_mut().unwrap().remove("group");
        let restored = ObjectSpec::offline(
            serde_json::from_value(bookmark).unwrap(),
            &Profile::default(),
        );
        assert!(restored.target(&catalog).is_some());
        catalog.schemas.remove(0);
        catalog.schemas[0].objects[0].oid = 10;
        assert!(restored.target(&catalog).is_none());
    }

    #[test]
    fn offline_script_uses_only_a_complete_ddl_from_the_selected_section() {
        let mut app = App::new(&egui::Context::default(), Ok(settings::Settings::default()));
        let mut object = ObjectState::new(ObjectSpec::relation(&tables(), 10).unwrap());
        object.page = object.requested("DDL");
        app.add_tab("itens".into(), String::new(), None, Some(Box::new(object)));
        let tab = app.tab_mut().unwrap();
        let ddl = "CREATE TABLE vendas.itens (id integer);";
        tab.output = Output::Finished(QueryResult {
            sets: vec![ResultSet {
                columns: vec!["DDL".into()],
                rows: vec![vec![Some(ddl.into())]],
                ..Default::default()
            }],
            ..Default::default()
        });
        assert_eq!(tab.displayed_ddl(), Some(ddl));
        let Output::Finished(result) = &mut tab.output else {
            unreachable!()
        };
        result.truncated = true;
        assert!(tab.displayed_ddl().is_none());
        let Output::Finished(result) = &mut tab.output else {
            unreachable!()
        };
        result.truncated = false;
        let object = tab.object.as_mut().unwrap();
        object.page = object.requested("Geral");
        assert!(tab.displayed_ddl().is_none());
    }

    #[test]
    fn object_property_dividers_are_visible_in_both_themes_and_sidebar_widths() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(settings::Settings::default()));
        let object = ObjectState::new(ObjectSpec::relation(&tables(), 10).unwrap());
        app.add_tab("itens".into(), String::new(), None, Some(Box::new(object)));
        let tab = app.tab_mut().unwrap();
        tab.output = Output::Finished(QueryResult {
            sets: vec![ResultSet {
                columns: vec!["Propriedade".into(), "Valor".into()],
                rows: vec![vec![Some("Nome".into()), Some("itens".into())]],
                ..Default::default()
            }],
            ..Default::default()
        });
        for dark in [false, true] {
            theme::apply(&ctx, dark);
            for (width, sidebar_width, summary_bottom) in
                [(400., 40., 210.), (540., 40., 128.), (900., 172., 128.)]
            {
                let frame = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 520.))),
                        ..Default::default()
                    },
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        let path = "vendas / itens";
                        let (mut body, task) = tab.object_layout(ui, path, None);
                        tab.show_object(&mut body, path, None, task, false);
                    },
                );
                assert!(frame.shapes.iter().any(|painted| matches!(
                    &painted.shape,
                    egui::Shape::Rect(rect)
                        if rect.rect.height() == 36.
                            && rect.rect.width() == width
                            && rect.fill == theme::Palette::new(dark).surface
                )));
                let lines: Vec<_> = frame
                    .shapes
                    .iter()
                    .filter_map(|painted| match &painted.shape {
                        egui::Shape::LineSegment { points, stroke }
                            if stroke.color == theme::Palette::new(dark).line
                                && stroke.width == 1.
                                && painted.clip_rect.contains(points[0].lerp(points[1], 0.5)) =>
                        {
                            Some(*points)
                        }
                        _ => None,
                    })
                    .collect();
                frame.drop_without_applying_deltas();
                assert!(lines.iter().any(|[a, b]| a.x == b.x
                    && (b.y - a.y) > 300.
                    && (a.x - sidebar_width).abs() < 2.));
                assert!(lines.iter().any(|[a, b]| a.y == b.y
                    && (a.y - 35.5).abs() < 1.
                    && (b.x - a.x - width).abs() < 1.));
                assert!(lines.iter().any(|[a, b]| a.y == b.y
                    && (a.y - (summary_bottom - 0.5)).abs() < 0.1
                    && (b.x - a.x - width).abs() < 1.));
                assert!(lines.iter().any(|[a, b]| a.y == b.y
                    && (b.x - a.x) > width - sidebar_width - 5.
                    && (a.x - sidebar_width).abs() < 2.));
            }
        }
    }

    #[test]
    fn oracle_failed_refresh_never_dispatches_a_waiting_inspector_by_stale_name() {
        let mut catalog = tables();
        catalog.schemas.truncate(1);
        catalog.engine = database::Engine::Oracle;
        let profile = Profile {
            engine: catalog.engine,
            ..Default::default()
        };
        let mut app = App::new(
            &egui::Context::default(),
            Ok(settings::Settings {
                profiles: vec![profile],
                ..Default::default()
            }),
        );
        let spec = ObjectSpec::relation(&catalog, 10).unwrap();
        // This fixture has no password for a second login and rejects any
        // SQL dispatched to the editor. The original catalog remains usable.
        app.connections[0].connecting = Some(crate::provider::Session::with_catalog(catalog));
        app.poll();
        app.refresh(0);
        app.open_object(0, spec, Some("Dados"));
        assert!(matches!(app.tab().unwrap().output, Output::Waiting { .. }));
        app.poll();
        assert!(matches!(&app.tab().unwrap().output, Output::Error(e) if e.contains("identidade")));
        let live = app.connections[0].live.as_ref().unwrap();
        assert!(live.catalog_failed() && !live.busy());
        assert!(ObjectSpec::relation(&live.catalog, 10).is_some());
    }

    #[test]
    fn restored_inspector_waits_for_catalog_and_visibility_then_requests_a_limited_page() {
        let ctx = egui::Context::default();
        let profile = Profile::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![profile.clone()],
                ..Default::default()
            }),
        );
        let mut catalog = tables();
        catalog.schemas.truncate(1);
        let mut state = ObjectState::new(ObjectSpec::relation(&catalog, 10).unwrap());
        state.page = Page::All;
        state.spec.data = Some("SELECT 'stale projection'".into());
        let encoded = serde_json::to_string(&state.bookmark()).unwrap();
        assert!(!encoded.contains("SELECT"));
        let bookmark = serde_json::from_str(&encoded).unwrap();
        let restored = ObjectState::restore(bookmark, &profile);
        assert_eq!(restored.bookmark(), state.bookmark());
        assert!(restored.spec.sections.is_empty() && restored.spec.data.is_none());
        app.add_tab("itens".into(), String::new(), Some(0), Some(restored));
        let inspector = app.active;
        let frame = |app: &mut App| {
            ctx.run_ui(egui::RawInput::default(), |ui| app.shell(ui))
                .drop_without_applying_deltas();
        };
        frame(&mut app);
        assert!(app.dialog.is_none() && matches!(app.tabs[0].output, Output::Idle));
        app.reload_object();
        assert!(matches!(app.dialog, Some(Dialog::Login(_))));
        app.dialog = None;
        app.activate(None);
        catalog.schemas[0].objects[0].name = "produto".into();
        app.connections[0].connecting =
            Some(crate::provider::Session::with_catalog(catalog.clone()));
        app.poll();
        frame(&mut app);
        assert_eq!(app.tabs[0].name, "produto");
        assert!(matches!(app.tabs[0].output, Output::Idle));
        app.new_tab(None, String::new(), None);
        app.connections[0].start_names_read_for_test(&ctx);
        app.step_tabs(1, 0);
        assert_eq!(app.active, inspector);
        assert!(app.connections[0].live.as_ref().unwrap().loading);
        frame(&mut app);
        assert!(matches!(
            &app.tabs[0].output, Output::Waiting { sql, .. }
            if sql == "SELECT *\nFROM \"vendas\".\"produto\"\nLIMIT 201 OFFSET 0;"
        ));
        app.open_object(0, ObjectSpec::relation(&catalog, 10).unwrap(), None);
        assert_eq!(app.tabs.len(), 2);
        app.cancel();
        frame(&mut app);
        assert!(matches!(app.tabs[0].output, Output::Idle));
        assert!(app.history.is_empty());
    }

    #[test]
    fn restored_sections_reject_replacement_and_preserve_legacy_pagination() {
        let mut catalog = tables();
        catalog.engine = database::Engine::Oracle;
        catalog.oracle_legacy = true;
        let profile = Profile {
            engine: catalog.engine,
            oracle_legacy: true,
            ..Default::default()
        };
        let mut app = App::new(&egui::Context::default(), Ok(settings::Settings::default()));
        let mut state = ObjectState::new(ObjectSpec::relation(&catalog, 10).unwrap());
        for page in [state.requested("Colunas"), Page::Data(200), Page::Diagram] {
            state.page = page;
            let restored = ObjectState::restore(state.bookmark(), &profile);
            app.add_tab("itens".into(), String::new(), Some(0), Some(restored));
            let tab = app.tab_mut().unwrap();
            catalog.schemas[0].objects[0].oid = 99;
            tab.sync_object(&catalog);
            assert!(matches!(tab.output, Output::Error(_)));
            assert_eq!(tab.object.as_ref().unwrap().bookmark(), state.bookmark());
            catalog.schemas[0].objects[0].oid = 10;
            tab.sync_object(&catalog);
            let object = tab.object.as_ref().unwrap();
            assert!(matches!(tab.output, Output::Idle));
            assert_eq!(object.page, page);
            assert_eq!(object.query(), state.query());
        }
    }

    #[test]
    fn row_commands_use_the_selected_object_and_not_its_parent() {
        let mut catalog = tables();
        catalog.schemas[0].objects[0]
            .columns
            .push(database::Column {
                name: "valor bruto".into(),
                data_type: "numeric".into(),
                details: Default::default(),
                nullable: true,
                primary_key: false,
            });
        let spec = ObjectSpec::relation(&catalog, 10).unwrap();
        let column = spec
            .selected_item(&catalog, "Colunas", "valor bruto")
            .unwrap();
        let Some(explorer::Action::Change(change)) = column.change(&catalog, false) else {
            panic!()
        };
        assert!(column.can_drop && change.object.as_ref().unwrap().same_object(&column));
        assert_eq!(
            change.sql().unwrap(),
            r#"ALTER TABLE "vendas"."itens" DROP COLUMN "valor bruto";"#
        );
        assert!(spec.selected_item(&catalog, "Colunas", "ausente").is_none());
        assert!(
            spec.selected_item(&catalog, "Dependências", "valor bruto")
                .is_none()
        );
        catalog.schemas[0].objects[0].oid = 27;
        assert!(column.change(&catalog, false).is_none());
    }

    #[test]
    fn tabs_follow_profile_and_oid_even_with_the_same_title() {
        let catalog = tables();
        let mut app = App::new(
            &egui::Context::default(),
            Ok(settings::Settings {
                dark: true,
                profiles: vec![Profile::default(), Profile::default()],
                ..Default::default()
            }),
        );
        let spec = |oid| ObjectSpec::relation(&catalog, oid).unwrap();
        app.new_tab(Some("itens".into()), "SELECT 1;".into(), Some(0));
        app.open_object(0, spec(10), None);
        let original = app.active;
        app.open_object(1, spec(10), None);
        app.open_object(0, spec(11), None);
        assert_eq!(app.tabs.len(), 4);
        app.open_object(0, spec(10), None);
        assert_eq!(app.active, original);
        assert_eq!(app.tabs.len(), 4);
        assert_eq!(app.tabs[0].editor.text, "SELECT 1;");
        assert!(app.tabs[0].object.is_none());
        assert!(app.history.is_empty());
    }

    #[test]
    fn ctrl_click_opens_and_reuses_the_object_on_the_sql_tabs_connection() {
        use egui::{Event, Modifiers, PointerButton, RawInput, Shape, text::CCursor};

        const SQL: &str = "select *\n  from tbvideos a";
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![Profile::default(), Profile::default()],
                ..Default::default()
            }),
        );
        let mut catalog = tables();
        for schema in &mut catalog.schemas {
            schema.objects[0].name = "tbvideos".into();
        }
        let expected = ObjectSpec::relation(&catalog, 11).unwrap();
        for (conn, schema) in app.connections.iter_mut().zip(["financeiro", "vendas"]) {
            let mut scoped = catalog.clone();
            scoped.default_schema = schema.into();
            scoped.schemas.retain(|s| s.name == schema);
            conn.connecting = Some(crate::provider::Session::with_catalog(scoped));
        }
        app.poll();
        app.new_tab(None, String::new(), Some(0));
        app.tab_mut().unwrap().editor.text = SQL.into();
        let query = app.active;
        let modifiers = Modifiers::CTRL | Modifiers::COMMAND;
        let frame = |app: &mut App, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
                    events,
                    ..Default::default()
                },
                |ui| app.workspace(ui),
            )
        };
        let out = frame(&mut app, vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text() == SQL => {
                    let cursor = CCursor::new(SQL.find("tbvideos").unwrap() + 3);
                    Some(t.pos + t.galley.pos_from_cursor(cursor).center().to_vec2())
                }
                _ => None,
            })
            .unwrap();
        out.drop_without_applying_deltas();
        let click = |app: &mut App| {
            app.selected = Some(1);
            frame(
                app,
                vec![Event::ModifiersChanged(modifiers), Event::PointerMoved(pos)],
            )
            .drop_without_applying_deltas();
            for pressed in [true, false] {
                let event = Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers,
                };
                frame(app, vec![event]).drop_without_applying_deltas();
            }
        };
        click(&mut app);
        let tab = app.tab().unwrap();
        let object = tab.object.as_ref().unwrap();
        assert_eq!(tab.connection, Some(0));
        assert!(object.spec.same_object(&expected));
        assert_eq!(object.page, Page::Properties(0));
        assert!(matches!(&tab.output, Output::Waiting { sql, .. } if sql == &object.query()));
        let inspector = app.active;
        app.activate(query);
        click(&mut app);
        assert_eq!(app.active, inspector);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[0].editor.text, SQL);
        assert!(app.tabs[0].dirty() && matches!(app.tabs[0].output, Output::Idle));
        assert!(app.history.is_empty());
    }

    #[test]
    fn catalog_refresh_rebinds_pending_data_after_rename_and_rejects_replacements() {
        let mut catalog = tables();
        let spec = ObjectSpec::relation(&catalog, 10).unwrap();
        let mut app = App::new(&egui::Context::default(), Ok(settings::Settings::default()));
        let mut state = ObjectState::new(spec);
        state.page = Page::Data(200);
        app.add_tab(
            "itens".into(),
            String::new(),
            Some(0),
            Some(Box::new(state)),
        );
        let tab = app.tab_mut().unwrap();
        tab.output = Output::Waiting {
            sql: String::new(),
            script: false,
        };
        catalog.schemas[0].objects[0].name = "novo".into();
        tab.sync_object(&catalog);
        assert_eq!(tab.name, "novo");
        assert!(
            matches!(&tab.output, Output::Waiting { sql, .. } if sql.contains(r#""vendas"."novo""#) && sql.contains("OFFSET 200"))
        );
        catalog.schemas[0].objects[0].oid = 999;
        tab.sync_object(&catalog);
        assert!(matches!(tab.output, Output::Error(_)));
    }

    #[test]
    fn legacy_tab_paginates_with_the_visible_columns_and_keeps_pagination_after_refresh() {
        let mut catalog = tables();
        catalog.engine = database::Engine::Oracle;
        catalog.oracle_legacy = true;
        catalog.schemas[0].objects[0]
            .columns
            .push(database::Column {
                name: "ID".into(),
                data_type: "NUMBER".into(),
                nullable: false,
                primary_key: true,
                details: Default::default(),
            });
        let mut state = ObjectState::new(ObjectSpec::relation(&catalog, 10).unwrap());
        state.page = Page::Data(0);
        assert!(state.query().contains("ROWNUM <= 201"));
        state.page = Page::Data(200);
        assert!(state.query().starts_with("SELECT \"ID\" FROM ("));
        assert!(!state.query().contains("OFFSET"));
        catalog.schemas[0].objects[0].name = "NOVA".into();
        assert!(state.spec.refresh(&catalog));
        let next = state.query();
        assert!(next.contains("NOVA") && next.contains("ROWNUM") && next.contains("401"));
        state.page = Page::All;
        assert_eq!(
            state.query(),
            "SELECT \"ID\"\nFROM \"vendas\".\"NOVA\"\nORDER BY \"ID\""
        );
        state.page = Page::Diagram;
        let graph = state.query();
        assert!(graph.contains("all_cons_columns") && !graph.contains("CON_ID"));
    }

    #[test]
    fn legacy_diagrams_match_columns_by_schema_and_include_isolated_roots() {
        let mut catalog = tables();
        catalog.engine = database::Engine::Oracle;
        catalog.oracle_legacy = true;
        for schema in &mut catalog.schemas {
            for name in ["ID", "REF"] {
                schema.objects[0].columns.push(database::Column {
                    name: name.into(),
                    data_type: "NUMBER".into(),
                    primary_key: name == "ID",
                    nullable: name != "ID",
                    details: Default::default(),
                });
            }
        }
        let mut edges = ResultSet::default();
        let isolated = diagram::legacy_rows(&edges, &catalog, 11);
        assert_eq!(isolated.rows.len(), 2);
        assert_eq!(isolated.rows[0][0].as_deref(), Some("11"));
        for (other, name) in [("financeiro", "fk"), ("vendas", "self")] {
            edges.rows.push(
                ["vendas", "itens", "REF", other, "itens", "ID", name]
                    .into_iter()
                    .map(|s| Some(s.to_owned()))
                    .collect(),
            );
        }
        let diagram = diagram::legacy_rows(&edges, &catalog, 11);
        assert_eq!(diagram.rows.len(), 5);
        assert_eq!(diagram.rows[0][0].as_deref(), Some("11"));
        assert_eq!(diagram.rows[0][6].as_deref(), Some("t"));
        assert_eq!(diagram.rows[3][7].as_deref(), Some("11"));
        assert_eq!(diagram.rows[4][7].as_deref(), Some("10"));
        assert_eq!(diagram.rows[4][9].as_deref(), Some("self"));
        catalog.partial = Some([database::CatalogScope::Roots].into());
        for _ in 0..4 {
            let scope = diagram::legacy_scope(&edges, &catalog).unwrap();
            assert!(matches!(
                scope,
                database::CatalogScope::Group(..) | database::CatalogScope::Object(..)
            ));
            assert!(catalog.partial.as_mut().unwrap().insert(scope));
        }
        assert!(diagram::legacy_scope(&edges, &catalog).is_none());
    }

    #[test]
    fn data_pagination_uses_one_extra_row_without_displaying_it() {
        let mut state = ObjectState::new(ObjectSpec::relation(&tables(), 10).unwrap());
        state.page = Page::Data(0);
        for n in [201, 200, 0] {
            let mut result = QueryResult::default();
            result.sets.push(ResultSet {
                column_types: Vec::new(),
                column_keys: Vec::new(),
                columns: vec!["id".into()],
                rows: vec![vec![None]; n],
            });
            state.receive(&mut result).unwrap();
            assert_eq!(state.more, n > 200);
            assert_eq!(result.sets[0].rows.len(), n.min(200));
        }
    }
}

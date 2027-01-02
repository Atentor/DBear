//! Open object definitions without executing the returned script.
use crate::model::{App, Connection, Id, Live, Tab};
use crate::ui_diagnostics::{self, Stage, Timing};
use database::{Command, Event, OracleContext, QueryResult};
use dbear_oracle::invalid::{self, Object, Source};
use explorer::{ObjectIdentity, ObjectSpec};
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub(crate) struct Pending {
    object: Object,
    inspector: Id,
    result: Receiver<Result<Source, String>>,
}

type Navigation = (Option<Id>, Option<Id>, u64);

#[derive(PartialEq, Eq)]
pub(crate) struct ScriptOrigin {
    profile: Id,
    identity: ObjectIdentity,
    context: Option<OracleContext>,
}

impl ScriptOrigin {
    pub(crate) fn icon(&self) -> theme::Icon {
        self.identity.icon()
    }

    fn matches_tab(&self, tab: &Tab) -> bool {
        tab.connection == Some(self.profile)
            && tab.script_origin.as_deref() == Some(self)
            && tab.path.is_none()
    }
}

pub(crate) struct ScriptRead {
    origin: Option<ScriptOrigin>,
    title: String,
    // A delayed refresh must never reopen a closed or file-backed script.
    existing_tab: Option<Id>,
    // The first read owns the shared session from send until its terminal event.
    command: Option<Command>,
    activate_from: Option<Navigation>,
    queued: Option<Timing>,
    executing: Option<Timing>,
}

impl Live {
    pub(crate) fn reading_object_script(&self, spec: &ObjectSpec) -> bool {
        self.script_reads
            .iter()
            .filter_map(|read| read.origin.as_ref())
            .any(|origin| origin.identity == spec.identity())
    }

    pub(crate) fn reading_script_on_session(&self) -> bool {
        self.script_reads
            .front()
            .is_some_and(|read| read.command.is_none())
    }

    pub(crate) fn reading_inspector_definition(&self, tab: Id) -> bool {
        self.definition_reads.iter().any(|job| job.inspector == tab)
    }

    pub(crate) fn finish_script_read(
        &mut self,
        event: &mut Event,
    ) -> Option<(ScriptRead, Result<String, String>)> {
        if !self.reading_script_on_session() {
            return None;
        }
        let response = match event {
            Event::Finished(result) => Ok(result),
            Event::Error(error) => Err(error),
            _ => return None,
        };
        let mut read = self.script_reads.pop_front()?;
        if let Some(mut executing) = read.executing.take() {
            executing.work(1, 0);
        }
        let result = response.map_err(std::mem::take).and_then(|result| {
            let mut timing = ui_diagnostics::measure(Stage::DefinitionPrepare);
            if self.session.engine == database::Engine::MySql {
                result.sets.iter_mut().for_each(mysql_ddl);
                if result.sets.len() > 1
                    && result
                        .sets
                        .iter()
                        .all(|s| s.columns == ["DDL"] && s.rows.len() == 1)
                {
                    let mut combined = database::ResultSet {
                        columns: vec!["DDL".into()],
                        ..Default::default()
                    };
                    for mut set in result.sets.drain(..) {
                        if let Some(Some(sql)) = set.rows[0].first_mut()
                            && !sql.trim_end().ends_with(';')
                        {
                            sql.push(';');
                        }
                        combined.rows.append(&mut set.rows);
                    }
                    result.sets.push(combined);
                }
            }
            let sql = ddl_text(result);
            timing.work(1, sql.as_ref().map_or(0, String::len));
            sql
        });
        Some((read, result))
    }
}

/// SHOW CREATE returns different metadata columns for each object kind.
pub(crate) fn mysql_ddl(set: &mut database::ResultSet) {
    let Some(index) = set.columns.iter().position(|name| {
        matches!(
            name.to_ascii_lowercase().as_str(),
            "create table"
                | "create view"
                | "create database"
                | "create procedure"
                | "create function"
                | "create event"
                | "sql original statement"
        )
    }) else {
        return;
    };
    for row in &mut set.rows {
        let ddl = row.get_mut(index).and_then(Option::take);
        *row = vec![ddl];
    }
    set.columns = vec!["DDL".into()];
    set.column_keys.clear();
    set.column_types.clear();
}

pub(crate) fn ddl_text(result: &mut QueryResult) -> Result<String, String> {
    if result.truncated || result.cursor.is_some() {
        return Err("A definição excedeu o limite de leitura. O script está incompleto.".into());
    }
    let missing = "A definição está indisponível. Atualize o catálogo e confira as permissões.";
    let [set] = result.sets.as_mut_slice() else {
        return Err(missing.into());
    };
    dbear_mssql::module_ddl(set)?;
    if set.columns.len() != 1 || !set.columns[0].eq_ignore_ascii_case("DDL") || set.rows.is_empty()
    {
        return Err(missing.into());
    }
    let mut parts = std::mem::take(&mut set.rows).into_iter().map(|row| {
        let Ok([Some(part)]) = <[_; 1]>::try_from(row) else {
            return Err(missing.to_owned());
        };
        if part.trim().is_empty() {
            return Err(missing.to_owned());
        }
        Ok(part)
    });
    // A single DDL cell is already an owned editable string.
    let mut text = parts.next().expect("result has rows")?;
    for part in parts {
        text.push_str("\n\n");
        text.push_str(&part?);
    }
    Ok(text)
}

impl Pending {
    fn start(
        conn: &Connection,
        inspector: Id,
        object: Object,
        ctx: egui::Context,
    ) -> Result<Self, String> {
        let context = conn
            .live
            .as_ref()
            .unwrap()
            .oracle_context
            .clone()
            .transpose()?;
        let password = conn.password_source()?;
        let profile = conn.worker_profile();
        let requested = object.clone();
        let (send, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("dbear-oracle-definition".into())
            .spawn(move || {
                let mut timing = ui_diagnostics::operation(Stage::Definition);
                let run =
                    || invalid::read_definition(&profile, password()?.as_str(), context, requested);
                let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
                    .unwrap_or_else(|_| Err("A leitura da definição foi interrompida.".into()));
                timing.work(1, response.as_ref().map_or(0, |source| source.sql.len()));
                drop(timing);
                let _ = send.send(response);
                ctx.request_repaint();
            })
            .map_err(|e| format!("Falha ao iniciar a leitura da definição. {e}"))?;
        Ok(Self {
            object,
            inspector,
            result,
        })
    }
}

impl App {
    fn definition_navigation(&self) -> Navigation {
        (self.active, self.selected, self.navigation_revision)
    }

    pub(crate) fn definition_loading(&self) -> Option<&'static str> {
        let mut queued = false;
        for live in self
            .connections
            .iter()
            .filter_map(|conn| conn.live.as_ref())
        {
            if !live.definition_reads.is_empty() || live.reading_script_on_session() {
                return Some("Lendo DDL…");
            }
            queued |= !live.script_reads.is_empty();
        }
        queued.then_some("DDL aguardando sessão…")
    }

    fn background_definition_reads(&mut self) {
        // Only the latest click may bring its result to the foreground.
        for live in self
            .connections
            .iter_mut()
            .filter_map(|conn| conn.live.as_mut())
        {
            for job in &mut live.script_reads {
                job.activate_from = None;
            }
        }
    }

    pub(crate) fn open_object_script(&mut self, id: Id, spec: Box<ObjectSpec>) {
        let Some(conn) = self.connection(Some(id)) else {
            return;
        };
        if spec.engine() != conn.profile.engine {
            return;
        }
        if spec.inline_script() {
            self.open_object(id, spec, Some("Script"));
            return;
        }
        let Some(query) = spec.script_query() else {
            self.notice = Some("Este objeto não disponibiliza um script de definição.".into());
            return;
        };
        let context = match conn
            .live
            .as_ref()
            .and_then(|live| live.oracle_context.clone())
            .transpose()
        {
            Ok(context) => context,
            Err(error) => {
                self.notice = Some(error);
                return;
            }
        };
        let origin = ScriptOrigin {
            profile: id,
            identity: spec.identity(),
            context,
        };
        self.background_definition_reads();
        let existing = self.tabs.iter().find(|tab| origin.matches_tab(tab));
        if let Some(tab) =
            existing.filter(|tab| tab.dirty() || tab.running() || self.saving_script(tab.id))
        {
            self.activate(Some(tab.id));
            return;
        }
        let existing_tab = existing.map(|tab| tab.id);
        let displayed = self
            .tab()
            .filter(|tab| {
                tab.connection == Some(id)
                    && tab
                        .object
                        .as_ref()
                        .is_some_and(|o| o.spec.same_object(&spec))
            })
            .and_then(|tab| tab.displayed_ddl())
            .map(str::to_owned);
        let mut read = ScriptRead {
            origin: Some(origin),
            title: format!("Script · {}", spec.title),
            existing_tab,
            activate_from: Some(self.definition_navigation()),
            command: None,
            queued: None,
            executing: None,
        };
        if let Some(sql) = displayed {
            self.show_object_script(id, read, Ok(sql));
            return;
        }
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
        else {
            self.notice = Some("Conecte o perfil para abrir o script do objeto.".into());
            return;
        };
        if let Some(job) = live
            .script_reads
            .iter_mut()
            .find(|job| job.origin == read.origin)
        {
            job.activate_from = read.activate_from;
            job.existing_tab = existing_tab;
        } else {
            read.command = Some(Command::Execute(query.to_owned()));
            read.queued = Some(ui_diagnostics::operation(Stage::DefinitionQueue));
            live.script_reads.push_back(read);
        }
        self.send_script_reads();
        self.ctx.request_repaint();
    }

    pub(crate) fn open_grid_ddl(&mut self, id: Id, title: String, query: String) {
        self.background_definition_reads();
        let activate_from = Some(self.definition_navigation());
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|conn| conn.id == id)
            .and_then(|conn| conn.live.as_mut())
        else {
            self.notice = Some("Conecte o perfil para gerar o DDL da seleção.".into());
            return;
        };
        live.script_reads.push_back(ScriptRead {
            origin: None,
            title,
            existing_tab: None,
            // The selection may contain more rows than a normal metadata query returns.
            command: Some(Command::TableData(query)),
            activate_from,
            queued: Some(ui_diagnostics::operation(Stage::DefinitionQueue)),
            executing: None,
        });
        self.send_script_reads();
        self.ctx.request_repaint();
    }

    pub(crate) fn send_script_reads(&mut self) {
        // Inspect using the same session as the Properties page. PostgreSQL can
        // have uncommitted definitions, temporary objects and session-local roles.
        for live in self.connections.iter_mut().filter_map(|c| c.live.as_mut()) {
            if live.busy() {
                continue;
            }
            let Some(read) = live.script_reads.front_mut() else {
                continue;
            };
            let Some(command) = read.command.take() else {
                continue;
            };
            if let Some(mut queued) = read.queued.take() {
                queued.work(1, 0);
            }
            let executing = ui_diagnostics::operation(Stage::Definition);
            match live.session.send_scoped(&live.info.context, command, None) {
                Ok(()) => read.executing = Some(executing),
                Err(error) => {
                    live.script_reads.pop_front();
                    self.notice = Some(error);
                    self.ctx.request_repaint();
                }
            }
        }
    }

    pub(crate) fn show_object_script(
        &mut self,
        profile: Id,
        read: ScriptRead,
        result: Result<String, String>,
    ) {
        let matches = |tab: &Tab| {
            read.origin
                .as_ref()
                .is_some_and(|origin| origin.matches_tab(tab))
        };
        if let Some(id) = read.existing_tab
            && !self.tabs.iter().any(|tab| tab.id == id && matches(tab))
        {
            return;
        }
        let sql = match result {
            Ok(sql) => sql,
            Err(error) => {
                self.notice = Some(format!("{} · {error}", read.title));
                return;
            }
        };
        let mut timing = ui_diagnostics::measure(Stage::OpenScript);
        timing.work(1, sql.len());
        let foreground =
            read.activate_from == Some(self.definition_navigation()) && self.dialog.is_none();
        let saving = read.existing_tab.is_some_and(|id| self.saving_script(id));
        let tab = if let Some(tab) = self.tabs.iter_mut().find(|tab| matches(tab)) {
            if !saving && !tab.dirty() && !tab.running() && tab.editor.text != sql {
                let selection = tab.editor.selection_indices();
                let sql = std::sync::Arc::new(sql);
                tab.editor.text = std::sync::Arc::clone(&sql).into();
                tab.editor.restore_selection(selection);
                tab.original = sql;
                tab.mark_generated();
            }
            tab
        } else {
            let tab = self.push_tab(read.title, sql, Some(profile), None);
            tab.mark_generated();
            tab.script_origin = read.origin.map(Box::new);
            tab.refresh_after_success = true;
            tab
        };
        let tab_id = tab.id;
        if foreground {
            self.activate(Some(tab_id));
        } else {
            self.schedule_workspace();
        }
    }

    pub(crate) fn read_inspector_definition(
        &mut self,
        id: Id,
        tab: Id,
        object: Object,
    ) -> Result<(), String> {
        let Some(conn) = self.connections.iter_mut().find(|conn| conn.id == id) else {
            return Err("O perfil do objeto está indisponível.".into());
        };
        let Some(live) = conn.live.as_mut() else {
            return Err("Conecte o perfil para carregar o script.".into());
        };
        if !live.reading_inspector_definition(tab) {
            let job = Pending::start(conn, tab, object, self.ctx.clone())?;
            conn.live.as_mut().unwrap().definition_reads.push(job);
        }
        self.ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn poll_oracle_definitions(&mut self) {
        let mut finished = Vec::new();
        for conn in &mut self.connections {
            let Some(live) = conn.live.as_mut() else {
                continue;
            };
            live.definition_reads.retain(|job| {
                let result = match job.result.try_recv() {
                    Ok(result) => result,
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => {
                        Err("A leitura da definição foi interrompida.".into())
                    }
                };
                finished.push((conn.id, job.object.clone(), job.inspector, result));
                false
            });
        }
        for (id, object, inspector, result) in finished {
            self.receive_inspector_definition(id, inspector, object, result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::Session;
    use database::{Catalog, Engine, Profile, ResultSet};
    use explorer::Target;
    use std::{cell::RefCell, collections::VecDeque, rc::Rc};

    #[derive(Clone, Default)]
    struct Worker {
        sent: Rc<RefCell<Vec<String>>>,
        responses: Rc<RefCell<VecDeque<Event>>>,
    }
    impl database::DatabaseSession for Worker {
        fn send(&self, cmd: Command) -> Result<(), String> {
            let (Command::Execute(sql) | Command::TableData(sql)) = cmd else {
                panic!("expected a catalog query")
            };
            self.sent.borrow_mut().push(sql);
            Ok(())
        }
        fn send_with_autocommit(&self, _: Command, _: bool) -> Result<(), String> {
            panic!("opening a definition must never submit a user script")
        }
        fn try_recv(&self) -> Option<Event> {
            self.responses.borrow_mut().pop_front()
        }
        fn cancel(&self) {}
    }

    fn script_workspace(catalog: Catalog) -> (App, Worker) {
        let mut app = App::new(
            &egui::Context::default(),
            Ok(settings::Settings {
                profiles: vec![Profile::default()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting = Some(Session::with_catalog(catalog));
        app.poll();
        let worker = Worker::default();
        app.connections[0].live.as_mut().unwrap().session =
            Session::fixture(Engine::PostgreSql, worker.clone());
        (app, worker)
    }

    impl Worker {
        fn finish(&self, parts: &[&str]) {
            self.responses
                .borrow_mut()
                .push_back(Event::Finished(QueryResult {
                    sets: vec![ResultSet {
                        columns: vec!["DDL".into()],
                        rows: parts.iter().map(|sql| vec![Some((*sql).into())]).collect(),
                        ..Default::default()
                    }],
                    ..Default::default()
                }));
        }
    }

    #[test]
    fn postgres_scripts_use_the_inspector_session_and_keep_drafts() {
        let catalog = Catalog::default();
        let spec = |schema| match Target::Schema(schema).open(&catalog) {
            Some(explorer::Action::Inspect { spec, .. }) => spec,
            _ => panic!("missing schema inspector"),
        };
        let first = spec("first");
        let second = spec("second");
        let first_query = first.script_query().unwrap();
        let second_query = second.script_query().unwrap();
        let (mut app, worker) = script_workspace(catalog);
        app.open_object_script(0, first.clone());
        app.open_object_script(0, second.clone());
        app.open_object_script(0, second.clone());
        assert!(
            app.connections[0]
                .live
                .as_ref()
                .unwrap()
                .reading_object_script(&first)
        );
        assert_eq!(worker.sent.borrow().as_slice(), [first_query]);
        worker.finish(&["CREATE SCHEMA first;"]);
        app.poll();
        assert_eq!(app.tabs.len(), 1);
        assert!(app.active.is_none());
        assert_eq!(worker.sent.borrow().as_slice(), [first_query, second_query]);
        worker.finish(&[
            "CREATE SCHEMA second;",
            "COMMENT ON SCHEMA second IS 'Teste';",
        ]);
        app.poll();
        let tab = app.tab_mut().unwrap();
        assert!(tab.sql_tab() && tab.connection == Some(0) && !tab.dirty());
        assert_eq!(
            tab.editor.text,
            "CREATE SCHEMA second;\n\nCOMMENT ON SCHEMA second IS 'Teste';"
        );
        let id = tab.id;
        tab.editor.text.push_str("\n-- rascunho");
        app.open_object_script(0, second.clone());
        assert_eq!(app.active, Some(id));
        assert!(app.tab().unwrap().editor.text.ends_with("-- rascunho"));
        assert_eq!(worker.sent.borrow().len(), 2);
        assert!(app.history.is_empty());

        let tab = app.tab_mut().unwrap();
        tab.editor.text = std::sync::Arc::clone(&tab.original).into();
        app.open_object_script(0, second.clone());
        worker.finish(&["CREATE SCHEMA second;", "-- nova definição"]);
        app.poll();
        let tab = app.tab().unwrap();
        assert_eq!(tab.id, id);
        assert_eq!(
            tab.editor.text,
            "CREATE SCHEMA second;\n\n-- nova definição"
        );
        assert!(!tab.dirty());

        app.open_object_script(0, second.clone());
        app.tab_mut()
            .unwrap()
            .editor
            .text
            .push_str("\n-- edição durante a leitura");
        worker.finish(&["-- outra definição"]);
        app.poll();
        assert!(
            app.tab()
                .unwrap()
                .editor
                .text
                .ends_with("-- edição durante a leitura")
        );
        let tab = app.tab_mut().unwrap();
        tab.editor.text = std::sync::Arc::clone(&tab.original).into();
        app.open_object_script(0, second);
        app.close_tab(id, false);
        worker.finish(&["-- fechamento durante a leitura"]);
        app.poll();
        assert_eq!(app.tabs.len(), 1);
        assert!(app.tabs.iter().all(|tab| tab.name != "Script · second"));
    }

    #[test]
    fn grid_ddl_opens_one_editor_in_selection_order() {
        let (mut app, worker) = script_workspace(Catalog::default());
        app.new_tab(Some("Em edição".into()), "SELECT 1;".into(), Some(0));
        let original = app.active;
        let title = "DDL · Tabelas";
        let query = "SELECT ddl FROM selected_objects ORDER BY position";
        app.open_grid_ddl(0, title.into(), query.into());
        assert_eq!(app.active, original);
        assert_eq!(app.definition_loading(), Some("Lendo DDL…"));
        assert_eq!(worker.sent.borrow().as_slice(), [query]);

        worker.finish(&["CREATE TABLE z(a int);", "CREATE TABLE a(z int);"]);
        app.poll();
        assert_eq!(app.definition_loading(), None);

        let tab = app.tab().unwrap();
        assert_eq!(tab.name, title);
        assert_eq!(tab.connection, Some(0));
        assert!(tab.sql_tab() && matches!(tab.output, crate::model::Output::Idle));
        assert_eq!(
            tab.editor.text,
            "CREATE TABLE z(a int);\n\nCREATE TABLE a(z int);"
        );
        assert_eq!(app.tabs.len(), 2);
        assert!(app.history.is_empty());
        assert_eq!(worker.sent.borrow().as_slice(), [query]);
    }

    #[test]
    fn refuses_partial_or_missing_definitions() {
        let mut result = QueryResult::default();
        assert!(ddl_text(&mut result).is_err());
        result.sets.push(ResultSet {
            columns: vec!["DDL".into()],
            rows: vec![vec![None]],
            ..Default::default()
        });
        assert!(ddl_text(&mut result).is_err());
        result.sets[0].rows = vec![vec![Some("incomplete".into())]];
        result.truncated = true;
        assert!(ddl_text(&mut result).is_err());
    }

    #[test]
    fn delayed_definition_reads_keep_the_users_current_tab() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![Profile {
                    engine: Engine::Oracle,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        let procedures: Vec<_> = (1..=3)
            .map(|oid| database::DbObject {
                oid,
                name: format!("P{oid}"),
                kind: database::ObjectKind::Procedure,
                routine_name: None,
                return_type: None,
                routine_args: None,
                is_domain: false,
                ordered_set: false,
                columns: vec![],
                table_options: None,
                size: None,
                sections: Default::default(),
            })
            .collect();
        let catalog = Catalog {
            engine: Engine::Oracle,
            default_schema: "TESTE".into(),
            schemas: vec![database::Schema {
                name: "TESTE".into(),
                objects: procedures,
            }],
            ..Default::default()
        };
        let specs: Vec<_> = catalog.schemas[0]
            .objects
            .iter()
            .map(|unit| {
                let Some(explorer::Action::Inspect { spec, .. }) =
                    Target::Object("TESTE", unit).open(&catalog)
                else {
                    panic!("procedure sem inspetor");
                };
                spec
            })
            .collect();
        app.connections[0].connecting = Some(crate::provider::Session::with_catalog(catalog));
        app.poll();
        app.new_tab(None, String::new(), Some(0));
        let query = app.active;

        let queue = |app: &mut App, id: i64| {
            app.open_object(0, specs[id as usize - 1].clone(), None);
            let inspector = app.active.unwrap();
            let object = Object {
                owner: "TESTE".into(),
                kind: "PROCEDURE".into(),
                name: format!("P{id}"),
                id,
            };
            let (send, result) = mpsc::channel();
            app.connections[0]
                .live
                .as_mut()
                .unwrap()
                .definition_reads
                .push(Pending {
                    object: object.clone(),
                    result,
                    inspector,
                });
            move || {
                send.send(Ok(Source {
                    object,
                    sql: "BEGIN NULL; END;".into(),
                    errors: vec![],
                }))
                .unwrap()
            }
        };
        let first = queue(&mut app, 1);
        let second = queue(&mut app, 2);
        second();
        app.poll_oracle_definitions();
        assert_eq!(app.tab().unwrap().name, "P2");
        first();
        app.poll_oracle_definitions();
        assert_eq!(app.tab().unwrap().name, "P2");
        assert!(
            app.tabs
                .iter()
                .any(|tab| tab.name == "P1" && tab.editor.text.contains("NULL"))
        );

        app.new_tab(Some("Em edição".into()), "select 1".into(), Some(0));
        let editing = app.active;
        let third = queue(&mut app, 3);
        app.activate(editing);
        let third_id = app.tabs.iter().find(|tab| tab.name == "P3").unwrap().id;
        app.activate(Some(third_id));
        app.tab_mut().unwrap().output = crate::model::Output::Idle;
        app.close_tab(third_id, false);
        app.activate(editing.or(query));
        third();
        app.poll_oracle_definitions();
        assert_eq!(app.tab().unwrap().name, "Em edição");
        assert!(!app.tabs.iter().any(|tab| tab.name == "P3"));
    }
}

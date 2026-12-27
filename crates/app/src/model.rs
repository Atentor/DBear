use data_grid::DataGrid;
use database::{Catalog, Command, Event, Profile, QueryResult, ServerInfo};
use explorer::Tree;
use restgo_postgres::Session;
use settings::Settings;
use sql_editor::SqlEditor;
use std::{path::PathBuf, time::Instant};
use ui::{ConnectAction, ConnectionForm};

pub type Id = u64;
pub struct Connection {
    pub id: Id,
    pub profile: Profile,
    pub saved: bool,
    pub live: Option<Live>,
    pub open: bool,
}

pub struct Live {
    pub session: Session,
    pub info: ServerInfo,
    pub catalog: Catalog,
    pub tree: Tree,
    pub loading: bool,
    pub running: Option<Id>,
}

impl Live {
    pub fn busy(&self) -> bool {
        self.running.is_some() || self.loading
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        self.session.send(Command::LoadCatalog)?;
        self.loading = true;
        Ok(())
    }
}

pub enum Output {
    Idle,
    Running(Instant),
    Error(String),
    Finished(QueryResult),
}

pub struct Tab {
    pub id: Id,
    pub name: String,
    pub connection: Option<Id>,
    pub editor: SqlEditor,
    pub path: Option<PathBuf>,
    pub original: String,
    pub output: Output,
    pub grid: DataGrid,
    pub set: usize,
    pub messages: bool,
    pub collapsed: bool,
}

impl Tab {
    pub fn dirty(&self) -> bool {
        self.original != self.editor.text
    }
    pub fn running(&self) -> bool {
        matches!(self.output, Output::Running(_))
    }
}

pub struct Login {
    pub existing: Option<Id>,
    pub form: ConnectionForm,
    pending: Option<(Session, Profile, bool)>,
}

pub enum Dialog {
    Login(Box<Login>),
    Shortcuts,
    Discard(Id),
    Disconnect(Id),
    Forget(Id),
    Exit,
}

pub struct App {
    pub connections: Vec<Connection>,
    pub selected: Option<Id>,
    pub tabs: Vec<Tab>,
    pub active: Option<Id>,
    pub dialog: Option<Dialog>,
    pub notice: Option<String>,
    pub dark: bool,
    pub filter: String,
    pub sidebar: bool,
    pub reveal_tab: bool,
    pub exit: bool,
    pub history: Vec<(Option<Id>, String)>,
    next_id: Id,
    next_sql: usize,
    settings_available: bool,
}

impl App {
    pub fn new(ctx: &egui::Context, settings: std::io::Result<Settings>) -> Self {
        let notice = settings
            .as_ref()
            .err()
            .map(|e| format!("Configurações indisponíveis. Gravação suspensa. {e}"));
        let settings = settings.unwrap_or_default();
        theme::install(ctx);
        theme::apply(ctx, settings.dark);
        let connections: Vec<_> = settings
            .profiles
            .into_iter()
            .enumerate()
            .map(|(i, profile)| Connection {
                id: i as Id,
                profile,
                saved: true,
                live: None,
                open: false,
            })
            .collect();
        Self {
            next_id: connections.len() as Id,
            next_sql: 1,
            connections,
            selected: None,
            tabs: vec![],
            active: None,
            dialog: None,
            settings_available: notice.is_none(),
            notice,
            dark: settings.dark,
            filter: String::new(),
            sidebar: true,
            reveal_tab: false,
            exit: false,
            history: Vec::new(),
        }
    }
    pub fn persist(&mut self) {
        if !self.settings_available {
            return;
        }
        let settings = Settings {
            dark: self.dark,
            profiles: self
                .connections
                .iter()
                .filter(|c| c.saved)
                .map(|c| c.profile.clone())
                .collect(),
        };
        if let Err(e) = settings.save() {
            self.notice = Some(format!("Não foi possível salvar as configurações. {e}"));
        }
    }
    fn id(&mut self) -> Id {
        let next = self.next_id;
        self.next_id += 1;
        next
    }
    pub fn tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| Some(t.id) == self.active)
    }
    pub fn tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| Some(t.id) == self.active)
    }
    pub fn connection(&self, id: Option<Id>) -> Option<&Connection> {
        self.connections.iter().find(|c| Some(c.id) == id)
    }

    pub fn new_tab(&mut self, name: Option<String>, sql: String, connection: Option<Id>) {
        let id = self.id();
        let name = name.unwrap_or_else(|| {
            let n = self.next_sql;
            self.next_sql += 1;
            format!("Consulta {n}")
        });
        let editor = SqlEditor::new(sql.clone());
        self.tabs.push(Tab {
            id,
            name,
            editor,
            original: sql,
            path: None,
            connection,
            output: Output::Idle,
            grid: DataGrid::default(),
            set: 0,
            messages: false,
            collapsed: false,
        });
        self.activate(Some(id));
    }
    pub fn activate(&mut self, id: Option<Id>) {
        self.active = id;
        self.reveal_tab = true;
        if let Some(tab) = self.tab_mut() {
            tab.editor.request_focus();
        }
        if let Some(connection) = self.tab().and_then(|t| t.connection) {
            self.selected = Some(connection);
        }
    }
    pub fn cycle_tabs(&mut self, backwards: bool) {
        let count = self.tabs.len() + 1;
        let current = self
            .tabs
            .iter()
            .position(|t| Some(t.id) == self.active)
            .map_or(0, |i| i + 1);
        let index = if backwards {
            current + count - 1
        } else {
            current + 1
        } % count;
        let next = index.checked_sub(1).map(|i| self.tabs[i].id);
        self.activate(next);
    }
    pub fn close_tab(&mut self, id: Id, force: bool) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if self.tabs[index].running() {
            self.notice = Some("Cancele a consulta antes de fechar a aba.".into());
            return;
        }
        if !force && self.tabs[index].dirty() {
            self.dialog = Some(Dialog::Discard(id));
            return;
        }
        self.tabs.remove(index);
        if self.active == Some(id) {
            self.activate(
                self.tabs
                    .get(index)
                    .or_else(|| self.tabs.last())
                    .map(|t| t.id),
            );
        }
    }
    pub fn open_file(&mut self) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("Script SQL", &["sql"])
            .pick_file()
        {
            if let Some(t) = self.tabs.iter().find(|t| t.path.as_ref() == Some(&path)) {
                self.activate(Some(t.id));
                return;
            }
            match std::fs::read_to_string(&path) {
                Ok(sql) => {
                    self.new_tab(
                        path.file_name().map(|s| s.to_string_lossy().to_string()),
                        sql,
                        self.selected,
                    );
                    self.tab_mut().unwrap().path = Some(path);
                }
                Err(e) => self.notice = Some(format!("Falha ao ler o arquivo SQL em UTF-8. {e}")),
            }
        }
    }
    pub fn save_file(&mut self, as_new: bool) {
        let Some(tab) = self.tab() else { return };
        let path = tab.path.clone().filter(|_| !as_new).or_else(|| {
            rfd::FileDialog::new()
                .add_filter("Script SQL", &["sql"])
                .set_file_name(format!("{}.sql", tab.name.trim_end_matches(".sql")))
                .save_file()
        });
        let Some(path) = path else { return };
        if self
            .tabs
            .iter()
            .any(|t| t.id != tab.id && t.path.as_ref() == Some(&path))
        {
            self.notice = Some("Este arquivo já está aberto em outra aba.".into());
            return;
        }
        if let Err(e) = std::fs::write(&path, &tab.editor.text) {
            self.notice = Some(format!("Não foi possível salvar o script. {e}"));
            return;
        }
        let tab = self.tab_mut().unwrap();
        tab.original = tab.editor.text.clone();
        tab.name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        tab.path = Some(path);
    }
    pub fn login(&mut self, id: Option<Id>) {
        let entry = self.connection(id);
        let profile = entry.map(|c| c.profile.clone()).unwrap_or_default();
        self.dialog = Some(Dialog::Login(Box::new(Login {
            existing: id,
            form: ConnectionForm::new(profile, entry.is_none_or(|c| c.saved)),
            pending: None,
        })));
    }

    pub fn poll_login(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Login(login)) = &mut self.dialog else {
            return;
        };
        if let Some(event) = login
            .pending
            .as_ref()
            .and_then(|(session, ..)| session.try_recv())
        {
            let (session, profile, test) = login.pending.take().unwrap();
            match event {
                Event::Connected(info) if test => {
                    login.form.status = Some(Ok(format!(
                        "Conexão bem-sucedida com PostgreSQL {}.",
                        info.version
                    )));
                }
                Event::Connected(info) => {
                    let existing = login.existing;
                    let saved = login.form.remember;
                    self.dialog = None;
                    let mut live = Live {
                        session,
                        info,
                        loading: false,
                        running: None,
                        catalog: Catalog::default(),
                        tree: Tree::default(),
                    };
                    self.notice = live.refresh().err();
                    let id = existing.unwrap_or_else(|| self.id());
                    let entry = Connection {
                        id,
                        profile,
                        saved,
                        live: Some(live),
                        open: true,
                    };
                    if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                        if !same_target(&c.profile, &entry.profile) {
                            self.history.retain(|(target, _)| *target != Some(id));
                        }
                        *c = entry;
                    } else {
                        self.connections.push(entry);
                    }
                    self.selected = Some(id);
                    self.filter.clear();
                    self.sidebar = true;
                    if self.tab().is_some_and(|t| t.connection.is_none()) {
                        self.tab_mut().unwrap().connection = Some(id);
                    } else if self.tab().and_then(|t| t.connection) != Some(id) {
                        let existing_tab = self
                            .tabs
                            .iter()
                            .find(|t| t.connection == Some(id))
                            .map(|t| t.id);
                        if let Some(tab) = existing_tab {
                            self.activate(Some(tab));
                        } else {
                            self.new_tab(None, String::new(), Some(id));
                        }
                    }
                    if saved || existing.is_some() {
                        self.persist();
                    }
                    return;
                }
                Event::Disconnected(e) | Event::Error(e) => login.form.status = Some(Err(e)),
                _ => {}
            }
        }
        match login.form.show(ctx, login.pending.is_some()) {
            Some(ConnectAction::Cancel) => self.dialog = None,
            Some(ConnectAction::PickCa) => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Certificado PEM", &["pem", "crt", "cer"])
                    .pick_file()
                {
                    login.form.profile.ca_file = path.to_string_lossy().into_owned();
                    login.form.status = None;
                }
            }
            Some(action) => {
                let test = matches!(action, ConnectAction::Test(_));
                let (ConnectAction::Connect(profile) | ConnectAction::Test(profile)) = action
                else {
                    unreachable!()
                };
                if login.pending.is_some() {
                    return;
                }
                if !test
                    && let Some(id) = login.existing
                    && let Some(entry) = self.connections.iter().find(|c| c.id == id)
                    && (entry.live.is_some()
                        || (self.tabs.iter().any(|t| t.connection == Some(id))
                            && !same_target(&entry.profile, &profile)))
                {
                    login.form.status=Some(Err("Há abas abertas neste perfil. Feche-as ou crie uma nova conexão para mudar o destino.".into()));
                    return;
                }
                if !test
                    && self.connections.iter().any(|c| {
                        Some(c.id) != login.existing
                            && c.profile.name.to_lowercase() == profile.name.to_lowercase()
                    })
                {
                    login.form.status=Some(Err("Já existe uma conexão com esse nome. Use outro nome ou abra o perfil salvo.".into()));
                    return;
                }
                let ctx = ctx.clone();
                login.form.status = None;
                let session =
                    Session::connect(profile.clone(), login.form.password.clone(), move || {
                        ctx.request_repaint()
                    });
                login.pending = Some((session, profile, test));
            }
            None => {}
        }
    }

    pub fn execute(&mut self, all: bool) {
        let Some(tab) = self.tab() else { return };
        if tab.running() {
            return;
        }
        let sql = if all {
            tab.editor.text.trim().to_owned()
        } else {
            tab.editor.current_sql()
        };
        if sql.is_empty() {
            self.notice = Some("Escreva ou selecione um comando SQL para executar.".into());
            return;
        }
        let tab_id = tab.id;
        let conn = tab.connection;
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| Some(c.id) == conn)
            .and_then(|c| c.live.as_mut())
        else {
            self.login(conn);
            return;
        };
        if let Err(e) = live.session.send(Command::Execute(sql.clone())) {
            self.notice = Some(e);
            return;
        }
        live.running = Some(tab_id);
        if sql.len() <= 256 * 1024 {
            self.history.insert(0, (conn, sql));
            self.history.truncate(40);
        }
        let tab = self.tab_mut().unwrap();
        tab.output = Output::Running(Instant::now());
        tab.set = 0;
        tab.grid = DataGrid::default();
        tab.messages = false;
        tab.collapsed = false;
        self.notice = None;
    }
    pub fn cancel(&self) {
        if let Some(tab) = self.tab()
            && let Some(live) = self
                .connection(tab.connection)
                .and_then(|c| c.live.as_ref())
            && live.running == Some(tab.id)
        {
            live.session.cancel();
        }
    }
    pub fn refresh(&mut self, id: Id) {
        if let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
        {
            self.notice = live.refresh().err();
        }
    }

    pub fn poll(&mut self) {
        for conn in &mut self.connections {
            let Some(live) = &mut conn.live else { continue };
            while let Some(event) = live.session.try_recv() {
                live.loading = false;
                let tab = live
                    .running
                    .take()
                    .and_then(|id| self.tabs.iter_mut().find(|t| t.id == id));
                match event {
                    Event::Catalog(cat) => live.catalog = cat,
                    Event::Finished(result) => {
                        if let Some(tab) = tab {
                            tab.output = Output::Finished(result);
                        }
                    }
                    Event::Error(err) => {
                        if let Some(tab) = tab {
                            tab.output = Output::Error(err);
                        } else {
                            self.notice = Some(format!("{} · {err}", conn.profile.name));
                        }
                    }
                    Event::Disconnected(err) => {
                        if let Some(tab) = tab {
                            tab.output = Output::Error(format!(
                                "{err} Confira o resultado antes de reenviar o comando."
                            ));
                        }
                        self.notice = Some(format!(
                            "{} · {err} Reconecte para continuar.",
                            conn.profile.name
                        ));
                        conn.live = None;
                        conn.open = false;
                        break;
                    }
                    Event::Connected(_) => {}
                }
            }
        }
    }
}

fn same_target(a: &Profile, b: &Profile) -> bool {
    a.host == b.host && a.database == b.database && a.user == b.user && a.port == b.port
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline() -> App {
        let profiles = ["Vendas", "Compras"].map(|name| Profile {
            name: name.to_owned(),
            database: name.to_owned(),
            host: "localhost".into(),
            user: "tester".into(),
            ..Default::default()
        });
        App::new(
            &egui::Context::default(),
            Ok(Settings {
                dark: false,
                profiles: profiles.to_vec(),
            }),
        )
    }
    #[test]
    fn tabs_follow_their_connection_and_do_not_replay_offline_queries() {
        let mut app = offline();
        app.new_tab(None, "SELECT 1;".into(), Some(0));
        let first = app.active;
        app.new_tab(None, "SELECT 2;".into(), Some(1));
        assert_eq!(app.selected, Some(1));
        app.cycle_tabs(false);
        assert_eq!(app.active, None);
        app.cycle_tabs(true);
        assert_eq!(app.selected, Some(1));
        app.cycle_tabs(true);
        assert_eq!(app.active, first);
        assert_eq!(app.selected, Some(0));
        app.execute(true);
        assert!(matches!(app.dialog,Some(Dialog::Login(ref login)) if login.existing==Some(0)));
        assert!(matches!(app.tab().unwrap().output, Output::Idle));
        assert!(app.history.is_empty());
    }

    #[test]
    fn closing_preserves_unsaved_and_running_scripts() {
        let mut app = offline();
        app.new_tab(None, String::new(), None);
        let id = app.active.unwrap();
        app.tab_mut().unwrap().editor.text.push_str("SELECT 10;");
        app.close_tab(id, false);
        assert!(matches!(app.dialog.take(),Some(Dialog::Discard(t)) if t==id));
        app.tab_mut().unwrap().output = Output::Running(Instant::now());
        app.close_tab(id, true);
        assert_eq!(app.active, Some(id));
        app.tab_mut().unwrap().output = Output::Idle;
        app.close_tab(id, true);
        assert!(app.tabs.is_empty() && app.active.is_none());
    }

    #[test]
    fn target_identity_covers_the_database_endpoint_and_user() {
        let profile = &offline().connections[0].profile;
        let renamed = Profile {
            name: "alias".into(),
            ..profile.clone()
        };
        assert!(same_target(profile, &renamed));
        for changed in [
            Profile {
                database: "vendas".into(),
                ..profile.clone()
            },
            Profile {
                host: "other-host".into(),
                ..profile.clone()
            },
            Profile {
                port: 5433,
                ..profile.clone()
            },
            Profile {
                user: "other-user".into(),
                ..profile.clone()
            },
        ] {
            assert!(!same_target(profile, &changed));
        }
    }
}

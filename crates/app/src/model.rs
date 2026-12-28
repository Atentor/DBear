use crate::object::ObjectState;
use crate::provider::Session;
use data_grid::{DataGrid, GridRequest};
use database::{Catalog, Command, Event, Profile, QueryResult, ServerInfo};
use explorer::Tree;
use settings::{Settings, credentials};
use sql_editor::SqlEditor;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use ui::{ConnectAction, ConnectionForm};
use zeroize::Zeroizing;

#[path = "activity.rs"]
mod activity;
#[path = "csv_export.rs"]
mod csv_export;
#[path = "recovery.rs"]
pub(crate) mod recovery;
pub use activity::{Activity, HistoryEntry, Transaction, TxRequest};
#[path = "script_file.rs"]
mod script_file;
#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "update/mod.rs"]
pub(crate) mod update;

pub type Id = u64;

pub(crate) fn profile_driver(profile: &Profile) -> &'static str {
    if profile.engine == database::Engine::Oracle && profile.oracle_legacy {
        "Oracle legado"
    } else {
        profile.engine.label()
    }
}

pub(crate) fn target_kind(profile: &Profile) -> &'static str {
    match profile.engine {
        database::Engine::PostgreSql => "Banco",
        database::Engine::Oracle if profile.oracle_sid => "SID",
        database::Engine::Oracle => "Serviço",
    }
}

pub fn milliseconds(duration: Duration) -> String {
    format!("{:.1} ms", duration.as_secs_f64() * 1000.)
}

pub struct Connection {
    pub id: Id,
    pub profile: Profile,
    pub saved: bool,
    pub connecting: Option<Session>,
    pub live: Option<Live>,
    pub open: bool,
    pub tree: Tree,
}

pub struct Live {
    // Only for manual logins without a saved credential. Cleared on disconnect.
    session_password: Option<Zeroizing<String>>,
    pub session: Session,
    pub info: ServerInfo,
    pub catalog: Catalog,
    pub loading: bool,
    pub activity: Activity,
    pub designing: Option<Id>,
    pub running: Option<Id>,
}

impl Live {
    fn new(session: Session, info: ServerInfo, profile: &Profile) -> Self {
        Self {
            session_password: None,
            catalog: Catalog {
                engine: session.engine,
                oracle_legacy: profile.engine == database::Engine::Oracle && profile.oracle_legacy,
                ..Default::default()
            },
            session,
            info,
            loading: false,
            activity: Activity::default(),
            designing: None,
            running: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
            || self.loading
            || self.activity.pending.is_some()
            || self.designing.is_some()
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        self.session.send(Command::LoadCatalog)?;
        self.loading = true;
        Ok(())
    }
}

impl Connection {
    pub(crate) fn disconnect(&mut self, tabs: &mut [Tab]) {
        self.live = None;
        self.open = false;
        for tab in tabs.iter_mut().filter(|t| t.connection == Some(self.id)) {
            tab.editor.dismiss_completion();
        }
    }

    pub(crate) fn utility_password(&self) -> Result<String, String> {
        let live = self
            .live
            .as_ref()
            .ok_or("Conecte o perfil antes de continuar.")?;
        if self.profile.credential_id.is_some() {
            return credentials::load(&self.profile).map_err(|_| {
                "Senha salva indisponível. Desconecte e conecte novamente o perfil.".into()
            });
        }
        live.session_password
            .as_deref()
            .cloned()
            .ok_or_else(|| "Desconecte e conecte novamente o perfil antes de continuar.".into())
    }
}

pub enum Output {
    Idle,
    Waiting { sql: String, script: bool },
    Running(Instant),
    Error(String),
    Finished(QueryResult),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Saving {
    Waiting,
    Sent,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Fetch {
    Next,
    All,
}

pub struct Tab {
    pub id: Id,
    pub name: String,
    pub connection: Option<Id>,
    pub object: Option<Box<ObjectState>>,
    pub sessions: Option<Box<crate::session_monitor::SessionMonitor>>,
    pub design: Option<Box<crate::designer::Designer>>,
    pub editor: SqlEditor,
    pub path: Option<PathBuf>,
    pub original: String,
    pub output: Output,
    pub grid: DataGrid,
    pub saving: Option<Saving>,
    pub fetch: Option<Fetch>,
    pub set: usize,
    pub messages: bool,
    pub maintenance_log: Option<(String, String)>,
    pub collapsed: bool,
    pub refresh_after_success: bool,
}

impl Tab {
    fn finish_fetch(&mut self, batch: Result<QueryResult, String>) {
        let all = self.fetch.take() == Some(Fetch::All);
        let Output::Finished(result) = &mut self.output else {
            return;
        };
        let mut batch = match batch {
            Ok(batch) => batch,
            Err(err) => {
                result.cursor = None;
                result.truncated = true;
                result.notices.push_str(&format!("\n{err}"));
                self.grid.failed(err, false);
                return;
            }
        };
        let set = &mut result.sets[0];
        if batch.sets.len() != 1 || batch.sets[0].columns != set.columns {
            result.truncated = true;
            self.grid
                .failed("O lote recebido não corresponde à consulta.".into(), false);
            return;
        }
        result.retain_more(&mut batch);
        self.grid
            .append(&mut result.sets[0], batch.sets.remove(0).rows);
        result.elapsed += batch.elapsed;
        result.affected += batch.affected;
        result.truncated |= batch.truncated;
        result.notices.push_str(&batch.notices);
        result.cursor = batch.cursor;
        if all && result.cursor.is_some() {
            self.fetch = Some(Fetch::All);
        }
    }

    pub(crate) fn sql_tab(&self) -> bool {
        self.object.is_none() && self.design.is_none() && self.sessions.is_none()
    }
    pub fn dirty(&self) -> bool {
        self.design.is_some() || self.original != self.editor.text || self.grid.dirty()
    }
    pub fn running(&self) -> bool {
        self.design.as_ref().is_some_and(|form| form.pending())
            || self.saving.is_some()
            || self.fetch.is_some()
            || self.object.as_ref().is_some_and(|o| o.fetching)
            || matches!(self.output, Output::Waiting { .. } | Output::Running(_))
    }
}

pub struct Login {
    pub existing: Option<Id>,
    pub form: ConnectionForm,
    pending: Option<PendingLogin>,
}

struct PendingLogin {
    session: Session,
    profile: Profile,
    purpose: LoginPurpose,
    session_password: Option<Zeroizing<String>>,
}

#[derive(Clone, Copy, PartialEq)]
enum LoginPurpose {
    Connect,
    Test,
    ListDatabases,
}

#[derive(Clone, Copy)]
pub enum ChooseAction {
    Connect,
    Sessions,
    Refresh,
    Tab,
    Execute(bool),
    Quick(crate::provider::QuickQuery),
}

pub enum Dialog {
    Export(Box<csv_export::Export>),
    Backup(Box<crate::backup::BackupDialog>),
    DataPump(Box<crate::backup::DataPumpDialog>),
    Choose(ChooseAction),
    Login(Box<Login>),
    Shortcuts,
    Discard(Id),
    Disconnect(Id),
    ForgetPassword(Id),
    Forget(Id),
    ConfirmWrite {
        tab: Id,
        connection: Id,
        sql: String,
        script: bool,
        warning: &'static str,
    },
    CheckingExit(Instant),
    ExitTransaction(String),
    ResolveTransaction(Id),
    Exit,
    ExitWithoutSaving(String),
}

pub struct App {
    pub(crate) ctx: egui::Context,
    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) updater: Option<update::Updater>,
    pub(crate) logo: crate::brand::Logo,
    pub connections: Vec<Connection>,
    pub selected: Option<Id>,
    pub tabs: Vec<Tab>,
    pub active: Option<Id>,
    pub dialog: Option<Dialog>,
    pub notice: Option<String>,
    pub confirmation: Option<(String, Instant)>,
    pub dark: bool,
    pub(crate) postgres_bin: Option<PathBuf>,
    pub filter: String,
    pub sidebar: bool,
    pub(crate) layout: recovery::LayoutState,
    recovery: Option<recovery::Workspace>,
    pub reveal_tab: bool,
    pub exit: bool,
    pub history: Vec<HistoryEntry>,
    next_id: Id,
    next_sql: usize,
    pending_relation: Option<(Id, u32)>,
    pub(crate) settings_writer: Option<fn(&Settings) -> std::io::Result<()>>,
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
                connecting: None,
                live: None,
                open: false,
                tree: Tree::default(),
            })
            .collect();
        Self {
            ctx: ctx.clone(),
            #[cfg(all(windows, target_arch = "x86_64"))]
            updater: update::Updater::for_release(),
            logo: crate::brand::Logo::new(ctx),
            next_id: connections.len() as Id,
            next_sql: 1,
            pending_relation: None,
            selected: (connections.len() == 1).then_some(0),
            connections,
            tabs: vec![],
            active: None,
            dialog: None,
            settings_writer: notice.is_none().then_some(Settings::save),
            notice,
            confirmation: None,
            dark: settings.dark,
            postgres_bin: settings.postgres_bin,
            filter: String::new(),
            sidebar: true,
            layout: Default::default(),
            recovery: None,
            reveal_tab: false,
            exit: false,
            history: Vec::new(),
        }
    }
    pub fn persist(&mut self) {
        if let Err(error) = self.write_profiles(None, None) {
            self.notice = Some(error);
        }
    }

    // Stage the replacement before changing the in-memory profile or its old credential.
    fn write_profiles(&self, replace: Option<Id>, new: Option<&Profile>) -> Result<(), String> {
        let write = self.settings_writer.ok_or(
            "As configurações estão indisponíveis. Desmarque Salvar perfil para conectar.",
        )?;
        let mut profiles = Vec::new();
        for connection in &self.connections {
            if Some(connection.id) == replace {
                profiles.extend(new.cloned());
            } else if connection.saved {
                profiles.push(connection.profile.clone());
            }
        }
        if replace.is_none() {
            profiles.extend(new.cloned());
        }
        write(&Settings {
            dark: self.dark,
            profiles,
            postgres_bin: self.postgres_bin.clone(),
        })
        .map_err(|e| format!("Não foi possível salvar as configurações. {e}"))
    }

    pub fn forget_password(&mut self, id: Id) -> Result<(), String> {
        let Some(c) = self.connections.iter_mut().find(|c| c.id == id) else {
            return Ok(());
        };
        if c.profile.credential_id.is_some() {
            credentials::delete(&c.profile)?;
            c.profile.credential_id = None;
        }
        Ok(())
    }
    pub(crate) fn id(&mut self) -> Id {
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
        let name = name.unwrap_or_else(|| {
            let n = self.next_sql;
            self.next_sql += 1;
            format!("Consulta {n}")
        });
        self.add_tab(name, sql, connection, None);
        if connection.is_none() && !self.connections.is_empty() {
            self.dialog = Some(Dialog::Choose(ChooseAction::Tab));
        }
    }

    pub(crate) fn add_tab(
        &mut self,
        name: String,
        sql: String,
        connection: Option<Id>,
        object: Option<Box<ObjectState>>,
    ) {
        let id = self.push_tab(name, sql, connection, object).id;
        self.activate(Some(id));
    }

    // Restoring a tab must not start a session or show a login dialog.
    fn push_tab(
        &mut self,
        name: String,
        sql: String,
        connection: Option<Id>,
        object: Option<Box<ObjectState>>,
    ) -> &mut Tab {
        let id = self.id();
        let mut editor = SqlEditor::new(sql.clone());
        if let Some(c) = self.connection(connection) {
            editor.set_dialect(c.profile.engine, c.profile.oracle_legacy);
        }
        self.tabs.push(Tab {
            id,
            name,
            object,
            sessions: None,
            design: None,
            editor,
            original: sql,
            path: None,
            connection,
            output: Output::Idle,
            grid: DataGrid::default(),
            saving: None,
            fetch: None,
            set: 0,
            messages: false,
            maintenance_log: None,
            collapsed: false,
            refresh_after_success: false,
        });
        self.tabs.last_mut().unwrap()
    }
    pub fn activate(&mut self, id: Option<Id>) {
        self.focus_tab(id);
        if let Some(id) = self.tab().and_then(|t| t.connection)
            && self
                .connection(Some(id))
                .is_some_and(|c| c.profile.credential_id.is_some())
        {
            self.connect(id);
        }
    }

    fn focus_tab(&mut self, id: Option<Id>) {
        self.active = id;
        self.reveal_tab = true;
        if let Some(tab) = self.tab_mut().filter(|tab| tab.sql_tab()) {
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
        if self.tabs[index].controlling_session() {
            self.notice =
                Some("Aguarde a resposta do servidor antes de fechar o gerenciador.".into());
            return;
        }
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
            self.focus_tab(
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
        let Some(tab) = self.tab().filter(|tab| tab.sql_tab()) else {
            return;
        };
        // A recovered buffer can be older than the file. Check only on an
        // explicit save, so opening DBear never waits on a network share.
        if !as_new && let Some(path) = &tab.path {
            match std::fs::read_to_string(path) {
                Ok(contents) if contents == tab.original => {}
                Ok(contents) if contents == tab.editor.text => {
                    self.tab_mut().unwrap().original = contents;
                    return;
                }
                _ => {
                    self.notice = Some(
                        "O arquivo mudou ou está indisponível. Use Salvar como (Ctrl+Shift+S) para guardar o texto desta aba.".into()
                    );
                    return;
                }
            }
        }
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
        let original = (!as_new && tab.path.is_some()).then_some(tab.original.as_str());
        if let Err(e) = script_file::save(&path, original, |out| {
            out.write_all(tab.editor.text.as_bytes())
        }) {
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
    pub fn choose(&mut self, action: ChooseAction) {
        if self.connections.is_empty() {
            self.login(None);
        } else {
            self.dialog = Some(Dialog::Choose(action));
        }
    }

    pub fn use_profile(&mut self, id: Id, action: ChooseAction) {
        self.selected = Some(id);
        match action {
            ChooseAction::Quick(query) => {
                if let Some(c) = self.connection(Some(id)) {
                    self.new_tab(
                        Some(crate::provider::title(query).into()),
                        crate::provider::quick_sql_for(&c.profile, query).into(),
                        Some(id),
                    );
                }
            }
            ChooseAction::Sessions => self.open_sessions(Some(id), None),
            ChooseAction::Refresh => self.refresh(id),
            ChooseAction::Connect => {
                self.sidebar = true;
                if let Some(tab) = self.tab_mut()
                    && tab.connection.is_none()
                {
                    tab.connection = Some(id);
                }
                if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                    c.open = true;
                }
                self.connect(id);
            }
            ChooseAction::Tab | ChooseAction::Execute(_) => {
                let Some(tab) = self.tab_mut() else { return };
                if tab.running() || !tab.sql_tab() || tab.grid.dirty() {
                    return;
                }
                if tab.connection != Some(id) {
                    tab.editor.dismiss_completion();
                    tab.connection = Some(id);
                    tab.output = Output::Idle;
                }
                if let ChooseAction::Execute(all) = action {
                    self.execute(all);
                } else {
                    self.connect(id);
                }
            }
        }
    }

    // A saved login starts a single background session for this profile.
    // It never rewrites the profile, switches tabs or changes TLS.
    pub(crate) fn connect(&mut self, id: Id) -> bool {
        let Some(c) = self.connections.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        if c.live.is_some() || c.connecting.is_some() {
            return true;
        }
        if c.profile.credential_id.is_none() {
            c.open = false;
            self.login(Some(id));
            return false;
        }
        let password = match credentials::load(&c.profile) {
            Ok(password) => password,
            Err(error) => {
                c.open = false;
                self.login(Some(id));
                if let Some(Dialog::Login(login)) = &mut self.dialog {
                    login.form.saved_password_unavailable(error);
                }
                return false;
            }
        };
        let ctx = self.ctx.clone();
        c.connecting = Some(Session::connect(c.profile.clone(), password, move || {
            ctx.request_repaint()
        }));
        c.open = true;
        self.notice = None;
        true
    }

    pub fn login(&mut self, id: Option<Id>) {
        let entry = self.connection(id);
        let profile = entry.map(|c| c.profile.clone()).unwrap_or_default();
        let remember = self.settings_writer.is_some() && entry.is_none_or(|c| c.saved);
        let mut form = ConnectionForm::new(profile, remember);
        if let Some(c) = entry
            && c.profile.credential_id.is_some()
            && let Err(error) = credentials::check(&c.profile)
        {
            form.saved_password_unavailable(error);
        }
        self.dialog = Some(Dialog::Login(Box::new(Login {
            existing: id,
            form,
            pending: None,
        })));
    }

    pub(crate) fn database_profile(&self, origin: &Connection, database: &str) -> Option<Id> {
        if origin.profile.database == database {
            return Some(origin.id);
        }
        self.connections
            .iter()
            .find(|c| {
                same_driver(&c.profile, &origin.profile)
                    && c.profile.database == database
                    && c.profile.host == origin.profile.host
                    && c.profile.port == origin.profile.port
                    && c.profile.user == origin.profile.user
                    && c.profile.tls == origin.profile.tls
                    && c.profile.ca_file == origin.profile.ca_file
            })
            .map(|c| c.id)
    }

    pub(crate) fn open_database(&mut self, source: Id, name: &str) {
        let Some(origin) = self.connection(Some(source)) else {
            return;
        };
        if let Some(id) = self.database_profile(origin, name) {
            if let Some(tab) = self.tabs.iter().find(|tab| tab.connection == Some(id)) {
                self.activate(Some(tab.id));
            } else {
                self.new_tab(None, String::new(), Some(id));
            }
            self.use_profile(id, ChooseAction::Connect);
            return;
        }
        // Vault references are scoped to the original database as well as the server.
        let mut profile = origin.profile.clone();
        profile.database = name.to_owned();
        profile.credential_id = None;
        let base = format!("{} / {name}", origin.profile.name);
        profile.name = base.clone();
        for n in 2.. {
            if !self
                .connections
                .iter()
                .any(|c| c.profile.name.to_lowercase() == profile.name.to_lowercase())
            {
                break;
            }
            profile.name = format!("{base} ({n})");
        }
        self.dialog = Some(Dialog::Login(Box::new(Login {
            existing: None,
            form: ConnectionForm::new(profile, false),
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
            .and_then(|pending| pending.session.try_recv())
        {
            let PendingLogin {
                session,
                mut profile,
                purpose,
                session_password,
            } = login.pending.take().unwrap();
            match event {
                Event::Connected(_) if purpose == LoginPurpose::ListDatabases => {
                    match session.send(Command::ListDatabases) {
                        Ok(()) => {
                            login.pending = Some(PendingLogin {
                                session,
                                profile,
                                purpose,
                                session_password,
                            })
                        }
                        Err(error) => login.form.status = Some(Err(error)),
                    }
                }
                Event::Databases(names) => {
                    login.form.available_databases = Some(names);
                    login.form.status = None;
                }
                Event::Connected(info) if purpose == LoginPurpose::Test => {
                    let mut message = format!(
                        "Conexão bem-sucedida com {} {} em {}.",
                        profile_driver(&profile),
                        info.version,
                        milliseconds(info.connect_elapsed)
                    );
                    if login.form.remember_password && !login.form.password.is_empty() {
                        message.push_str("\nClique em Conectar para salvar a senha.");
                    }
                    login.form.status = Some(Ok(message));
                }
                Event::Connected(info) => {
                    let Some(Dialog::Login(mut login)) = self.dialog.take() else {
                        unreachable!()
                    };
                    let existing = login.existing;
                    let saved = login.form.remember;
                    let previous = self
                        .connection(existing)
                        .filter(|c| c.saved)
                        .map(|c| &c.profile);
                    let warning = match commit_profile(previous, &mut profile, &login.form, |p| {
                        self.write_profiles(existing, saved.then_some(p))
                    }) {
                        Ok(warning) => warning,
                        Err(error) => {
                            login.form.status = Some(Err(format!(
                                "O servidor aceitou a conexão, mas o perfil não foi atualizado. {error}"
                            )));
                            self.dialog = Some(Dialog::Login(login));
                            return;
                        }
                    };
                    let mut live = Live::new(session, info, &profile);
                    live.session_password = session_password;
                    self.notice = live.refresh().err().or(warning);
                    let id = existing.unwrap_or_else(|| self.id());
                    let mut entry = Connection {
                        id,
                        profile,
                        saved,
                        connecting: None,
                        live: Some(live),
                        open: true,
                        tree: Tree::default(),
                    };
                    if let Some(c) = self.connections.iter_mut().find(|c| c.id == id) {
                        if !same_target(&c.profile, &entry.profile) {
                            self.history.retain(|entry| entry.connection != Some(id));
                        } else {
                            entry.tree.restore_expansion(c.tree.expansion().clone());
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
                    login.form.set_ca_file(path.to_string_lossy().into_owned());
                }
            }
            Some(ConnectAction::PickOracleClient) => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Pasta confiável do Oracle Instant Client x64 com oci.dll")
                    .pick_folder()
                {
                    login
                        .form
                        .set_oracle_client_dir(path.to_string_lossy().into_owned());
                }
            }
            Some(action) => {
                let (purpose, profile) = match action {
                    ConnectAction::Connect(profile) => (LoginPurpose::Connect, profile),
                    ConnectAction::Test(profile) => (LoginPurpose::Test, profile),
                    ConnectAction::ListDatabases(profile) => (LoginPurpose::ListDatabases, profile),
                    _ => unreachable!(),
                };
                if login.pending.is_some() {
                    return;
                }
                if purpose == LoginPurpose::ListDatabases {
                    login.form.available_databases = None;
                }
                if purpose == LoginPurpose::Connect
                    && let Some(id) = login.existing
                    && let Some(entry) = self.connections.iter().find(|c| c.id == id)
                    && (entry.live.is_some()
                        || (self.tabs.iter().any(|t| t.connection == Some(id))
                            && !same_target(&entry.profile, &profile)))
                {
                    login.form.status=Some(Err("Há abas abertas neste perfil. Feche-as ou crie uma nova conexão para mudar o destino.".into()));
                    return;
                }
                if purpose == LoginPurpose::Connect
                    && self.connections.iter().any(|c| {
                        Some(c.id) != login.existing
                            && c.profile.name.to_lowercase() == profile.name.to_lowercase()
                    })
                {
                    login.form.status=Some(Err("Já existe uma conexão com esse nome. Use outro nome ou abra o perfil salvo.".into()));
                    return;
                }
                // Never populate an editable field or its undo history with a vault secret.
                let password = if login.form.password.is_empty() && profile.credential_id.is_some()
                {
                    match credentials::load(&profile) {
                        Ok(password) => password,
                        Err(error) => {
                            login.form.saved_password_unavailable(error);
                            return;
                        }
                    }
                } else {
                    login.form.password.clone()
                };
                if purpose == LoginPurpose::Connect
                    && login.form.remember
                    && login.form.remember_password
                    && password.is_empty()
                {
                    login.form.status =
                        Some(Err("Digite uma senha ou desmarque Salvar senha.".into()));
                    return;
                }
                let ctx = ctx.clone();
                login.form.status = None;
                let session_password = (purpose == LoginPurpose::Connect
                    && !(login.form.remember && login.form.remember_password))
                    .then(|| Zeroizing::new(password.clone()));
                let session =
                    Session::connect(profile.clone(), password, move || ctx.request_repaint());
                login.pending = Some(PendingLogin {
                    session,
                    profile,
                    purpose,
                    session_password,
                });
            }
            None => {}
        }
    }

    pub fn execute(&mut self, all: bool) {
        self.execute_checked(all, None);
    }

    pub(crate) fn execute_checked(&mut self, all: bool, approved: Option<(Id, Id, &str)>) {
        let (engine, legacy) = self
            .connection(self.tab().and_then(|tab| tab.connection))
            .map(|c| (c.profile.engine, c.profile.oracle_legacy))
            .unwrap_or_default();
        let Some(tab) = self.tab_mut() else { return };
        if tab.running() || !tab.sql_tab() {
            return;
        }
        tab.editor.dismiss_completion();
        if tab.grid.dirty() {
            self.notice = Some(
                "Salve ou reverta as alterações da grade antes de executar outra consulta.".into(),
            );
            return;
        }
        tab.editor.set_dialect(engine, legacy);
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
        let Some(id) = tab.connection else {
            self.choose(ChooseAction::Execute(all));
            return;
        };
        // An approval is valid only for the exact selection, tab and profile shown.
        if let Some(expected) = approved {
            if expected != (tab_id, id, sql.as_str()) {
                self.notice = Some("O SQL ou o destino mudou. Revise e execute novamente.".into());
                return;
            }
        } else if let Some(warning) = sql_editor::execution_warning(engine, &sql).or_else(|| {
            self.connection(Some(id)).filter(|c| c.profile.production)
                .map(|_| "Ambiente de produção. Confira o destino e o trecho de SQL que será executado.")
        }) {
            self.dialog = Some(Dialog::ConfirmWrite {
                warning,
                tab: tab_id,
                connection: id,
                sql,
                script: all,
            });
            return;
        }
        if self
            .tabs
            .iter()
            .any(|t| t.connection == Some(id) && t.running())
        {
            self.notice = Some("Aguarde a consulta em andamento nesta conexão.".into());
            return;
        }
        if !self.connect(id) {
            return;
        }
        if self
            .connection(Some(id))
            .and_then(|c| c.live.as_ref())
            .is_none_or(|l| l.loading || l.activity.pending.is_some())
        {
            let tab = self.tab_mut().unwrap();
            tab.output = Output::Waiting { sql, script: all };
            tab.collapsed = false;
            return;
        }
        self.send_sql(tab_id, sql, all);
    }

    fn send_sql(&mut self, tab_id: Id, sql: String, script: bool) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        let conn = tab.connection;
        let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| Some(c.id) == conn)
            .and_then(|c| c.live.as_mut())
        else {
            return;
        };
        let command = match &tab.object {
            None if script && live.session.engine == database::Engine::PostgreSql => {
                Command::GridScript(sql.clone())
            }
            None => Command::GridQuery(sql.clone()),
            Some(o) if o.all_rows() => Command::GridQuery(sql.clone()),
            Some(o) if o.data_page() => Command::TableData(sql.clone()),
            Some(_) => Command::Execute(sql.clone()),
        };
        if let Err(e) = live.session.send(command) {
            tab.output = Output::Error(e);
            return;
        }
        live.running = Some(tab_id);
        if tab.sql_tab() && sql.len() <= 256 * 1024 {
            self.history
                .insert(0, HistoryEntry::new(conn, live.activity.number, sql));
            self.history.truncate(40);
        }
        tab.output = Output::Running(Instant::now());
        tab.set = 0;
        tab.grid = DataGrid::default();
        tab.messages = false;
        tab.collapsed = false;
        self.notice = None;
    }
    pub fn cancel(&mut self) {
        if let Some(tab) = self.tab_mut()
            && tab.fetch.is_some()
        {
            if let Output::Finished(result) = &mut tab.output
                && result.cursor.is_some()
            {
                if tab.object.as_ref().is_some_and(|o| o.all_rows()) {
                    result.cursor = None;
                    result.truncated = true;
                    tab.grid.failed(
                        "Leitura interrompida. A grade contém as linhas já recebidas.".into(),
                        false,
                    );
                }
                tab.fetch = None;
                return;
            }
            // A late cancel should also stop scheduling subsequent batches.
            tab.fetch = Some(Fetch::Next);
        }
        if self
            .tab()
            .is_some_and(|t| t.design.as_ref().is_some_and(|f| f.pending()))
        {
            self.stop_design();
            return;
        }
        if let Some(tab) = self.tab_mut()
            && tab.saving == Some(Saving::Waiting)
        {
            tab.saving = None;
            return;
        }
        if let Some(tab) = self.tab_mut()
            && matches!(tab.output, Output::Waiting { .. })
        {
            tab.output = Output::Idle;
            return;
        }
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
            if !live.busy() {
                self.notice = live.refresh().err();
            }
        } else {
            self.connect(id);
        }
    }

    pub(crate) fn open_relation(&mut self, id: Id, oid: u32) {
        self.pending_relation = None;
        if !self.connect(id) {
            return;
        }
        let live = self.connection(Some(id)).and_then(|c| c.live.as_ref());
        if let Some(spec) = live.and_then(|l| explorer::ObjectSpec::relation(&l.catalog, oid)) {
            self.open_object(id, spec, None);
        } else {
            // A reconnect loads the catalog automatically. A live connection
            // may still have the snapshot from before the FK was created.
            let refresh = live.is_some_and(|l| !l.busy());
            self.pending_relation = Some((id, oid));
            if refresh {
                self.refresh(id);
            }
        }
    }

    pub(crate) fn grid_request(&mut self) {
        let Some(tab) = self.tab_mut() else { return };
        match tab.grid.take_request() {
            Some(GridRequest::OpenTable(oid)) => {
                if let Some(id) = tab.connection {
                    self.open_relation(id, oid);
                }
            }
            Some(GridRequest::Save) => {
                let Some(id) = tab.connection else { return };
                if tab.running() || !self.connect(id) {
                    return;
                }
                self.tab_mut().unwrap().saving = Some(Saving::Waiting);
                self.notice = None;
                self.ctx.request_repaint();
            }
            Some(GridRequest::Export(scope)) => self.begin_export(scope),
            None => {}
        }
    }

    pub(crate) fn save_active(&mut self) {
        if self.tab().is_some_and(|t| t.design.is_some()) {
            self.save_design(false);
        } else if let Some(tab) = self.tab_mut()
            && tab.grid.dirty()
        {
            if tab.saving.is_none() {
                tab.messages = false;
                tab.collapsed = false;
                tab.grid.review();
            }
        } else {
            self.save_file(false);
        }
    }

    fn poll_cursors(&mut self) {
        for tab in &mut self.tabs {
            let Output::Finished(result) = &mut tab.output else {
                continue;
            };
            let Some(handle) = &result.cursor else {
                continue;
            };
            if handle.lease.is_closed() {
                result.cursor = None;
                result.truncated = true;
                result.notices.push_str("\nCursor encerrado por inatividade ou por outra operação na sessão. Execute a consulta novamente para ler mais linhas.");
                tab.fetch = None;
                continue;
            }
            if tab.fetch.is_none() {
                continue;
            }
            let Some(live) = self
                .connections
                .iter_mut()
                .find(|c| Some(c.id) == tab.connection)
                .and_then(|c| c.live.as_mut())
            else {
                tab.finish_fetch(Err("A conexão foi encerrada.".into()));
                continue;
            };
            if live.busy() {
                continue;
            }
            let cursor = result.cursor.take().unwrap();
            match live.session.send(Command::FetchRows(cursor)) {
                Ok(()) => live.running = Some(tab.id),
                Err(err) => tab.finish_fetch(Err(err)),
            }
        }
    }

    pub fn poll(&mut self) {
        self.poll_cursors();
        let mut failed_login = None;
        let mut designed = Vec::new();
        for conn in &mut self.connections {
            if let Some(event) = conn.connecting.as_ref().and_then(Session::try_recv) {
                let session = conn.connecting.take().unwrap();
                match event {
                    Event::Connected(info) => {
                        let mut live = Live::new(session, info, &conn.profile);
                        if let Err(e) = live.refresh() {
                            self.notice = Some(e);
                        }
                        conn.live = Some(live);
                    }
                    Event::Disconnected(err) | Event::Error(err) => {
                        conn.open = false;
                        if self.dialog.is_none() && failed_login.is_none() {
                            failed_login = Some((conn.id, err));
                        } else {
                            self.notice = Some(format!("{} · {err}", conn.profile.name));
                        }
                    }
                    _ => unreachable!("expected login response"),
                }
            }
            let Some(live) = &mut conn.live else { continue };
            while let Some(mut event) = live.session.try_recv() {
                if let Some(Dialog::Export(export)) = &mut self.dialog
                    && export.receive(live, &mut event)
                {
                    continue;
                }
                if let Some(request) = live.activity.pending.take() {
                    if let Err(error) = live.transaction_response(request, &event) {
                        if request != TxRequest::Inspect {
                            self.dialog = None;
                            self.notice = Some(format!(
                                "{} · Confira o resultado no servidor antes de repetir a operação. {error}",
                                conn.profile.name
                            ));
                        } else if matches!(self.dialog, Some(Dialog::CheckingExit(_)))
                            && matches!(event, Event::Disconnected(_))
                        {
                            self.dialog = Some(Dialog::ExitTransaction(format!(
                                "Não foi possível verificar a sessão {}. Sair pode descartar alterações pendentes. {error}",
                                conn.profile.name
                            )));
                        }
                    }
                    if !matches!(event, Event::Disconnected(_)) {
                        continue;
                    }
                }
                live.loading = false;
                // A failed statement in a shared PostgreSQL transaction can
                // leave it aborted even if it came from an inspector or DDL.
                if matches!(event, Event::Error(_)) {
                    live.activity.inspect_after_refresh = true;
                }
                if let Some(id) = live.designing
                    && let Some(tab) = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == id && t.connection == Some(conn.id))
                    && let Some(form) = tab.design.as_mut()
                {
                    if let Event::Finished(result) = &mut event {
                        tab.maintenance_log = (!result.notices.is_empty())
                            .then(|| (form.title().into(), std::mem::take(&mut result.notices)));
                    }
                    if crate::designer::receive(live, form, &event) {
                        designed.push((conn.id, id));
                    }
                    if !matches!(event, Event::Catalog(_) | Event::Disconnected(_)) {
                        continue;
                    }
                }
                let tab = live
                    .running
                    .take()
                    .and_then(|id| self.tabs.iter_mut().find(|t| t.id == id));
                if let Some(t) = &tab
                    && (t.sql_tab() || t.saving.is_some() || matches!(event, Event::Error(_)))
                    && !matches!(event, Event::Disconnected(_))
                {
                    if !live.activity.tabs.contains(&t.id) {
                        live.activity.tabs.push(t.id);
                    }
                    live.activity.inspect_after_refresh = true;
                }
                if tab
                    .as_ref()
                    .is_some_and(|t| t.sql_tab() && matches!(t.output, Output::Running(_)))
                {
                    HistoryEntry::finish(&mut self.history, live.activity.number, &event);
                }
                match event {
                    Event::Catalog(cat) => {
                        for tab in self
                            .tabs
                            .iter_mut()
                            .filter(|t| t.connection == Some(conn.id))
                        {
                            tab.editor.dismiss_completion();
                            tab.sync_object(&cat);
                        }
                        live.catalog = cat;
                    }
                    Event::Finished(mut result) => {
                        if let Some(tab) = tab {
                            if tab.fetch.is_some() {
                                tab.finish_fetch(Ok(result));
                                self.ctx.request_repaint();
                                continue;
                            }
                            if tab.object.as_ref().is_some_and(|o| o.fetching) {
                                tab.finish_more(Ok(result));
                                continue;
                            }
                            if tab.sql_tab() || tab.object.as_ref().is_some_and(|o| o.data_page()) {
                                result.retain_grid();
                            }
                            if result.cursor.is_some()
                                && tab.object.as_ref().is_some_and(|o| o.all_rows())
                            {
                                tab.fetch = Some(Fetch::All);
                                self.ctx.request_repaint();
                            }
                            tab.output = if let Some(object) = &mut tab.object
                                && let Err(err) = object.receive(&mut result)
                            {
                                Output::Error(err)
                            } else {
                                Output::Finished(result)
                            };
                            if tab.refresh_after_success
                                && let Err(error) = live.refresh()
                            {
                                self.notice = Some(error);
                            }
                        }
                    }
                    Event::GridSaved(saved) => {
                        if let Some(tab) = tab {
                            tab.saving = None;
                            if let Output::Finished(result) = &mut tab.output {
                                tab.grid.applied(&mut result.sets[tab.set], saved);
                            }
                        }
                    }
                    Event::GridSaveUncertain(err) => {
                        if let Some(tab) = tab {
                            tab.saving = None;
                            tab.grid.failed(err, true);
                        }
                    }
                    Event::Error(err) => {
                        if let Some(tab) = tab {
                            if tab.fetch.is_some() {
                                tab.finish_fetch(Err(err));
                            } else if tab.object.as_ref().is_some_and(|o| o.fetching) {
                                tab.finish_more(Err(err));
                            } else if tab.saving.take().is_some() {
                                tab.grid.failed(err, false);
                            } else {
                                tab.output = Output::Error(err);
                            }
                        } else {
                            self.notice = Some(format!("{} · {err}", conn.profile.name));
                        }
                    }
                    Event::Disconnected(err) => {
                        if let Some(tab) = tab {
                            if tab.fetch.is_some() {
                                tab.finish_fetch(Err(err.clone()));
                            } else if tab.object.as_ref().is_some_and(|o| o.fetching) {
                                tab.finish_more(Err(err.clone()));
                            } else if tab.saving.take().is_some() {
                                tab.grid.failed("A conexão caiu durante a gravação. Confira os dados no banco antes de fazer novas alterações.".into(),true);
                            } else {
                                tab.output = Output::Error(format!(
                                    "{err} Confira o resultado antes de reenviar o comando."
                                ));
                            }
                        }
                        self.notice = Some(format!(
                            "{} · {err} A sessão foi encerrada.",
                            conn.profile.name
                        ));
                        conn.disconnect(&mut self.tabs);
                        break;
                    }
                    Event::Connected(_)
                    | Event::Databases(_)
                    | Event::TransactionOpen(_)
                    | Event::TransactionAborted => {}
                    Event::Sessions(_) | Event::SessionControlled | Event::SessionPlan(_) => {
                        unreachable!("monitor response on the editor connection")
                    }
                }
            }
            if let Some(live) = &mut conn.live
                && !live.busy()
                && live.activity.inspect_after_refresh
            {
                live.activity.inspect_after_refresh = false;
                if live.transaction_request(TxRequest::Inspect).is_err() {
                    live.activity.transaction = Transaction::Unknown;
                }
            }
        }
        self.poll_session_monitors();
        for (conn, tab) in designed {
            self.finish_design(conn, tab);
        }
        if let Some((id, oid)) = self.pending_relation {
            let conn = self.connection(Some(id));
            let live = conn.and_then(|c| c.live.as_ref());
            if !conn.is_some_and(|c| c.connecting.is_some()) && !live.is_some_and(Live::busy) {
                let spec = live.and_then(|l| explorer::ObjectSpec::relation(&l.catalog, oid));
                let connected = live.is_some();
                self.pending_relation = None;
                if let Some(spec) = spec {
                    self.open_object(id, spec, None);
                } else if connected {
                    self.notice = Some("Tabela indisponível no catálogo desta conexão.".into());
                }
            }
        }
        if let Some((id, error)) = failed_login {
            self.login(Some(id));
            if let Some(Dialog::Login(login)) = &mut self.dialog {
                login.form.status = Some(Err(error));
            }
        }

        // Keep the original result and pending edits until the provider confirms
        // the batch. Never submit an already sent batch after reconnecting.
        for tab in self
            .tabs
            .iter_mut()
            .filter(|t| t.saving == Some(Saving::Waiting))
        {
            let Some(conn) = self
                .connections
                .iter_mut()
                .find(|c| Some(c.id) == tab.connection)
            else {
                continue;
            };
            if conn.connecting.is_some() || conn.live.as_ref().is_some_and(Live::busy) {
                continue;
            }
            tab.saving = None;
            let Some(live) = &mut conn.live else {
                tab.grid.failed(
                    "Falha ao conectar. As alterações não foram enviadas.".into(),
                    false,
                );
                continue;
            };
            if let Output::Finished(result) = &tab.output
                && let Some(Ok(target)) = &result.grid
                && let Some(batch) = tab.grid.batch(&result.sets[tab.set], target)
            {
                match live.session.send(Command::SaveGrid(batch)) {
                    Ok(()) => {
                        live.running = Some(tab.id);
                        tab.saving = Some(Saving::Sent);
                    }
                    Err(err) => tab.grid.failed(err, false),
                }
            }
        }

        // Only unsent SQL can wait. Consume it once on the originating tab,
        // even if the user has changed tabs while the catalog was loading.
        for i in 0..self.tabs.len() {
            let tab = &self.tabs[i];
            if !matches!(tab.output, Output::Waiting { .. }) {
                continue;
            }
            let id = tab.id;
            let conn = self.connection(tab.connection);
            if conn
                .is_some_and(|c| c.connecting.is_some() || c.live.as_ref().is_some_and(Live::busy))
            {
                continue;
            }
            if conn.is_none_or(|c| c.live.is_none()) {
                self.tabs[i].output =
                    Output::Error("Falha ao conectar. O SQL não foi enviado.".into());
            } else if let Output::Waiting { sql, script } =
                std::mem::replace(&mut self.tabs[i].output, Output::Idle)
            {
                self.send_sql(id, sql, script);
            }
        }
    }
}

/// Called only after authentication, never for Testar. A failed settings write
/// must leave the previous credential valid and remove the newly staged one.
fn commit_profile(
    previous: Option<&Profile>,
    profile: &mut Profile,
    form: &ConnectionForm,
    write: impl FnOnce(&Profile) -> Result<(), String>,
) -> Result<Option<String>, String> {
    let keep_password = form.remember && form.remember_password;
    let replace = keep_password && !form.password.is_empty();
    if !keep_password {
        profile.credential_id = None;
    } else if replace {
        profile.credential_id = Some(credentials::save(profile, &form.password)?);
    }
    if (form.remember || previous.is_some())
        && let Err(error) = write(profile)
    {
        if replace && let Err(cleanup) = credentials::delete(profile) {
            return Err(format!("{error} {cleanup}"));
        }
        return Err(error);
    }
    if let Some(old) = previous
        && old.credential_id.is_some()
        && old.credential_id != profile.credential_id
    {
        return Ok(credentials::delete(old).err());
    }
    Ok(None)
}

fn same_driver(a: &Profile, b: &Profile) -> bool {
    a.engine == b.engine
        && (a.engine != database::Engine::Oracle
            || (a.oracle_sid == b.oracle_sid
                && a.oracle_legacy == b.oracle_legacy
                && (!a.oracle_legacy || a.oracle_client_dir == b.oracle_client_dir)))
}

fn same_target(a: &Profile, b: &Profile) -> bool {
    same_driver(a, b)
        && a.host == b.host
        && a.database == b.database
        && a.user == b.user
        && a.port == b.port
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod provider_tests;

#[cfg(test)]
mod tests {
    use super::*;

    // Match the desktop's serialized access to Windows Credential Manager.
    #[cfg(windows)]
    static VAULT_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn displays_connection_times_in_milliseconds() {
        assert_eq!(milliseconds(Duration::from_micros(460)), "0.5 ms");
        assert_eq!(milliseconds(Duration::from_millis(1234)), "1234.0 ms");
    }

    #[test]
    fn oracle_sid_driver_and_client_path_cannot_retarget_open_tabs() {
        let mut a = Profile {
            engine: database::Engine::Oracle,
            database: "ORCL".into(),
            ..Default::default()
        };
        let mut b = a.clone();
        b.oracle_sid = true;
        assert!(!same_target(&a, &b));
        assert_eq!(target_kind(&b), "SID");
        b.oracle_sid = false;
        b.oracle_legacy = true;
        assert!(!same_target(&a, &b));
        a.oracle_legacy = true;
        assert!(same_target(&a, &b));
        b.oracle_client_dir = r"C:\oracle\instantclient_11_2".into();
        assert!(!same_target(&a, &b));
        assert_eq!(profile_driver(&b), "Oracle legado");
    }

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
                ..Default::default()
            }),
        )
    }

    #[test]
    fn production_and_manual_oracle_ddl_require_explicit_approval_before_login() {
        let mut app = offline();
        app.connections[0].profile.production = true;
        app.connections[1].profile.engine = database::Engine::Oracle;
        app.new_tab(None, "SELECT 1".into(), Some(0));
        app.execute(false);
        assert!(
            matches!(app.dialog.take(),Some(Dialog::ConfirmWrite { connection:0,warning,.. }) if warning.contains("produção"))
        );
        app.new_tab(None, "ALTER TABLE test ADD value NUMBER".into(), Some(1));
        app.execute(true);
        assert!(
            matches!(app.dialog.take(),Some(Dialog::ConfirmWrite { connection:1,warning,.. }) if warning.contains("Oracle"))
        );
        assert!(app.history.is_empty());
    }

    #[test]
    fn unfiltered_selection_requires_new_approval_after_edits_or_profile_changes() {
        let mut app = offline();
        app.new_tab(None, "DELETE FROM t WHERE id = 5".into(), Some(0));
        app.tab_mut().unwrap().editor.restore_selection([0, 13]);
        app.execute(false);
        let Some(Dialog::ConfirmWrite {
            tab,
            connection,
            sql,
            script,
            ..
        }) = app.dialog.take()
        else {
            panic!("expected confirmation for partial selection");
        };
        assert_eq!(sql, "DELETE FROM t");
        app.tab_mut().unwrap().connection = Some(1);
        app.execute_checked(script, Some((tab, connection, &sql)));
        assert!(app.dialog.is_none() && app.notice.take().unwrap().contains("mudou"));
        app.tab_mut().unwrap().connection = Some(0);
        app.tab_mut().unwrap().editor = SqlEditor::new("DELETE FROM u");
        app.execute_checked(script, Some((tab, connection, &sql)));
        assert!(app.dialog.is_none() && app.notice.take().unwrap().contains("mudou"));
        assert!(app.history.is_empty());
    }

    #[test]
    fn backup_tools_require_a_connected_profile() {
        for restore in [false, true] {
            let mut app = offline();
            assert!(app.connections[1].utility_password().is_err());
            app.open_backup(1, restore);
            assert!(
                matches!(app.dialog, Some(Dialog::Login(ref login)) if login.existing == Some(1))
            );
        }
    }

    #[test]
    fn opening_another_database_preserves_the_original_tab_and_credential_binding() {
        let mut app = offline();
        app.connections[0].profile.show_all_databases = true;
        app.connections[0].profile.credential_id = Some("original".into());
        app.connections[0].profile.ca_file = "empresa.pem".into();
        app.new_tab(None, "SELECT 1".into(), Some(1));
        app.open_database(0, "Estoque");
        let Some(Dialog::Login(login)) = &app.dialog else {
            panic!("expected new login")
        };
        assert_eq!(login.existing, None);
        assert_eq!(login.form.profile.database, "Estoque");
        assert_eq!(login.form.profile.ca_file, "empresa.pem");
        assert!(login.form.profile.credential_id.is_none() && !login.form.remember);
        assert_eq!(app.tab().unwrap().connection, Some(1));
        app.connections[0].profile.ca_file.clear();
        app.open_database(0, "Compras");
        assert!(matches!(app.dialog, Some(Dialog::Login(ref l)) if l.existing == Some(1)));
        assert_eq!(app.tabs.len(), 1);
    }

    #[test]
    fn profile_only_never_persists_the_typed_password() {
        let mut profile = offline().connections[0].profile.clone();
        let mut form = ConnectionForm::new(profile.clone(), true);
        form.password = "dummy password".into();
        commit_profile(None, &mut profile, &form, |p| {
            assert!(p.credential_id.is_none());
            Ok(())
        })
        .unwrap();
        form.remember = false;
        form.remember_password = true;
        commit_profile(None, &mut profile, &form, |_| {
            panic!("temporary profile written")
        })
        .unwrap();
        assert!(profile.credential_id.is_none());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Creates and removes a temporary credential in Windows Credential Manager"]
    fn missing_vault_entry_can_be_saved_again_after_reopening() {
        let _guard = VAULT_TEST.lock().unwrap();
        let mut app = offline();
        let mut saved = app.connections[0].profile.clone();
        saved.credential_id = Some(credentials::save(&saved, "temporary").unwrap());
        credentials::delete(&saved).unwrap();
        app.connections[0].profile = saved.clone();
        app.use_profile(0, ChooseAction::Connect);
        assert!(app.connections[0].connecting.is_none());
        assert!(!app.connections[0].open);
        let Some(Dialog::Login(login)) = &mut app.dialog else {
            panic!("missing login dialog");
        };
        assert!(!login.form.using_saved_password());
        assert!(login.form.remember_password && matches!(login.form.status, Some(Err(_))));
        login.form.password = "replacement".into();
        let mut repaired = login.form.profile.clone();
        commit_profile(Some(&saved), &mut repaired, &login.form, |_| Ok(())).unwrap();
        let loaded = credentials::load(&repaired);
        credentials::delete(&repaired).unwrap();
        assert_eq!(loaded.unwrap(), "replacement");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "Creates and removes temporary credentials in Windows Credential Manager"]
    fn vault_rollback_and_opt_out() {
        let _guard = VAULT_TEST.lock().unwrap();
        struct Cleanup(Profile);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = credentials::delete(&self.0);
            }
        }
        let mut old = Cleanup(offline().connections[0].profile.clone());
        old.0.credential_id = Some(credentials::save(&old.0, "original").unwrap());
        let mut form = ConnectionForm::new(old.0.clone(), true);
        assert!(form.password.is_empty() && form.remember_password);
        form.password = "replacement".into();
        let mut new = Cleanup(old.0.clone());
        let result = commit_profile(Some(&old.0), &mut new.0, &form, |_| {
            Err("write failed".into())
        });
        assert!(result.is_err());
        assert_eq!(credentials::load(&old.0).unwrap(), "original");
        assert!(credentials::load(&new.0).is_err());
        commit_profile(Some(&old.0), &mut new.0, &form, |_| Ok(())).unwrap();
        assert!(credentials::load(&old.0).is_err());
        assert_eq!(credentials::load(&new.0).unwrap(), "replacement");
        form.remember_password = false;
        let mut cleared = new.0.clone();
        commit_profile(Some(&new.0), &mut cleared, &form, |_| Ok(())).unwrap();
        assert!(cleared.credential_id.is_none());
        assert!(credentials::load(&new.0).is_err());
    }
    #[test]
    fn tabs_follow_their_connection_and_prompt_when_no_password_is_saved() {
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
    fn explorer_scripts_use_clicked_profile_and_wait_for_execution() {
        let mut app = offline();
        app.new_tab(None, "SELECT 1;".into(), Some(0));
        let sql = "CREATE SCHEMA demo;";
        app.object_action(
            &app.ctx.clone(),
            1,
            explorer::Action::Editor {
                title: "Esquema".into(),
                sql: sql.into(),
                ddl: true,
            },
        );
        let tab = app.tab().unwrap();
        assert_eq!(tab.connection, Some(1));
        assert_eq!(tab.editor.text, sql);
        assert!(tab.refresh_after_success && matches!(tab.output, Output::Idle));
        assert_eq!(app.tabs[0].connection, Some(0));
        assert!(app.history.is_empty());
    }

    #[test]
    fn sessions_reopen_on_the_originating_profile_and_leave_sql_tabs_available() {
        let mut app = offline();
        app.new_tab(None, "SELECT 1".into(), Some(0));
        app.open_sessions(None, None);
        assert!(matches!(
            app.dialog.take(),
            Some(Dialog::Choose(ChooseAction::Sessions))
        ));
        app.use_profile(1, ChooseAction::Sessions);
        let manager = app.active;
        assert!(
            matches!(app.dialog.take(), Some(Dialog::Login(login)) if login.existing == Some(1))
        );
        app.object_action(&app.ctx.clone(), 0, explorer::Action::Sessions(None));
        assert_ne!(app.active, manager);
        app.object_action(&app.ctx.clone(), 1, explorer::Action::Sessions(Some(321)));
        assert_eq!(app.active, manager);
        assert_eq!(app.tabs.len(), 3);
        assert!(!app.tab().unwrap().sql_tab());
        assert_eq!(app.tabs[0].editor.text, "SELECT 1");
        assert!(app.history.is_empty());
    }

    #[test]
    fn multiple_profiles_require_an_explicit_target() {
        let mut app = offline();
        assert_eq!(app.selected, None);
        app.new_tab(None, "SELECT 1;".into(), None);
        assert!(matches!(
            app.dialog.take(),
            Some(Dialog::Choose(ChooseAction::Tab))
        ));
        app.execute(true);
        assert!(matches!(
            app.dialog.take(),
            Some(Dialog::Choose(ChooseAction::Execute(true)))
        ));
        app.use_profile(1, ChooseAction::Execute(true));
        assert_eq!(app.tab().unwrap().connection, Some(1));
        assert!(matches!(app.dialog, Some(Dialog::Login(ref login)) if login.existing == Some(1)));
        assert!(app.history.is_empty());
    }

    #[test]
    fn a_failed_connection_discards_any_unsent_query() {
        let mut app = offline();
        app.new_tab(None, "SELECT 1;".into(), Some(0));
        app.tab_mut().unwrap().output = Output::Waiting {
            sql: "SELECT 1;".into(),
            script: true,
        };
        app.poll();
        assert!(matches!(app.tab().unwrap().output, Output::Error(_)));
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

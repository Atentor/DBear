use crate::object::ObjectState;
use crate::provider::Session;
use data_grid::{DataGrid, GridRequest};
use database::{Catalog, Command, Event, Profile, QueryResult, ServerInfo};
use explorer::Tree;
use settings::{FontPreferences, Settings, credentials};
use sql_editor::{EditorText, SqlEditor};
use std::{
    cell::RefCell,
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};
use ui::{ConnectAction, ConnectionForm};
use zeroize::Zeroizing;

#[path = "activity.rs"]
mod activity;
#[path = "admin/mod.rs"]
pub(crate) mod admin;
#[path = "catalog_reader.rs"]
mod catalog_reader;
#[path = "debugger/mod.rs"]
mod debugger;
#[cfg(test)]
#[path = "dialog_test.rs"]
mod dialog_test;
#[path = "font_dialog.rs"]
mod font_dialog;
#[path = "oracle_client_setup.rs"]
mod oracle_client_setup;
#[path = "parameters.rs"]
mod parameters;
#[path = "preferences.rs"]
mod preferences;
#[path = "query_progress.rs"]
mod query_progress;
#[path = "setup.rs"]
mod setup;
#[path = "shortcut_dialog.rs"]
mod shortcut_dialog;
use database::CatalogScope;
use query_progress::QueryProgress;
#[path = "csv_export.rs"]
mod csv_export;
#[path = "reconnect.rs"]
mod reconnect;
#[path = "recovery.rs"]
pub(crate) mod recovery;
#[path = "transfer/mod.rs"]
mod transfer;
pub use activity::{Activity, HistoryEntry, Transaction, TxRequest};
#[path = "script_file.rs"]
mod script_file;
#[cfg(any(
    all(windows, target_arch = "x86_64"),
    target_os = "linux",
    target_os = "macos"
))]
#[path = "update/mod.rs"]
pub(crate) mod update;
#[path = "workbench.rs"]
mod workbench;

pub type Id = u64;

const INACTIVE_EDITOR_CACHE_BYTES: usize = 24 * 1024 * 1024;
const SESSION_POLL_BUDGET: Duration = Duration::from_millis(2);

struct SqlDirty {
    text: Weak<String>,
    original: Weak<String>,
    changed: bool,
}

fn unused_accents(used: &HashSet<u32>) -> impl Iterator<Item = u32> + '_ {
    (0..theme::DBEAR_PROFILE_ACCENT).filter(|accent| !used.contains(accent))
}

pub(crate) fn profile_driver(profile: &Profile) -> &'static str {
    if profile.engine == database::Engine::Oracle && profile.oracle_legacy {
        "Oracle legado"
    } else {
        profile.engine.label()
    }
}

pub(crate) fn target_kind(profile: &Profile) -> &'static str {
    match profile.engine {
        database::Engine::PostgreSql | database::Engine::MySql | database::Engine::SqlServer => {
            "Banco"
        }
        database::Engine::Oracle if profile.oracle_sid => "SID",
        database::Engine::Oracle => "Serviço",
    }
}

pub fn milliseconds(duration: Duration) -> String {
    format!("{:.1} ms", duration.as_secs_f64() * 1000.)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct NavigationFocus {
    tab: Option<Id>,
    connection: Option<Id>,
}

pub struct Connection {
    pub id: Id,
    pub profile: Profile,
    pub(crate) bound_context: Option<database::WorkspaceContext>,
    pub saved: bool,
    reconnect: Option<Box<reconnect::Lost>>,
    pub connecting: Option<Session>,
    pub live: Option<Live>,
    pub open: bool,
    pub tree: Tree,
    pub(crate) filter: String,
    points: debugger::Points,
}

pub struct Live {
    health: reconnect::Health,
    editor_used: bool,
    // Keep manual credentials in memory across network loss until explicit disconnect.
    session_password: Option<Zeroizing<String>>,
    pub session: Session,
    pub info: ServerInfo,
    pub catalog: Catalog,
    pub(crate) oracle_context: Option<Result<database::OracleContext, String>>,
    pub(crate) definition_reads: Vec<crate::designer::definition::Pending>,
    pub(crate) script_reads: std::collections::VecDeque<crate::designer::definition::ScriptRead>,
    reader: catalog_reader::Reader,
    navigation_reader: catalog_reader::Reader,
    pub loading: bool,
    pub activity: Activity,
    pub designing: Option<Id>,
    pub running: Option<Id>,
    // The result is visible while transaction and catalog checks finish.
    finishing_tab: Option<Id>,
}

impl Live {
    fn new(mut session: Session, info: ServerInfo, profile: &Profile) -> Self {
        Self {
            health: Default::default(),
            editor_used: false,
            session_password: session.manual_password.take(),
            reader: Default::default(),
            navigation_reader: Default::default(),
            oracle_context: info.oracle_context.clone().map(Ok),
            definition_reads: Vec::new(),
            script_reads: Default::default(),
            catalog: Catalog {
                default_schema: info.schema.clone(),
                oracle_delegated_schema: session.engine == database::Engine::Oracle
                    && info.user != info.schema,
                partial: Some(Default::default()),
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
            finishing_tab: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
            || self.probing()
            || self.reading_script_on_session()
            || self.loading
                && matches!(
                    self.session.engine,
                    database::Engine::PostgreSql | database::Engine::SqlServer
                )
                && !self.reader.active()
            || self.activity.pending.is_some()
            || self.designing.is_some()
    }

    pub(crate) fn send_user(
        &mut self,
        tab: Id,
        command: Command,
        autocommit: bool,
    ) -> Result<(), String> {
        let replaces_definition = matches!(command, Command::ReplaceDefinition { .. });
        if matches!(
            command,
            Command::SaveGrid(_)
                | Command::ApplyDdl(_)
                | Command::ApplyTableDdl { .. }
                | Command::ReplaceDefinition { .. }
        ) {
            self.session
                .send_scoped(&self.info.context, command, Some(autocommit))?;
        } else {
            self.session.send_with_autocommit(command, autocommit)?;
        }
        // Include designer operations even when their successful response is
        // consumed by a catalog refresh before normal tab handling.
        self.activity.track(tab);
        self.editor_used |= replaces_definition;
        Ok(())
    }

    pub fn refresh(&mut self) -> Result<(), String> {
        if matches!(
            self.session.engine,
            database::Engine::Oracle | database::Engine::MySql
        ) {
            self.queue_oracle_refresh(true);
            return Ok(());
        }
        // PostgreSQL and SQL Server DDL may be uncommitted or depend on local temporary
        // objects, SET ROLE or search_path on the editor connection.
        self.session.send(Command::LoadCatalog)?;
        self.reader = Default::default();
        self.navigation_reader.restart_pending();
        self.loading = true;
        Ok(())
    }
}

impl Connection {
    pub(crate) fn worker_profile(&self) -> Profile {
        let mut profile = self.profile.clone();
        profile.expected_workspace = self
            .live
            .as_ref()
            .map(|l| l.info.context.workspace())
            .or(self.bound_context.as_ref())
            .cloned()
            .map(Box::new);
        profile
    }

    pub(crate) fn verify_context(&self, info: &ServerInfo) -> Result<(), String> {
        if self
            .bound_context
            .as_ref()
            .is_some_and(|expected| expected != info.context.workspace())
        {
            return Err(format!(
                "O usuário, banco ou schema retornado ao reconectar {} mudou. Abra um novo perfil para trabalhar nesse contexto.",
                self.profile.name
            ));
        }
        Ok(())
    }

    pub(crate) fn context_label(&self) -> String {
        let context = self
            .live
            .as_ref()
            .map(|l| l.info.context.workspace())
            .or(self.bound_context.as_ref());
        let (user, database, schema) = context.map_or(
            (
                &self.profile.user,
                &self.profile.database,
                &self.profile.schema,
            ),
            |c| (&c.user, &c.database, &c.schema),
        );
        let database = if database.is_empty() {
            &self.profile.database
        } else {
            database
        };
        let role = context
            .and_then(|c| c.effective_role.as_deref())
            .map_or(String::new(), |r| format!(" → {r}"));
        format!(
            "{user}{role} @ {database} · Schema {}",
            if schema.is_empty() { "—" } else { schema }
        )
    }

    pub(crate) fn disconnect(&mut self, tabs: &mut [Tab]) {
        self.reconnect = None;
        self.connecting = None;
        self.release_session(tabs, false);
    }

    fn release_session(&mut self, tabs: &mut [Tab], lost: bool) {
        if let Some(live) = &mut self.live {
            live.fail_refreshing_design(tabs, "Conexão encerrada.");
        }
        self.live = None;
        if lost {
            self.tree.invalidate_catalog();
        } else {
            self.tree.collapse_all();
        }
        self.open = false;
        for tab in tabs.iter_mut().filter(|t| t.connection == Some(self.id)) {
            if let Some(object) = &mut tab.object {
                object.session_closed();
            }
            if !lost || !matches!(tab.output, Output::Waiting { .. }) {
                tab.query_progress = None;
            }
            if !lost && matches!(tab.output, Output::Waiting { .. }) {
                tab.prepared = None;
                tab.output = Output::Idle;
            }
            if matches!(tab.fetch, Some(Fetch::Lobs | Fetch::LoadingLobs)) {
                tab.finish_fetch(Err("A conexão foi encerrada.".into()));
            }
            if let Output::Finished(result) = &mut tab.output {
                result.cursor = None;
                result.grid = Some(Err(
                    "Sessão encerrada. Execute a consulta novamente para editar.".into(),
                ));
            }
            tab.saving = None;
            if tab.grid.dirty() {
                tab.grid.failed(
                    "A sessão da grade foi encerrada. Recarregue os dados antes de salvar.".into(),
                    true,
                );
            }
            if tab.invalid_objects.is_some() {
                tab.invalid_objects = Some(Box::default());
            }
            if let Some(editor) = &mut tab.oracle_editor {
                editor.disconnect();
            }
            tab.editor.catalog_updated();
            tab.editor.dismiss_completion();
            if let Some(debugger) = tab.debugger.as_mut() {
                debugger.disconnect();
            }
        }
    }

    pub(crate) fn password_source(
        &self,
    ) -> Result<impl FnOnce() -> Result<Zeroizing<String>, String> + Send + 'static + use<>, String>
    {
        let live = self
            .live
            .as_ref()
            .ok_or("Conecte o perfil antes de continuar.")?;
        let profile = self.profile.clone();
        let manual = live.session_password.clone();
        Ok(move || {
            if profile.integrated_login() {
                Ok(Zeroizing::new(String::new()))
            } else if profile.credential_id.is_some() {
                credentials::load(&profile)
                    .map(Zeroizing::new)
                    .map_err(|_| {
                        "Senha salva indisponível. Desconecte e conecte novamente o perfil.".into()
                    })
            } else {
                manual.ok_or_else(|| {
                    "Desconecte e conecte novamente o perfil antes de continuar.".into()
                })
            }
        })
    }
    pub(crate) fn utility_password(&self) -> Result<String, String> {
        let mut secret = self.password_source()?()?;
        Ok(std::mem::take(&mut *secret))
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
    Lobs,
    LoadingLobs,
}

pub struct Tab {
    pub id: Id,
    pub name: String,
    pub(crate) custom_name: Option<String>,
    pub(crate) pinned: bool,
    pub connection: Option<Id>,
    pub(crate) detached: bool,
    pub object: Option<Box<ObjectState>>,
    pub sessions: Option<Box<crate::session_monitor::SessionMonitor>>,
    pub(crate) admin: Option<Box<admin::Center>>,
    pub(crate) invalid_objects: Option<Box<crate::invalid_objects::InvalidObjects>>,
    pub(crate) oracle_editor: Option<Box<crate::oracle_object_editor::OracleObjectEditor>>,
    pub(crate) script_origin: Option<Box<crate::designer::definition::ScriptOrigin>>,
    pub(crate) debugger: Option<Box<debugger::Debugger>>,
    pub design: Option<Box<crate::designer::Designer>>,
    pub editor: SqlEditor,
    pub path: Option<PathBuf>,
    // The immutable file baseline can also back the persisted workspace.
    pub original: Arc<String>,
    generated_sql: Option<Arc<String>>,
    expected: Option<Box<admin::Expected>>,
    sql_dirty: RefCell<Option<SqlDirty>>,
    pub output: Output,
    pub(crate) retrying: bool,
    prepared: Option<Box<parameters::Prepared>>,
    pub(crate) private_query: bool,
    pub(crate) query_progress: Option<Box<QueryProgress>>,
    pub defer_lobs: bool,
    pub grid: DataGrid,
    pub saving: Option<Saving>,
    pub fetch: Option<Fetch>,
    pub(crate) lob_export: Option<database::LobExport>,
    pub set: usize,
    pub maintenance_log: Option<(String, String)>,
    pub collapsed: bool,
    pub refresh_after_success: bool,
}

impl Tab {
    pub(crate) fn display_name(&self) -> &str {
        self.custom_name.as_deref().unwrap_or(&self.name)
    }

    pub(crate) fn mark_generated(&mut self) {
        self.generated_sql = Some(Arc::clone(&self.original));
    }

    fn pristine_generated(&self) -> bool {
        self.generated_sql
            .as_ref()
            .is_some_and(|source| self.editor.text.snapshot() == *source)
    }
    fn finish_fetch(&mut self, batch: Result<QueryResult, String>) {
        use crate::ui_diagnostics::{self, Stage};

        let mut timing = ui_diagnostics::measure(Stage::Grid);
        self.lob_export = None;
        let fetch = self.fetch.take();
        let all = fetch == Some(Fetch::All);
        let Output::Finished(result) = &mut self.output else {
            return;
        };
        let mut batch = match batch {
            Ok(batch) => batch,
            Err(err) if matches!(fetch, Some(Fetch::Lobs | Fetch::LoadingLobs)) => {
                result
                    .notices
                    .push_str(&format!("\nFalha ao carregar os LOBs. {err}"));
                return;
            }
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
        timing.work(batch.sets[0].rows.len(), batch.budget.bytes());
        result.retain_more(&mut batch);
        if let Some(handle) = batch.pending_lobs.take() {
            result.pending_lobs = Some(handle);
        }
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
        self.object.is_none()
            && self.design.is_none()
            && self.sessions.is_none()
            && self.admin.is_none()
            && self.invalid_objects.is_none()
            && self.oracle_editor.is_none()
            && self.debugger.is_none()
    }
    pub(crate) fn script_editor(&self) -> bool {
        self.sql_tab()
            || self.object.is_none() && self.oracle_editor.is_some()
            || self.object_script_page() && !self.original.is_empty()
    }
    pub(crate) fn can_save(&self) -> bool {
        self.script_editor()
            || self.grid.dirty()
            || self
                .design
                .as_ref()
                .is_some_and(|form| form.shortcut_save())
    }
    pub fn dirty(&self) -> bool {
        self.design.is_some() || self.sql_changed() || self.grid.dirty()
    }

    pub(crate) fn has_unsaved_database_changes(&self) -> bool {
        let set = match &self.output {
            Output::Finished(result) => result.sets.get(self.set),
            _ => None,
        };
        self.grid.has_unsaved_changes(set)
            || self
                .design
                .as_ref()
                .is_some_and(|form| form.has_unsaved_changes())
            || (self.object.is_some() || self.oracle_editor.is_some()) && self.sql_changed()
    }

    fn sql_changed(&self) -> bool {
        let text = self.editor.text.snapshot();
        if Arc::ptr_eq(&text, &self.original) {
            return false;
        }
        let mut cached = self.sql_dirty.borrow_mut();
        if let Some(state) = cached.as_ref()
            && state.text.as_ptr() == Arc::as_ptr(&text)
            && state.original.as_ptr() == Arc::as_ptr(&self.original)
        {
            return state.changed;
        }
        let changed = text != self.original;
        *cached = Some(SqlDirty {
            text: Arc::downgrade(&text),
            original: Arc::downgrade(&self.original),
            changed,
        });
        changed
    }
    pub fn running(&self) -> bool {
        self.design.as_ref().is_some_and(|form| form.pending())
            || self.saving.is_some()
            || self.fetch.is_some()
            || self.object.as_ref().is_some_and(|o| o.fetching)
            || matches!(self.output, Output::Waiting { .. } | Output::Running(_))
    }

    pub(crate) fn occupies_editor(&self) -> bool {
        self.running() && !self.design.as_ref().is_some_and(|form| form.refreshing())
    }

    pub(crate) fn compiling_oracle(&self) -> bool {
        self.recompiling_invalid_objects() || self.recompiling_oracle_object()
    }
}

pub struct Login {
    pub existing: Option<Id>,
    pub form: ConnectionForm,
    oracle_client_lookup: oracle_client_setup::Lookup,
    pending: Option<PendingLogin>,
    commit: Option<preferences::Commit>,
    check: Option<preferences::Job<()>>,
    unlock: Option<(Profile, LoginPurpose, preferences::Job<Zeroizing<String>>)>,
}

struct PendingLogin {
    session: Session,
    profile: Profile,
    purpose: LoginPurpose,
}

impl Login {
    fn authenticate(
        &mut self,
        ctx: &egui::Context,
        profile: Profile,
        purpose: LoginPurpose,
        password: String,
    ) {
        let ctx = ctx.clone();
        self.form.status = None;
        let mut target = profile.clone();
        if !(self.form.remember && self.form.remember_password) {
            target.credential_id = None;
        }
        let session = Session::connect(target, password, move || ctx.request_repaint());
        self.pending = Some(PendingLogin {
            session,
            profile,
            purpose,
        });
    }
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
    SqlWorkbench(Box<workbench::Panel>),
    Comparison(Box<admin::Comparison>),
    Fleet,
    CheckChange(Box<admin::Check>),
    RowReview(Box<admin::RowReview>),
    ReviewDesign(Id, database::SessionContext, String),
    Parameters(Box<parameters::Parameters>),
    Export(Box<csv_export::Export>),
    Transfer(Box<transfer::Transfer>),
    Backup(Box<crate::backup::BackupDialog>),
    MysqlBackup(Box<crate::backup::MysqlBackupDialog>),
    SqlServerBackup(Box<crate::backup::SqlServerBackup>),
    DataPump(Box<crate::backup::DataPumpDialog>),
    Choose(ChooseAction),
    Login(Box<Login>),
    Setup(Box<setup::Setup>),
    GettingStarted,
    About,
    Credits,
    Keymap(Box<shortcut_dialog::Draft>),
    Settings {
        auto_indent: bool,
        auto_pairs: bool,
    },
    Fonts(FontPreferences, theme::FontArea),
    Discard(Id),
    StopDebug(Id),
    CloseAllTabs(&'static str),
    RenameTab {
        id: Id,
        name: String,
        focus: bool,
    },
    Disconnect(Id),
    ForgetPassword(Id),
    Forgetting,
    Forget(Id),
    ConfirmWrite {
        origin: Option<database::SessionContext>,
        tab: Id,
        connection: Id,
        sql: String,
        script: bool,
        warning: &'static str,
    },
    CheckingExit(Instant),
    SavingWorkspace(bool),
    ExitTransaction(String),
    ResolveTransaction(Id),
    ConfirmTransaction(Id, TxRequest),
    Exit,
    ExitWithoutSaving(String),
}

pub struct App {
    snapshot: Option<admin::Snapshot>,
    pub(crate) ledger: admin::Ledger,
    tunnels: admin::Tunnels,
    pending_session: Option<admin::NewSession>,
    pub(crate) ctx: egui::Context,
    pub(crate) pointer: std::rc::Rc<PassivePointer>,
    #[cfg(any(
        all(windows, target_arch = "x86_64"),
        target_os = "linux",
        target_os = "macos"
    ))]
    pub(crate) updater: Option<update::Updater>,
    pub(crate) logo: crate::brand::Logo,
    pub connections: Vec<Connection>,
    pub selected: Option<Id>,
    pub tabs: Vec<Tab>,
    pub active: Option<Id>,
    pub(crate) navigation_revision: u64,
    pub(crate) tab_targets: Vec<(egui::Id, Id, crate::ui_diagnostics::TabSource)>,
    pub(crate) early_tab_click: Option<Id>,
    pub(crate) tab_press: Option<crate::workspace::TabPress>,
    inactive_editor_cache: VecDeque<(Id, usize)>,
    session_poll_start: usize,
    catalog_poll_start: usize,
    pub dialog: Option<Dialog>,
    oracle_client_installer: oracle_client_setup::Installer,
    pub notice: Option<String>,
    pub confirmation: Option<(String, Instant)>,
    parameter_values: settings::ParameterValues,
    sql_libraries: settings::SqlLibraries,
    closed_drafts: VecDeque<workbench::Draft>,
    query_locations: VecDeque<(Id, Option<Id>, [usize; 2])>,
    pub dark: bool,
    setup_completed: bool,
    pub(crate) fonts: FontPreferences,
    pub(crate) auto_indent: bool,
    pub(crate) auto_pairs: bool,
    pub(crate) postgres_bin: Option<PathBuf>,
    unbound_filter: String,
    pub sidebar: bool,
    pub(crate) layout: recovery::LayoutState,
    recovery: Option<recovery::Workspace>,
    pub reveal_tab: bool,
    pub exit: bool,
    pub history: Vec<HistoryEntry>,
    script_task: Option<script_file::Task>,
    writes: preferences::Writes,
    next_id: Id,
    pending_relation: Option<(Id, u32, NavigationFocus)>,
    pub(crate) settings_writer: Option<fn(&Settings) -> std::io::Result<()>>,
}

#[derive(Default)]
pub(crate) struct PassivePointer {
    /// Where motion leaves the current hit unchanged, in window pixels.
    pub area: std::cell::Cell<Option<egui::Rect>>,
}

impl PassivePointer {
    pub fn set_region(&self, region: egui::Rect, scale: f32) {
        self.area.set(Some(egui::Rect::from_min_max(
            region.min * scale,
            region.max * scale,
        )));
    }
}

impl App {
    pub(crate) fn saving_script(&self, id: Id) -> bool {
        self.script_task
            .as_ref()
            .is_some_and(|task| task.saving == Some(id))
    }
    pub fn new(ctx: &egui::Context, settings: std::io::Result<Settings>) -> Self {
        let notice = settings
            .as_ref()
            .err()
            .map(|e| format!("Configurações indisponíveis. Gravação suspensa. {e}"));
        let mut settings = settings.unwrap_or_default();
        let keys = shortcuts::Bindings::from_map(&settings.shortcuts);
        let key_warning = keys
            .as_ref()
            .err()
            .map(|e| format!("{e} Usando os atalhos padrão."));
        shortcuts::install(ctx, keys.unwrap_or_default());
        if let Some(first) = settings.profiles.first_mut() {
            first.accent = Some(theme::DBEAR_PROFILE_ACCENT);
        }
        let mut used_accents = HashSet::new();
        for profile in &mut settings.profiles {
            if let Some(accent) = profile.accent
                && !used_accents.insert(accent)
            {
                profile.accent = None;
            }
        }
        let mut available = unused_accents(&used_accents);
        for profile in &mut settings.profiles {
            if profile.accent.is_none() {
                profile.accent = available.next();
            }
        }
        theme::install(ctx);
        theme::apply(ctx, settings.dark);
        theme::set_font_preferences(ctx, settings.fonts);
        let connections: Vec<_> = settings
            .profiles
            .into_iter()
            .enumerate()
            .map(|(i, profile)| Connection {
                bound_context: None,
                filter: String::new(),
                id: i as Id,
                profile,
                saved: true,
                reconnect: None,
                connecting: None,
                live: None,
                open: false,
                tree: Tree::default(),
                points: Default::default(),
            })
            .collect();
        let mut purge = false;
        for library in settings.sql_libraries.values_mut() {
            let n = library.entries.len();
            activity::trim(library);
            purge |= n != library.entries.len();
        }
        let mut writes = preferences::Writes::default();
        writes.dirty = purge;
        let ledger = admin::Ledger::load(settings.operation_history);
        let pending = ledger.pending();
        // Test harnesses can inject their own writer, but must never update
        // the account's real profile when the ledger schedules a background save.
        #[cfg(test)]
        let writer: fn(&Settings) -> std::io::Result<()> = |_| Ok(());
        #[cfg(not(test))]
        let writer = Settings::save;
        Self {
            ctx: ctx.clone(),
            pointer: Default::default(),
            snapshot: None,
            tunnels: Default::default(),
            ledger,
            pending_session: None,
            #[cfg(any(
                all(windows, target_arch = "x86_64"),
                target_os = "linux",
                target_os = "macos"
            ))]
            updater: update::Updater::for_release(),
            logo: crate::brand::Logo::new(ctx),
            script_task: None,
            oracle_client_installer: Default::default(),
            writes,
            next_id: connections.len() as Id,
            pending_relation: None,
            selected: (connections.len() == 1).then_some(0),
            connections,
            tabs: vec![],
            active: None,
            navigation_revision: 0,
            tab_targets: Vec::new(),
            early_tab_click: None,
            tab_press: None,
            inactive_editor_cache: VecDeque::new(),
            session_poll_start: 0,
            catalog_poll_start: 0,
            dialog: None,
            settings_writer: notice.is_none().then_some(writer),
            notice: notice.or(settings.private_warning).or(key_warning),
            confirmation: (pending > 0).then(|| {
                (
                    format!(
                        "{pending} pendências de conferência em Consulta → Inventário de conexões."
                    ),
                    Instant::now(),
                )
            }),
            parameter_values: settings.parameter_values,
            sql_libraries: settings.sql_libraries,
            closed_drafts: VecDeque::new(),
            query_locations: VecDeque::new(),
            dark: settings.dark,
            setup_completed: settings.setup_completed,
            fonts: settings.fonts,
            auto_indent: settings.auto_indent,
            auto_pairs: settings.auto_pairs,
            postgres_bin: settings.postgres_bin,
            unbound_filter: String::new(),
            sidebar: true,
            layout: Default::default(),
            recovery: None,
            reveal_tab: false,
            exit: false,
            history: Vec::new(),
        }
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
    fn navigation_focus(&self) -> NavigationFocus {
        NavigationFocus {
            tab: self.active,
            connection: self.selected,
        }
    }

    pub(crate) fn filter(&self) -> &str {
        self.connection(self.selected)
            .map_or(&self.unbound_filter, |c| &c.filter)
    }

    pub(crate) fn filter_mut(&mut self) -> &mut String {
        self.connections
            .iter_mut()
            .find(|c| Some(c.id) == self.selected)
            .map_or(&mut self.unbound_filter, |c| &mut c.filter)
    }

    pub fn connection(&self, id: Option<Id>) -> Option<&Connection> {
        self.connections.iter().find(|c| Some(c.id) == id)
    }

    pub(crate) fn connection_read_only(&self, id: Id) -> bool {
        self.connection(Some(id))
            .is_some_and(|c| c.profile.read_only)
    }

    pub(crate) fn toggle_connection_read_only(&mut self, id: Id) {
        let Some(index) = self.connections.iter().position(|c| c.id == id) else {
            return;
        };
        let conn = &self.connections[index];
        let enable = !conn.profile.read_only;
        if enable {
            let mut tabs = self.tabs.iter().filter(|tab| tab.connection == Some(id));
            if !self.can_change_autocommit(conn)
                || tabs.clone().any(|tab| {
                    tab.debug_active() || tab.compiling_oracle() || tab.running_session_action()
                })
            {
                self.notice = Some("Conclua as operações e a transação deste perfil antes de ativar o modo somente leitura.".into());
                return;
            }
            if tabs.any(|tab| tab.grid.dirty()) {
                self.notice = Some("Salve ou reverta as alterações da grade antes de ativar o modo somente leitura.".into());
                return;
            }
        }
        self.connections[index].profile.read_only = enable;
        if let Some(live) = &self.connections[index].live {
            live.session.set_read_only(enable);
        }
        self.notice = None;
        if self.connections[index].saved {
            self.persist();
        }
    }

    pub fn new_tab(&mut self, name: Option<String>, sql: String, connection: Option<Id>) {
        let name = name.unwrap_or_else(|| {
            let used: HashSet<usize> = self
                .tabs
                .iter()
                .filter_map(|tab| tab.display_name().strip_prefix("Consulta ")?.parse().ok())
                .collect();
            // Prefer the new total. If that title is occupied, reuse a free number below it.
            let total = self.tabs.len() + 1;
            let number = (1..=total)
                .rev()
                .find(|number| !used.contains(number))
                .unwrap_or(total);
            format!("Consulta {number}")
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
    pub(crate) fn push_tab(
        &mut self,
        name: String,
        sql: String,
        connection: Option<Id>,
        object: Option<Box<ObjectState>>,
    ) -> &mut Tab {
        let sql = Arc::new(sql);
        self.push_tab_with_original(name, Arc::clone(&sql), sql, connection, object)
    }

    fn push_tab_with_original(
        &mut self,
        name: String,
        text: impl Into<EditorText>,
        original: Arc<String>,
        connection: Option<Id>,
        object: Option<Box<ObjectState>>,
    ) -> &mut Tab {
        let id = self.id();
        let mut editor = SqlEditor::new(text);
        if let Some(c) = self.connection(connection) {
            editor.set_dialect(c.profile.engine, c.profile.oracle_legacy);
        }
        self.tabs.push(Tab {
            id,
            name,
            custom_name: None,
            pinned: false,
            object,
            sessions: None,
            admin: None,
            invalid_objects: None,
            oracle_editor: None,
            script_origin: None,
            debugger: None,
            design: None,
            editor,
            original,
            generated_sql: None,
            expected: None,
            detached: false,
            sql_dirty: Default::default(),
            path: None,
            connection,
            output: Output::Idle,
            retrying: false,
            query_progress: None,
            prepared: None,
            private_query: false,
            defer_lobs: false,
            grid: DataGrid::default(),
            saving: None,
            fetch: None,
            lob_export: None,
            set: 0,
            maintenance_log: None,
            collapsed: false,
            refresh_after_success: false,
        });
        self.tabs.last_mut().unwrap()
    }
    pub fn activate(&mut self, id: Option<Id>) {
        self.focus_tab(id);
        if let Some(id) = self.tab().and_then(|t| t.connection)
            && self.connection(Some(id)).is_some_and(|c| {
                c.profile.can_login_integrated()
                    || c.profile.credential_id.is_some()
                    || c.can_resume()
            })
        {
            self.connect(id);
        }
    }

    pub(crate) fn focus_tab(&mut self, id: Option<Id>) {
        self.schedule_workspace();
        if self.active != id {
            self.navigation_revision = self.navigation_revision.wrapping_add(1);
            self.inactive_editor_cache
                .retain(|(cached, _)| Some(*cached) != id);
            if let Some(tab) = self.tab_mut() {
                tab.editor.deactivate_view();
                let bytes = tab.editor.view_cache_bytes();
                if bytes > 0 {
                    let old = tab.id;
                    self.inactive_editor_cache.push_back((old, bytes));
                }
            }
            self.trim_editor_cache(INACTIVE_EDITOR_CACHE_BYTES);
        }
        self.active = id;
        self.reveal_tab = true;
        if let Some(tab) = self.tab_mut().filter(|tab| tab.script_editor()) {
            tab.editor.request_focus();
        }
        if let Some(connection) = self.tab().and_then(|t| t.connection) {
            self.selected = Some(connection);
        }
    }

    fn trim_editor_cache(&mut self, budget: usize) {
        let mut bytes = self
            .inactive_editor_cache
            .iter()
            .map(|&(_, bytes)| bytes)
            .sum::<usize>();
        while bytes > budget
            && let Some((id, cost)) = self.inactive_editor_cache.pop_front()
        {
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id) {
                tab.editor.evict_view_cache();
            }
            bytes -= cost;
        }
    }
    pub fn cycle_tabs(&mut self, backwards: bool) {
        self.step_tabs(usize::from(!backwards), usize::from(backwards));
    }

    pub(crate) fn step_tabs(&mut self, forward: usize, backward: usize) {
        let count = self.tabs.len();
        if count == 0 {
            return;
        }
        let current = self.tabs.iter().position(|t| Some(t.id) == self.active);
        let start = current.unwrap_or(if forward > 0 { count - 1 } else { 0 });
        let next = (start + forward % count + count - backward % count) % count;
        if current != Some(next) {
            self.activate(Some(self.tabs[next].id));
        }
    }
    fn tab_close_blocker(&self, tab: &Tab) -> Option<&'static str> {
        if self.saving_script(tab.id) {
            Some("Aguarde a gravação do script antes de fechar a aba.")
        } else if tab.debug_active() {
            None
        } else if tab.compiling_oracle() {
            Some("Aguarde a conclusão da recompilação antes de fechar a aba.")
        } else if tab.controlling_session() {
            Some("Aguarde a resposta do servidor antes de fechar o gerenciador.")
        } else if tab.running() {
            Some("Cancele a consulta antes de fechar a aba.")
        } else {
            None
        }
    }

    pub(crate) fn close_all_tabs(&mut self, confirmed: bool) {
        let closable = || self.tabs.iter().filter(|tab| !tab.pinned);
        if let Some(message) = closable().find_map(|tab| self.tab_close_blocker(tab)) {
            self.notice = Some(message.into());
            return;
        }
        if !confirmed {
            let warning = match (
                closable().any(Tab::has_unsaved_database_changes),
                closable().any(Tab::debug_active),
            ) {
                (true, true) => Some(
                    "Fechar essas abas descarta as edições pendentes de dados e estruturas e interrompe as depurações em andamento.",
                ),
                (true, false) => {
                    Some("Fechar essas abas descarta as edições pendentes de dados e estruturas.")
                }
                (false, true) => Some("Fechar essas abas interrompe as depurações em andamento."),
                (false, false) => None,
            };
            if let Some(warning) = warning {
                self.dialog = Some(Dialog::CloseAllTabs(warning));
                return;
            }
        }
        let ids: Vec<_> = closable().map(|tab| tab.id).collect();
        for id in ids {
            self.close_tab(id, confirmed);
        }
    }

    pub(crate) fn toggle_tab_pin(&mut self, id: Id) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else {
            return;
        };
        let mut tab = self.tabs.remove(index);
        tab.pinned = !tab.pinned;
        let boundary = self.tabs.partition_point(|tab| tab.pinned);
        self.tabs.insert(boundary, tab);
        self.reveal_tab = true;
        self.schedule_workspace();
        self.ctx.request_repaint();
    }

    pub(crate) fn rename_tab(&mut self, id: Id, name: &str) {
        let name = name.trim();
        if !name.is_empty()
            && let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == id)
            && tab.display_name() != name
        {
            tab.custom_name = (tab.name != name).then(|| name.to_owned());
            self.schedule_workspace();
            self.ctx.request_repaint();
        }
    }

    pub fn close_tab(&mut self, id: Id, force: bool) {
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        if let Some(message) = self.tab_close_blocker(&self.tabs[index]) {
            self.notice = Some(message.into());
            return;
        }
        if self.tabs[index].debug_active() {
            if force {
                let debug = self.tabs[index].debugger.as_mut().unwrap();
                debug.close_when_stopped = true;
                debug.stop();
            } else {
                self.dialog = Some(Dialog::StopDebug(id));
            }
            return;
        }
        if !force && self.tabs[index].has_unsaved_database_changes() {
            self.dialog = Some(Dialog::Discard(id));
            return;
        }
        self.retain_closed_sql(index);
        self.tabs.remove(index);
        self.inactive_editor_cache
            .retain(|(cached, _)| *cached != id);
        if self.active == Some(id) {
            self.focus_tab(
                self.tabs
                    .get(index)
                    .or_else(|| self.tabs.last())
                    .map(|t| t.id),
            );
        } else {
            self.schedule_workspace();
        }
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
                        crate::provider::quick_sql_for(&c.profile, c.bound_context.as_ref(), query)
                            .into(),
                        Some(id),
                    );
                    self.tab_mut().unwrap().mark_generated();
                }
            }
            ChooseAction::Sessions => self.open_sessions(Some(id), None),
            ChooseAction::Refresh => self.refresh(id),
            ChooseAction::Connect => {
                self.sidebar = true;
                if let Some(tab) = self.tab_mut()
                    && tab.connection.is_none()
                    && !tab.detached
                {
                    tab.connection = Some(id);
                }
                self.connect(id);
            }
            ChooseAction::Tab | ChooseAction::Execute(_) => {
                let Some(tab) = self.tab_mut() else { return };
                if tab.running()
                    || !tab.sql_tab()
                    || tab.grid.dirty()
                    || tab.detached
                    || tab.connection.is_some_and(|bound| bound != id)
                {
                    return;
                }
                if tab.connection.is_none() {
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

    // Reuse a saved credential or the in-memory login after involuntary loss.
    // It never rewrites the profile, switches tabs or changes TLS.
    pub(crate) fn connect(&mut self, id: Id) -> bool {
        let Some(c) = self.connections.iter_mut().find(|c| c.id == id) else {
            return false;
        };
        if c.live.is_some() || c.connecting.is_some() {
            return true;
        }
        if !c.start_login(&self.ctx) {
            self.login(Some(id));
            return false;
        }
        self.notice = None;
        true
    }

    pub fn login(&mut self, id: Option<Id>) {
        let entry = self.connection(id);
        let profile = entry.map(|c| c.profile.clone()).unwrap_or_default();
        let remember = self.settings_writer.is_some() && entry.is_none_or(|c| c.saved);
        let check = profile.credential_id.is_some().then(|| {
            let target = profile.clone();
            preferences::Job::start(&self.ctx, move || credentials::check(&target))
        });
        let form = ConnectionForm::new(profile, remember);
        self.dialog = Some(Dialog::Login(Box::new(Login {
            existing: id,
            form,
            oracle_client_lookup: Default::default(),
            check,
            commit: None,
            unlock: None,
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
                    && c.profile.schema == origin.profile.schema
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
        let base = format!("{} / {name}", origin.profile.name);
        let mut profile = origin.profile.clone();
        profile.database = name.into();
        profile.schema.clear();
        self.new_workspace_login(profile, base);
    }

    pub(crate) fn open_schema_profile(&mut self, id: Id) {
        if let Some(origin) = self.connection(Some(id)) {
            let mut profile = origin.profile.clone();
            profile.schema.clear();
            let kind = if profile.engine == database::Engine::MySql {
                profile.database.clear();
                profile.show_all_databases = true;
                "banco"
            } else {
                "schema"
            };
            self.new_workspace_login(profile, format!("{} / {kind}", origin.profile.name));
        }
    }

    fn new_workspace_login(&mut self, mut profile: Profile, base: String) {
        // Vault references are scoped to the original database as well as the server.
        profile.oracle_allow_10g = false;
        profile.credential_id = None;
        profile.accent = None;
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
            oracle_client_lookup: Default::default(),
            check: None,
            commit: None,
            unlock: None,
            pending: None,
        })));
    }

    pub fn poll_login(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Login(login)) = &mut self.dialog else {
            return;
        };
        if login.commit.is_some() {
            self.complete_login(ctx);
            return;
        }
        if self.oracle_client_installer.poll() {
            login.oracle_client_lookup = Default::default();
        }
        if let Some(result) = login.unlock.as_ref().and_then(|(_, _, job)| job.poll()) {
            let (profile, purpose, _) = login.unlock.take().unwrap();
            match result {
                Ok(mut secret) => {
                    login.authenticate(ctx, profile, purpose, std::mem::take(&mut *secret))
                }
                Err(e) => login.form.saved_password_unavailable(e),
            }
        }
        if self.writes.running.is_none()
            && let Some(event) = login
                .pending
                .as_ref()
                .and_then(|pending| pending.session.try_recv())
        {
            let PendingLogin {
                session,
                profile,
                purpose,
            } = login.pending.take().unwrap();
            match event {
                Event::Connected(_) if purpose == LoginPurpose::ListDatabases => {
                    match session.send(Command::ListDatabases) {
                        Ok(()) => {
                            login.pending = Some(PendingLogin {
                                session,
                                profile,
                                purpose,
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
                    if login.form.remember
                        && login.form.remember_password
                        && !login.form.password.is_empty()
                    {
                        message.push_str("\nClique em Conectar para salvar a senha.");
                    }
                    login.form.status = Some(Ok(message));
                }
                Event::Connected(info) => {
                    self.save_login(profile, session, info);
                    return;
                }
                Event::Disconnected(e) | Event::Error(e) => {
                    if profile.oracle_legacy {
                        login.oracle_client_lookup = Default::default();
                    }
                    login.form.status = Some(Err(e));
                }
                _ => {}
            }
        }
        login.oracle_client_lookup.poll(ctx, &login.form.profile);
        let client = self
            .oracle_client_installer
            .setup(&login.oracle_client_lookup, &login.form);
        let action = login.form.show(
            ctx,
            login.pending.is_some() || login.unlock.is_some() || login.check.is_some(),
            client,
        );
        match action {
            Some(ConnectAction::Cancel) => self.dialog = None,
            Some(ConnectAction::DownloadOracleClient) => {
                login.form.status = None;
                self.oracle_client_installer.start(ctx);
            }
            Some(ConnectAction::PickCa) => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Certificado PEM", &["pem", "crt", "cer"])
                    .pick_file()
                {
                    login.form.set_ca_file(path.to_string_lossy().into_owned());
                }
            }
            Some(action @ (ConnectAction::PickMySqlCert | ConnectAction::PickMySqlKey)) => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Identidade PEM", &["pem", "crt", "key"])
                    .pick_file()
                {
                    let path = path.to_string_lossy().into_owned();
                    if matches!(action, ConnectAction::PickMySqlKey) {
                        login.form.profile.mysql_key_file = path;
                    } else {
                        login.form.profile.mysql_cert_file = path;
                    }
                    login.form.status = None;
                    login.form.available_databases = None;
                }
            }
            Some(ConnectAction::PickOracleClient) => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Pasta do Oracle Client ou Instant Client")
                    .pick_folder()
                {
                    login
                        .form
                        .set_oracle_client_dir(path.to_string_lossy().into_owned());
                }
            }
            Some(ConnectAction::PickOracleTns) => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("tnsnames.ora", &["ora"])
                    .pick_file()
                {
                    login.form.import_oracle_tns(&path);
                }
            }
            Some(ConnectAction::PickOracleWallet) => {
                if let Some(path) = rfd::FileDialog::new()
                    .set_title("Pasta local confiável com ewallet.pem")
                    .pick_folder()
                {
                    login
                        .form
                        .set_oracle_wallet_dir(path.to_string_lossy().into_owned());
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
                if login.form.password.is_empty() && profile.credential_id.is_some() {
                    let target = profile.clone();
                    let unlock = preferences::Job::start(ctx, move || {
                        credentials::load(&target).map(Zeroizing::new)
                    });
                    login.unlock = Some((profile, purpose, unlock));
                    ctx.request_repaint();
                    return;
                }
                let password = login.form.password.clone();
                if purpose == LoginPurpose::Connect
                    && login.form.remember
                    && login.form.remember_password
                    && password.is_empty()
                {
                    login.form.status =
                        Some(Err("Digite uma senha ou desmarque Salvar senha.".into()));
                    return;
                }
                login.authenticate(ctx, profile, purpose, password);
            }
            None => {}
        }
        if let Some(Dialog::Login(login)) = &mut self.dialog {
            login.oracle_client_lookup.poll(ctx, &login.form.profile);
        }
    }

    pub fn execute(&mut self, all: bool) {
        if !all && self.tab().is_some_and(Tab::object_script_page) {
            self.apply_object_script(None);
        } else if !all
            && self
                .tab()
                .is_some_and(|tab| tab.object.is_none() && tab.oracle_editor.is_some())
        {
            self.recompile_oracle_object();
        } else {
            self.execute_checked(all, None);
        }
    }

    pub(crate) fn execute_checked(&mut self, all: bool, approved: Option<(Id, Id, &str)>) {
        if !all && self.tab().is_some_and(Tab::object_script_page) {
            self.apply_object_script(approved);
            return;
        }
        self.execute_with_parameters(all, approved, None);
    }

    fn execute_with_parameters(
        &mut self,
        all: bool,
        approved: Option<(Id, Id, &str)>,
        values: Option<&parameters::Parameters>,
    ) {
        let requested = Instant::now();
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
            if tab.detached {
                self.notice = Some("O perfil de origem desta aba foi removido. Abra uma nova consulta no workspace desejado.".into());
                return;
            }
            self.choose(ChooseAction::Execute(all));
            return;
        };
        if engine == database::Engine::PostgreSql
            && let Err(error) = database::postgres_sql::check_copy(&sql)
        {
            self.notice = Some(error);
            return;
        }
        // An approval is valid only for the exact selection, tab and profile shown.
        if let Some(expected) = approved {
            if expected != (tab_id, id, sql.as_str()) {
                self.notice = Some("O SQL ou o destino mudou. Revise e execute novamente.".into());
                return;
            }
        } else if let Some(warning) = sql_editor::execution_warning(engine, &sql).or_else(|| {
            let connection=self.connection(Some(id))?;
            if engine == database::Engine::MySql
                && connection.live.as_ref().is_some_and(|l|l.activity.transaction!=Transaction::Idle)
                && database::mysql_sql::resets_transaction(&sql) {
                return Some("Este comando MySQL pode confirmar a transação aberta em outras abas. Revise o SQL e as alterações pendentes.");
            }
            connection.profile.production.then_some("Ambiente de produção. Confira o destino e o trecho de SQL que será executado.")
        }) {
            self.dialog = Some(Dialog::ConfirmWrite {
                origin:self.connection(Some(id)).and_then(|c|c.live.as_ref()).map(|l|l.info.context.clone()),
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
            .any(|t| t.connection == Some(id) && t.occupies_editor())
        {
            self.notice = Some("Aguarde a consulta em andamento nesta conexão.".into());
            return;
        }
        if values.is_none() && !self.validate_change(&sql, all) {
            return;
        }
        let Some(connection) = self.connection(Some(id)) else {
            return;
        };
        let profile = &connection.profile;
        let (sql, prepared) = if let Some(params) = values {
            if !params.matches(connection) {
                self.notice = Some("A conexão mudou. Revise e execute novamente.".into());
                return;
            }
            let (rendered, prepared) = match params.prepare(engine) {
                Ok(result) => result,
                Err(error) => {
                    self.notice = Some(error);
                    return;
                }
            };
            params.remember(&mut self.parameter_values);
            self.persist();
            (rendered, Some(Box::new(prepared)))
        } else if let Some(mut params) =
            parameters::Parameters::new(profile, tab_id, id, all, &sql, &self.parameter_values)
        {
            params.origin = connection
                .live
                .as_ref()
                .map(|live| live.info.context.clone());
            self.dialog = Some(Dialog::Parameters(Box::new(params)));
            return;
        } else {
            (sql, None)
        };
        if !self.connect(id) {
            return;
        }
        self.tab_mut().unwrap().retrying = false;
        self.tab_mut().unwrap().prepared = prepared;
        self.tab_mut().unwrap().query_progress = Some(Box::new(QueryProgress::new(requested)));
        if self
            .connection(Some(id))
            .and_then(|c| c.live.as_ref())
            .is_none_or(Live::busy)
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
        let Some(connection) = self.connections.iter_mut().find(|c| Some(c.id) == conn) else {
            return;
        };
        let Some(live) = &mut connection.live else {
            return;
        };
        if live.check_before_send(&self.ctx) {
            tab.output = Output::Waiting { sql, script };
            tab.collapsed = false;
            return;
        }
        let prepared = tab.prepared.take();
        tab.private_query = prepared.as_ref().is_some_and(|p| p.private);
        let original = prepared.as_ref().map_or(&sql, |p| &p.template);
        let history = (tab.sql_tab() && original.len() <= 256 * 1024).then(|| original.clone());
        if tab.sql_tab() {
            live.activity.sent_sql(live.session.engine, original);
        }
        let command = match &tab.object {
            None if tab.sql_tab() => {
                let defer_lobs = live.session.engine == database::Engine::Oracle
                    && !connection.profile.oracle_legacy
                    && tab.defer_lobs;
                let mut delivery = tab
                    .query_progress
                    .get_or_insert_with(|| Box::new(QueryProgress::new(Instant::now())))
                    .delivery(self.ctx.clone(), defer_lobs);
                delivery.read_only = connection.profile.read_only;
                if let Some(prepared) = prepared {
                    delivery.binds = prepared.binds;
                }
                Command::Interactive {
                    sql,
                    script,
                    delivery,
                }
            }
            None => Command::GridQuery(sql),
            Some(o) if o.all_rows() => Command::GridQuery(sql),
            Some(o) if o.data_page() => Command::TableData(sql),
            Some(_) => Command::Execute(sql),
        };
        let sent = if tab.pristine_generated() {
            live.session
                .send_scoped(
                    &live.info.context,
                    command,
                    Some(connection.profile.autocommit),
                )
                .inspect(|()| live.activity.track(tab.id))
        } else if tab.sql_tab() {
            live.send_user(tab_id, command, connection.profile.autocommit)
        } else {
            // Object inspectors use GridQuery and Execute for internal reads too.
            live.session.send_scoped(&live.info.context, command, None)
        };
        if let Err(e) = sent {
            // A closed worker can reject the request between the readiness
            // check and dispatch. Only regenerate built-in inspector reads.
            if tab.object.is_some()
                && !tab.object_script_page()
                && !tab.retrying
                && live.disconnect_pending(&self.ctx)
            {
                tab.output = Output::Waiting {
                    sql: String::new(),
                    script: false,
                };
                return;
            }
            tab.query_progress = None;
            tab.output = Output::Error(e);
            return;
        }
        live.health.read =
            (tab.object.is_some() && !tab.object_script_page() && !tab.retrying).then_some(tab_id);
        live.running = Some(tab_id);
        live.editor_used |= tab.sql_tab();
        if let Some(sql) = history {
            self.history
                .insert(0, HistoryEntry::new(conn, live.activity.number, sql));
            let mut count = 0;
            self.history.retain(|entry| {
                if entry.connection != conn {
                    return true;
                }
                count += 1;
                count <= 40
            });
        }
        tab.output = Output::Running(Instant::now());
        tab.set = 0;
        tab.grid = DataGrid::default();
        tab.collapsed = false;
        self.notice = None;
    }
    pub fn cancel(&mut self) {
        if let Some(debugger) = self.tab_mut().and_then(|tab| tab.debugger.as_mut()) {
            debugger.stop();
            return;
        }
        if let Some(tab) = self.tab_mut()
            && tab.fetch.is_some()
            && tab.fetch != Some(Fetch::LoadingLobs)
        {
            if tab.fetch == Some(Fetch::Lobs) {
                tab.lob_export = None;
                tab.fetch = None;
                return;
            }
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
            tab.prepared = None;
            tab.query_progress = None;
            tab.output = Output::Idle;
            return;
        }
        if let Some(tab) = self.tab_mut()
            && matches!(tab.output, Output::Running(_))
            && let Some(progress) = &mut tab.query_progress
        {
            progress.clear_preview();
        }
        if let Some((id, connection)) = self.tab().map(|t| (t.id, t.connection))
            && let Some(live) = self
                .connections
                .iter_mut()
                .find(|c| Some(c.id) == connection)
                .and_then(|c| c.live.as_mut())
            && live.running == Some(id)
        {
            live.health.read = None;
            live.session.cancel();
        }
    }
    pub fn refresh(&mut self, id: Id) {
        if let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
            && matches!(
                live.session.engine,
                database::Engine::Oracle | database::Engine::MySql
            )
        {
            live.queue_oracle_refresh(false);
            self.notice = None;
            self.ctx.request_repaint();
            return;
        }
        // Before the first editor command there can be no local SET/ROLE or
        // temporary DDL to reconcile. Refresh only expanded branches on F5.
        if let Some(conn) = self.connections.iter_mut().find(|c| c.id == id)
            && let Some(live) = &mut conn.live
            && !live.busy()
            && !live.editor_used
            && !live.reader.failed
            && live.activity.transaction == Transaction::Idle
            && !self
                .tabs
                .iter()
                .any(|t| t.connection == Some(id) && (t.object.is_some() || t.design.is_some()))
        {
            live.navigation_reader.restart_pending();
            if !live.reader.active() {
                self.notice = conn.begin_metadata(CatalogScope::Roots, &self.ctx).err();
            } else {
                live.reader.refresh_requested = true;
            }
            return;
        }
        if let Some(live) = self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .and_then(|c| c.live.as_mut())
        {
            if !live.busy() {
                self.notice = live.refresh().err();
                // An explicit refresh is safe to repeat once. A refresh after
                // DDL or another automatic refresh never sets this flag.
                live.health.refresh_catalog =
                    self.notice.is_none() || live.disconnect_pending(&self.ctx);
                if live.health.refresh_catalog {
                    self.notice = None;
                }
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
            self.object_action(
                &self.ctx.clone(),
                id,
                explorer::Action::Inspect { spec, page: None },
            );
        } else {
            // A partial catalog may simply not contain the referenced schema.
            let refresh = live.is_some_and(|l| !l.busy() && l.catalog.loaded(&CatalogScope::Names));
            self.pending_relation = Some((id, oid, self.navigation_focus()));
            self.ctx.request_repaint();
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
            Some(GridRequest::CheckRow(row)) => self.check_row(row),
            Some(GridRequest::Save) => {
                let Some(id) = tab.connection else { return };
                let running = tab.running();
                if self.connection_read_only(id) {
                    self.notice = Some(admin::READ_ONLY.into());
                    return;
                }
                if running || !self.connect(id) {
                    return;
                }
                self.tab_mut().unwrap().saving = Some(Saving::Waiting);
                self.notice = None;
                self.ctx.request_repaint();
            }
            Some(GridRequest::Export(scope)) => self.begin_export(scope),
            Some(GridRequest::GenerateDdl(rows)) => {
                let Some(id) = tab.connection else { return };
                if let Some((title, query)) = tab.grid_ddl(&rows) {
                    self.open_grid_ddl(id, title, query);
                } else {
                    self.notice = Some("O DDL não está disponível para esta seleção.".into());
                }
            }
            None => {}
        }
    }

    pub(crate) fn save_active(&mut self) {
        if self.tab().is_some_and(|t| t.design.is_some()) {
            self.save_design(false);
        } else if self.tab().is_some_and(Tab::object_script_page) {
            self.apply_object_script(None);
        } else if let Some(tab) = self.tab_mut()
            && tab.grid.dirty()
        {
            if tab.saving.is_none() {
                tab.collapsed = false;
                tab.grid.review();
            }
        } else {
            self.save_file(false);
        }
    }

    fn poll_query_pages(&mut self) {
        for tab in &mut self.tabs {
            if let Some(progress) = &mut tab.query_progress
                && matches!(tab.output, Output::Running(_))
            {
                progress.poll();
            }
            let Output::Finished(result) = &mut tab.output else {
                continue;
            };
            if tab.fetch == Some(Fetch::LoadingLobs) {
                continue;
            }
            let load_lobs = tab.fetch == Some(Fetch::Lobs);
            if load_lobs {
                if result
                    .pending_lobs
                    .as_ref()
                    .is_none_or(|h| h.lease.is_closed())
                {
                    tab.finish_fetch(Err("Leitura expirada. Execute a consulta novamente.".into()));
                    continue;
                }
            } else {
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
            let command = if load_lobs {
                tab.fetch = Some(Fetch::LoadingLobs);
                let id = result.pending_lobs.as_ref().unwrap().id;
                if let Some(request) = tab.lob_export.take() {
                    if request.id != id || tab.grid.masked_count() != 0 || tab.private_query {
                        tab.finish_fetch(Err("A seleção mudou ou está protegida.".into()));
                        continue;
                    }
                    Command::SaveLob(request)
                } else {
                    Command::LoadLobs(id)
                }
            } else if tab.fetch == Some(Fetch::All) {
                Command::FetchBulkBatch(result.cursor.take().unwrap())
            } else {
                Command::FetchRows(result.cursor.take().unwrap())
            };
            match live.session.send(command) {
                Ok(()) => live.running = Some(tab.id),
                Err(err) => tab.finish_fetch(Err(err)),
            }
        }
    }

    pub fn poll(&mut self) {
        use crate::ui_diagnostics::{self, Stage};

        let mut timing = ui_diagnostics::measure(Stage::Poll);
        let mut event_count = 0;
        self.poll_preferences();
        self.poll_independent_query();
        self.poll_admin();
        self.poll_script();
        self.poll_query_pages();
        let mut failed_login = None;
        let mut designed = Vec::new();
        let mut scripts = Vec::new();
        let pass_started = Instant::now();
        let connection_count = self.connections.len();
        let start = self
            .session_poll_start
            .min(connection_count.saturating_sub(1));
        for offset in 0..connection_count {
            let index = (start + offset) % connection_count;
            if event_count > 0 && pass_started.elapsed() >= SESSION_POLL_BUDGET {
                self.session_poll_start = index;
                self.ctx.request_repaint();
                break;
            }
            let conn = &mut self.connections[index];
            if let Some(event) = conn.connecting.as_ref().and_then(Session::try_recv) {
                event_count += 1;
                let session = conn.connecting.take().unwrap();
                match event {
                    Event::Connected(info) => {
                        if let Err(error) = conn.verify_context(&info) {
                            conn.open = false;
                            conn.reconnect = None;
                            self.notice = Some(error);
                            continue;
                        }
                        conn.bound_context = Some(info.context.workspace().clone());
                        let recovery = conn.reconnect.take();
                        if recovery.is_some() {
                            self.confirmation = Some((
                                format!(
                                    "{} · Conexão restabelecida em nova sessão.",
                                    conn.profile.name
                                ),
                                Instant::now(),
                            ));
                        }
                        let mut live = Live::new(session, info, &conn.profile);
                        if recovery.is_some_and(|lost| lost.refresh_catalog) {
                            self.notice = live.refresh().err();
                        }
                        conn.live = Some(live);
                    }
                    Event::Disconnected(err) | Event::Error(err) => {
                        conn.open = false;
                        if let Some(lost) = &mut conn.reconnect {
                            lost.refresh_catalog = false;
                        }
                        if conn.can_resume() {
                            self.notice = Some(format!(
                                "{} · Não foi possível reconectar. Tente novamente ou edite a conexão. {err}",
                                conn.profile.name
                            ));
                        } else if self.dialog.is_none() && failed_login.is_none() {
                            failed_login = Some((conn.id, err));
                        } else {
                            self.notice = Some(format!("{} · {err}", conn.profile.name));
                        }
                    }
                    _ => unreachable!("expected login response"),
                }
            }
            let Some(live) = &mut conn.live else { continue };
            // Yield between whole events. A connection gets its turn even
            // when the preceding connection spent the entire time budget.
            for i in 0..8 {
                if i > 0 && pass_started.elapsed() >= SESSION_POLL_BUDGET {
                    self.ctx.request_repaint();
                    break;
                }
                let Some(mut event) = live.receive(&self.ctx) else {
                    break;
                };
                event_count += 1;
                if i == 7 {
                    self.ctx.request_repaint();
                }
                if matches!(event, Event::Pong) {
                    continue;
                }
                if let Some(Dialog::Export(export)) = &mut self.dialog
                    && export.receive(live, &mut event)
                {
                    continue;
                }
                self.ledger.response(live, &self.tabs, &event);
                let change = live.session.take_catalog_change();
                let mut invalidate = change.ddl;
                if let Some(context) = change.context.map(|result| result.and_then(|mut context| {
                    if context.container != live.info.container {
                        return Err("A sessão SQL está em outro contêiner. Retorne ao contêiner do workspace.".into());
                    }
                    // Manual SQL can change CURRENT_SCHEMA. Object tools remain bound
                    // to their original owner and reproduce only the editor's role set.
                    context.schema.clone_from(&live.info.schema);
                    Ok(context)
                }))
                    && live.oracle_context.as_ref() != Some(&context)
                {
                    live.oracle_context = Some(context);
                    live.definition_reads.clear();
                    live.script_reads.clear();
                    live.reader.reset_session();
                    invalidate = true;
                }
                if invalidate && !matches!(event, Event::Disconnected(_)) {
                    live.queue_oracle_refresh(true);
                }
                if let Some(request) = live.activity.pending.take() {
                    if let Err(error) = live.transaction_response(request, &event) {
                        if request != TxRequest::Inspect {
                            if matches!(self.dialog, Some(Dialog::CheckingExit(_))) {
                                self.dialog = None;
                            }
                            // A deferred constraint can fail at COMMIT and leave
                            // the session idle. Never retry the write itself.
                            if matches!(event, Event::Error(_)) {
                                live.activity.inspect_after_refresh = true;
                            }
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
                    } else if request != TxRequest::Inspect {
                        if matches!(request, TxRequest::Rollback | TxRequest::RollbackTo(_)) {
                            for tab in self
                                .tabs
                                .iter_mut()
                                .filter(|t| t.connection == Some(conn.id))
                            {
                                tab.after_rollback_to(matches!(request, TxRequest::RollbackTo(_)));
                            }
                        }
                        let message = match request {
                            TxRequest::Commit => "Transação confirmada.",
                            TxRequest::Savepoint(_) => "Ponto de salvamento criado.",
                            TxRequest::Release(_) => "Ponto liberado. A transação continua aberta.",
                            TxRequest::RollbackTo(_) => {
                                "Reversão até o ponto concluída. Atualize o catálogo e os dados exibidos."
                            }
                            _ => "Transação revertida. Atualize o catálogo e os dados exibidos.",
                        };
                        self.confirmation =
                            Some((format!("{} · {message}", conn.profile.name), Instant::now()));
                    }
                    if !matches!(event, Event::Disconnected(_)) {
                        continue;
                    }
                }
                live.loading = live.reader.active();
                // A failed statement in a shared PostgreSQL transaction can
                // leave it aborted even if it came from an inspector or DDL.
                if matches!(event, Event::Error(_)) {
                    live.activity.inspect_after_refresh = true;
                }
                if let Some(script) = live.finish_script_read(&mut event) {
                    scripts.push((conn.id, script));
                    continue;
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
                let tab = live.running.take().and_then(|id| {
                    self.tabs
                        .iter_mut()
                        .find(|t| t.id == id && t.connection == Some(conn.id))
                });
                if tab
                    .as_ref()
                    .is_some_and(|t| t.private_query && t.saving.is_none())
                {
                    parameters::Prepared::mask(&mut event);
                }
                if let Some(t) = &tab
                    && (t.sql_tab() && t.fetch.is_some() || matches!(event, Event::Error(_)))
                    && !matches!(event, Event::Disconnected(_))
                {
                    live.activity.track(t.id);
                }
                if tab
                    .as_ref()
                    .is_some_and(|t| t.sql_tab() && matches!(t.output, Output::Running(_)))
                    && let Some(row) =
                        HistoryEntry::finish(&mut self.history, live.activity.number, &event)
                    && conn.saved
                    && activity::archive(&mut self.sql_libraries, &conn.profile, row)
                {
                    self.writes.dirty = true;
                    self.ctx.request_repaint();
                }
                if !matches!(event, Event::Disconnected(_)) {
                    live.health.read = None;
                    live.health.refresh_catalog = false;
                }
                match event {
                    Event::Catalog(cat) => {
                        let mut catalog_timing = ui_diagnostics::measure(Stage::Catalog);
                        if ui_diagnostics::enabled() {
                            catalog_timing.work(
                                cat.schemas.iter().map(|schema| schema.objects.len()).sum(),
                                0,
                            );
                        }
                        if !cat.matches_context(&live.info.context) {
                            self.notice =
                                Some("O catálogo retornado pertence a outro schema.".into());
                            continue;
                        }
                        conn.tree.invalidate_catalog();
                        for tab in self
                            .tabs
                            .iter_mut()
                            .filter(|t| t.connection == Some(conn.id))
                        {
                            tab.editor.catalog_replaced();
                            tab.sync_object(&cat);
                        }
                        live.catalog = cat;
                    }
                    Event::Finished(mut result) => {
                        if let Some(tab) = tab {
                            if tab.object_script_page() {
                                if tab.finish_object_script(&mut result)
                                    && let Err(error) = live.refresh()
                                {
                                    self.notice = Some(error);
                                }
                                self.ctx.request_repaint();
                                continue;
                            }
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
                            if let Some(progress) = &mut tab.query_progress {
                                progress.finish(&result);
                                live.finishing_tab = Some(tab.id);
                            }
                            // A definition tab may now contain a SELECT, including
                            // after restoration. Loading the catalog on the editor
                            // session would close its freshly opened PostgreSQL cursor.
                            let refresh = tab.refresh_after_success && !result.read_query;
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
                            if refresh
                                && !invalidate
                                && let Err(error) = live.refresh()
                            {
                                self.notice = Some(error);
                            }
                        }
                    }
                    Event::LobSaved { id, bytes } => {
                        if let Some(tab) = tab
                            && tab.fetch == Some(Fetch::LoadingLobs)
                        {
                            tab.fetch = None;
                            if let Output::Finished(result) = &mut tab.output
                                && result.pending_lobs.as_ref().is_some_and(|c| c.id == id)
                            {
                                self.confirmation =
                                    Some((format!("LOB salvo · {bytes} bytes"), Instant::now()));
                            }
                        }
                    }
                    Event::LobsLoaded { id, cells } => {
                        if let Some(tab) = tab
                            && tab.fetch == Some(Fetch::LoadingLobs)
                            && let Output::Finished(result) = &mut tab.output
                        {
                            match result.apply_lobs(id, cells) {
                                Ok(()) => {
                                    tab.grid.refresh_same_columns();
                                    tab.fetch = None;
                                }
                                Err(err) => tab.finish_fetch(Err(err)),
                            }
                            self.ctx.request_repaint();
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
                                tab.query_progress = None;
                                tab.output = Output::Error(err);
                            }
                        } else {
                            self.notice = Some(format!("{} · {err}", conn.profile.name));
                        }
                    }
                    Event::Disconnected(err) => {
                        let interrupted = tab.is_some() || live.designing.is_some();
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
                        match conn.lost_session(&mut self.tabs, &self.ctx, &err, interrupted) {
                            Ok(status) => self.confirmation = Some((status, Instant::now())),
                            Err(message) => self.notice = Some(message),
                        }
                        break;
                    }
                    Event::Pong
                    | Event::Connected(_)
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
            if let Some(live) = &mut conn.live
                && live.finishing_tab.is_some()
                && !live.busy()
                && let Some(id) = live.finishing_tab.take()
                && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id)
                && let Some(progress) = &mut tab.query_progress
            {
                progress.session_ready();
            }
        }
        self.poll_catalogs();
        for (profile, (read, result)) in scripts {
            self.show_object_script(profile, read, result);
        }
        self.send_script_reads();
        self.poll_session_monitors();
        self.persist_operations();
        self.poll_invalid_objects();
        self.poll_oracle_definitions();
        self.poll_oracle_object_editors();
        self.poll_debuggers();
        for (conn, tab) in designed {
            self.finish_design(conn, tab);
        }
        if let Some((id, oid, origin)) = self.pending_relation
            && origin == self.navigation_focus()
        {
            let conn = self.connection(Some(id));
            let live = conn.and_then(|c| c.live.as_ref());
            if !conn.is_some_and(|c| c.connecting.is_some())
                && !live.is_some_and(|l| {
                    l.busy()
                        || l.loading
                        || (!l.reader.failed && !l.catalog.loaded(&CatalogScope::Names))
                })
            {
                let spec = live.and_then(|l| explorer::ObjectSpec::relation(&l.catalog, oid));
                let connected = live.is_some();
                self.pending_relation = None;
                if let Some(spec) = spec {
                    self.object_action(
                        &self.ctx.clone(),
                        id,
                        explorer::Action::Inspect { spec, page: None },
                    );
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
            if conn.profile.read_only {
                tab.grid.failed(admin::READ_ONLY.into(), false);
                continue;
            }
            let Some(live) = &mut conn.live else {
                tab.grid.failed(
                    "Falha ao conectar. As alterações não foram enviadas.".into(),
                    false,
                );
                continue;
            };
            if let Output::Finished(result) = &tab.output
                && result.pending_lobs.is_none()
                && let Some(Ok(target)) = &result.grid
                && let Some(batch) = tab.grid.batch(&result.sets[tab.set], target)
            {
                match live.send_user(tab.id, Command::SaveGrid(batch), conn.profile.autocommit) {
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
            // Rebind unsent inspector SQL against the new object identity.
            // User SQL remains independent of the auxiliary reader.
            if tab.object.is_some()
                && conn
                    .and_then(|c| c.live.as_ref())
                    .is_some_and(Live::reconciling_oracle)
            {
                continue;
            }
            if conn
                .is_some_and(|c| c.connecting.is_some() || c.live.as_ref().is_some_and(Live::busy))
            {
                continue;
            }
            if conn.is_none_or(|c| c.live.is_none()) {
                self.tabs[i].prepared = None;
                self.tabs[i].query_progress = None;
                self.tabs[i].output =
                    Output::Error("Falha ao conectar. O SQL não foi enviado.".into());
            } else if self.tabs[i].object.as_ref().is_some_and(|o| o.rebind)
                && let Some(connection) = self
                    .connections
                    .iter_mut()
                    .find(|c| Some(c.id) == self.tabs[i].connection)
                && !connection.rebind(&mut self.tabs[i], &self.ctx)
            {
                continue;
            } else if let Output::Waiting { sql, script } =
                std::mem::replace(&mut self.tabs[i].output, Output::Idle)
            {
                self.send_sql(id, sql, script);
            }
        }
        timing.work(event_count, 0);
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
        && a.sql_server_auth == b.sql_server_auth
        && (a.engine != database::Engine::MySql
            || (a.mysql_key_file == b.mysql_key_file && a.mysql_cert_file == b.mysql_cert_file))
        && (a.engine != database::Engine::Oracle
            || (a.oracle_sid == b.oracle_sid
                && a.oracle_legacy == b.oracle_legacy
                && a.oracle_allow_10g == b.oracle_allow_10g
                && a.oracle_wallet_dir == b.oracle_wallet_dir
                && (!a.oracle_legacy || a.oracle_client_dir == b.oracle_client_dir)))
}

fn same_target(a: &Profile, b: &Profile) -> bool {
    same_driver(a, b)
        && a.host == b.host
        && a.schema == b.schema
        && a.database == b.database
        && a.user == b.user
        && a.port == b.port
}

#[cfg(test)]
#[path = "../../postgres/test-support/schema.rs"]
pub(crate) mod pg_test_schema;

#[cfg(test)]
#[path = "provider_tests.rs"]
mod provider_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn stage_grid_insert(app: &mut App) {
        use database::{GridColumn, GridTarget, ResultSet};
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

        let ctx = app.ctx.clone();
        let tab = app.tab_mut().unwrap();
        let mut set = ResultSet {
            columns: vec!["id".into()],
            ..Default::default()
        };
        let target = Ok(GridTarget {
            oid: 1,
            schema: "public".into(),
            table: "pedidos".into(),
            columns: vec![GridColumn {
                name: "id".into(),
                attnum: 1,
                key: true,
                generated: false,
                defaulted: false,
                data_type: "integer".into(),
                nullable: false,
            }],
        });
        let mut frame = |events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(850., 420.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    tab.grid
                        .interactive(ui, &mut set, Some(&target), false, "", None)
                },
            )
        };
        frame(vec![]).drop_without_applying_deltas();
        let layout = frame(vec![]);
        let plus = char::from(theme::Icon::Plus).to_string();
        let pos = layout
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == plus => {
                    Some(Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .expect("Inserir linha");
        layout.drop_without_applying_deltas();
        frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ])
        .drop_without_applying_deltas();
        assert_eq!(set.rows.len(), 1);
        tab.output = Output::Finished(QueryResult {
            sets: vec![set],
            grid: Some(target),
            ..Default::default()
        });
    }

    #[test]
    fn new_query_number_uses_open_tabs_and_reuses_vacated_titles() {
        let mut app = App::new(&egui::Context::default(), Ok(Settings::default()));
        app.new_tab(None, String::new(), None);
        let pinned = app.active.unwrap();
        app.toggle_tab_pin(pinned);
        app.rename_tab(pinned, "teste fixo");

        app.new_tab(None, String::new(), None);
        let second = app.active.unwrap();
        assert_eq!(app.tab().unwrap().display_name(), "Consulta 2");
        app.new_tab(None, String::new(), None);
        assert_eq!(app.tab().unwrap().display_name(), "Consulta 3");

        app.close_tab(second, false);
        app.new_tab(None, String::new(), None);
        assert_eq!(app.tab().unwrap().display_name(), "Consulta 2");

        app.close_all_tabs(false);
        app.new_tab(None, String::new(), None);
        assert_eq!(app.tab().unwrap().display_name(), "Consulta 2");
        assert_eq!(app.tabs[0].display_name(), "teste fixo");
    }

    #[test]
    fn closing_all_tabs_waits_for_pending_operations_and_confirms_discard_once() {
        let mut app = App::new(&egui::Context::default(), Ok(Settings::default()));
        app.new_tab(None, String::new(), None);
        stage_grid_insert(&mut app);
        app.new_tab(None, String::new(), None);
        app.tab_mut().unwrap().editor.text = "SELECT 2".into();
        app.tab_mut().unwrap().output = Output::Running(Instant::now());
        app.close_all_tabs(false);
        assert_eq!(app.tabs.len(), 2);
        assert!(app.notice.is_some() && app.dialog.is_none());

        app.tab_mut().unwrap().output = Output::Idle;
        app.close_all_tabs(false);
        assert!(matches!(app.dialog.take(), Some(Dialog::CloseAllTabs(_))));
        assert_eq!(app.tabs.len(), 2);
        assert!(app.tabs[0].has_unsaved_database_changes());
        assert_eq!(app.tabs[1].editor.text, "SELECT 2");

        app.tab_mut().unwrap().output = Output::Running(Instant::now());
        app.close_all_tabs(true);
        assert_eq!(app.tabs.len(), 2);
        assert!(app.dialog.is_none());

        app.tab_mut().unwrap().output = Output::Idle;
        app.close_all_tabs(false);
        assert!(matches!(app.dialog.take(), Some(Dialog::CloseAllTabs(_))));
        app.close_all_tabs(true);
        assert!(app.tabs.is_empty() && app.active.is_none() && app.dialog.is_none());

        app.new_tab(None, String::new(), None);
        app.close_all_tabs(false);
        assert!(app.tabs.is_empty() && app.dialog.is_none());
    }

    #[test]
    fn closing_all_tabs_ignores_edits_and_operations_on_pinned_tabs() {
        let mut app = App::new(&egui::Context::default(), Ok(Settings::default()));
        app.new_tab(None, String::new(), None);
        let pinned = app.active.unwrap();
        app.toggle_tab_pin(pinned);
        stage_grid_insert(&mut app);
        let tab = app.tab_mut().unwrap();
        tab.editor.text = "SELECT 1".into();
        tab.output = Output::Running(Instant::now());
        app.new_tab(None, String::new(), None);

        app.close_all_tabs(false);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.active, Some(pinned));
        assert!(app.dialog.is_none() && app.notice.is_none());

        app.new_tab(None, String::new(), None);
        app.tab_mut().unwrap().editor.text = "SELECT 2".into();
        app.close_all_tabs(false);
        assert!(app.dialog.is_none());
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].id, pinned);
        assert!(app.tabs[0].pinned && app.tabs[0].running());
        assert_eq!(app.tabs[0].editor.text, "SELECT 1");
    }

    // Match the desktop's serialized access to Windows Credential Manager.
    #[cfg(windows)]
    static VAULT_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn legacy_and_duplicate_accents_use_free_colors() {
        let green = theme::DBEAR_PROFILE_ACCENT;
        let profiles = [Some(3), Some(0), Some(4), Some(0), None, Some(green)]
            .map(|accent| Profile {
                accent,
                ..Profile::default()
            })
            .into();
        let app = App::new(
            &egui::Context::default(),
            Ok(Settings {
                profiles,
                ..Settings::default()
            }),
        );
        let accents: Vec<_> = app.connections.iter().map(|c| c.profile.accent).collect();
        assert_eq!(
            accents,
            [Some(green), Some(0), Some(4), Some(1), Some(2), Some(3)]
        );
    }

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
        b.oracle_allow_10g = true;
        assert!(!same_target(&a, &b));
        b.oracle_allow_10g = false;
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
    fn explicit_schema_opens_a_new_profile_without_rebinding_the_editor() {
        let mut app = offline();
        app.new_tab(None, "select 1".into(), Some(0));
        let first = app.active;
        app.new_tab(None, "select 2".into(), Some(1));
        app.open_schema_profile(0);
        let Some(Dialog::Login(login)) = &app.dialog else {
            panic!()
        };
        assert!(login.existing.is_none());
        assert_eq!(app.tabs[0].connection, Some(0));
        assert_eq!(app.tabs[1].connection, Some(1));
        assert_ne!(app.active, first);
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
        let start = Instant::now();
        while app.connections[0].connecting.is_some()
            || matches!(&app.dialog,Some(Dialog::Login(l)) if l.check.is_some())
        {
            app.poll();
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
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
    fn dirty_state_tracks_same_length_edits_and_undo_across_tabs() {
        let mut app = offline();
        app.new_tab(None, "SELECT 1".into(), Some(0));
        let id = app.active.unwrap();
        app.tab_mut().unwrap().editor.text = "SELECT 2".into();
        assert!(app.tabs[0].dirty());
        app.activate(None);
        assert!(app.tabs[0].dirty());

        app.activate(Some(id));
        app.tab_mut().unwrap().editor.text = "SELECT 1".into();
        assert!(!app.tabs[0].dirty());
        app.activate(None);
        assert!(!app.tabs[0].dirty());
    }

    #[test]
    fn inactive_editor_budget_evicts_the_least_recently_used_view() {
        let mut app = offline();
        let ctx = app.ctx.clone();
        let prepare = |app: &mut App| {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                app.tab_mut().unwrap().editor.show(ui);
            })
            .drop_without_applying_deltas();
        };
        let first = "SELECT 1;\n".repeat(2048);
        app.new_tab(None, first.clone(), Some(0));
        prepare(&mut app);
        app.tabs[0].editor.restore_selection([5, 10]);
        app.new_tab(None, "SELECT 2;\n".repeat(2048), Some(0));
        prepare(&mut app);
        app.new_tab(None, String::new(), Some(0));
        assert!(app.tabs[0].editor.view_cache_ready());
        assert!(app.tabs[1].editor.view_cache_ready());

        app.trim_editor_cache(app.tabs[1].editor.view_cache_bytes());
        assert!(!app.tabs[0].editor.view_cache_ready());
        assert!(app.tabs[1].editor.view_cache_ready());
        assert_eq!(app.tabs[0].editor.selection_indices(), [5, 10]);
        assert_eq!(app.tabs[0].editor.text, first);
    }

    #[test]
    fn tabs_follow_their_connection_and_prompt_when_no_password_is_saved() {
        let mut app = offline();
        app.new_tab(None, "SELECT 1;".into(), Some(0));
        let first = app.active;
        app.new_tab(None, "SELECT 2;".into(), Some(1));
        let second = app.active;
        assert_eq!(app.selected, Some(1));
        app.cycle_tabs(false);
        assert_eq!(app.active, first);
        app.cycle_tabs(true);
        assert_eq!(app.active, second);
        app.activate(None);
        app.cycle_tabs(false);
        assert_eq!(app.active, first);
        assert_eq!(app.selected, Some(0));
        app.use_profile(1, ChooseAction::Tab);
        assert_eq!(app.selected, Some(1));
        assert_eq!(app.tab().unwrap().connection, Some(0));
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
    fn closing_ignores_sql_drafts_and_protects_running_scripts() {
        let mut app = offline();
        for pinned in [false, true] {
            app.new_tab(None, String::new(), Some(0));
            let id = app.active.unwrap();
            if pinned {
                app.toggle_tab_pin(id);
            }
            let tab = app.tab_mut().unwrap();
            tab.editor.text.push_str("SELECT 10;");
            tab.output = Output::Running(Instant::now());
            app.close_tab(id, false);
            assert_eq!(app.active, Some(id));
            assert!(app.dialog.is_none() && app.notice.is_some());

            app.tab_mut().unwrap().output = Output::Idle;
            app.close_tab(id, false);
            assert!(app.tabs.is_empty() && app.active.is_none() && app.dialog.is_none());
        }
    }

    #[test]
    fn closing_a_grid_confirms_local_edits_and_keeps_the_session_transaction() {
        let mut app = offline();
        app.connections[0].connecting = Some(Session::with_catalog(Catalog::default()));
        app.poll();
        let live = app.connections[0].live.as_ref().unwrap();
        let session = live.activity.number;
        for transaction in [Transaction::Idle, Transaction::Open] {
            app.connections[0]
                .live
                .as_mut()
                .unwrap()
                .activity
                .transaction = transaction;
            app.new_tab(None, "SELECT id FROM pedidos".into(), Some(0));
            let id = app.active.unwrap();
            stage_grid_insert(&mut app);
            app.close_tab(id, false);
            assert!(matches!(app.dialog.take(), Some(Dialog::Discard(tab)) if tab == id));

            let tab = app.tab_mut().unwrap();
            let Output::Finished(result) = &mut tab.output else {
                panic!("resultado da grade")
            };
            tab.grid.applied(
                &mut result.sets[0],
                database::GridSaved {
                    rows: vec![Some(vec![Some("42".into())])],
                    in_transaction: transaction == Transaction::Open,
                },
            );
            assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("42"));
            app.close_tab(id, false);
            assert!(app.tabs.is_empty() && app.active.is_none() && app.dialog.is_none());
            let activity = &app.connections[0].live.as_ref().unwrap().activity;
            assert_eq!(activity.number, session);
            assert_eq!(activity.transaction, transaction);
            assert!(activity.pending.is_none());
        }
    }

    #[test]
    fn closing_an_edited_linked_definition_requires_confirmation() {
        let mut app = offline();
        app.new_tab(None, "CREATE FUNCTION f RETURN NUMBER".into(), None);
        let tab = app.tab_mut().unwrap();
        let id = tab.id;
        tab.oracle_editor = Some(Box::new(
            crate::oracle_object_editor::OracleObjectEditor::new(
                dbear_oracle::invalid::Object {
                    owner: "TESTE".into(),
                    name: "F".into(),
                    kind: "FUNCTION".into(),
                    id: 1,
                },
                None,
            ),
        ));
        tab.editor.text.push_str(" AS BEGIN RETURN 1; END;");
        app.close_tab(id, false);
        assert!(matches!(app.dialog.take(), Some(Dialog::Discard(tab)) if tab == id));
        app.close_tab(id, true);
        assert!(app.tabs.is_empty());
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

//! Durable workspace state. The snapshot contains no executable requests, live
//! sessions, query results, history, credentials, or pending database changes.
use super::{App, Id, ObjectState, Profile, same_target};
use crate::object::ObjectBookmark;
use crate::oracle_object_editor::OracleObjectEditor;
use serde::{Deserialize, Serialize};
use settings::WorkspaceFile;
use std::{
    collections::HashMap,
    io,
    path::PathBuf,
    sync::Arc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const VERSION: u32 = 1;
#[path = "instances.rs"]
mod instances;
const INTERVAL: Duration = Duration::from_secs(5);
const INPUT_PAUSE: Duration = Duration::from_millis(80);
const MAX_DEFERRAL: Duration = Duration::from_millis(250);

#[cfg(test)]
#[path = "recovery_tests.rs"]
mod tests;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LayoutState {
    pub size: [f32; 2],
    pub maximized: bool,
    pub explorer_width: f32,
    pub results_height: Option<f32>,
}

impl Default for LayoutState {
    fn default() -> Self {
        Self {
            size: [1280., 820.],
            maximized: true,
            explorer_width: 328.,
            results_height: None,
        }
    }
}

impl LayoutState {
    pub fn update_window(&mut self, viewport: &egui::ViewportInfo) {
        if viewport.minimized == Some(true) || viewport.fullscreen == Some(true) {
            return;
        }
        if let Some(maximized) = viewport.maximized {
            self.maximized = maximized;
            if !maximized
                && let Some(rect) = viewport.inner_rect
                && rect.width() >= 800.
                && rect.height() >= 550.
            {
                self.size = rect.size().into();
            }
        }
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Snapshot {
    version: u32,
    layout: LayoutState,
    sidebar: bool,
    filter: String,
    profiles: Vec<SavedProfile>,
    selected: Option<usize>,
    tabs: Vec<SavedTab>,
    active: Option<usize>,
    // Older DBear versions still read the sequential counter.
    #[serde(default)]
    next_sql: usize,
    // Ensure the next save replaces preview files even if no tab was edited.
    #[serde(skip)]
    migrated_admin_tabs: bool,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct SavedProfile {
    #[serde(default)]
    filter: Option<String>,
    target: Profile,
    #[serde(default)]
    context: Option<database::WorkspaceContext>,
    #[serde(default, rename = "open_nodes")]
    expansion: HashMap<u64, u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    breakpoints: Vec<super::debugger::SavedPoints>,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct SavedTab {
    #[serde(default)]
    detached: bool,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_name: Option<String>,
    #[serde(default)]
    pinned: bool,
    profile: Option<usize>,
    content: Content,
    // Older versions can read the empty SQL buffer and ignore the report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    admin_report: Option<database::admin::Report>,
    // Read drafts written by builds that stored them alongside Content::Object.
    #[serde(default, skip_serializing)]
    object_draft: Option<Box<SavedObjectDraft>>,
}

/// Keep the version-1 JSON contract: each saved buffer is a plain string.
#[derive(Clone, Eq, Deserialize)]
#[serde(from = "String")]
struct SavedText(Arc<String>);

impl From<String> for SavedText {
    fn from(text: String) -> Self {
        Self(Arc::new(text))
    }
}

impl Serialize for SavedText {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl PartialEq for SavedText {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0 == other.0
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
struct SavedOracleEditor {
    object: dbear_oracle::invalid::Object,
    context: Option<database::OracleContext>,
}

#[derive(PartialEq, Deserialize)]
struct SavedObjectDraft {
    text: SavedText,
    original: SavedText,
    selection: [usize; 2],
    oracle_editor: Option<SavedOracleEditor>,
}

impl SavedOracleEditor {
    fn capture(editor: &OracleObjectEditor) -> Self {
        Self {
            object: editor.object.clone(),
            context: editor.context.clone(),
        }
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
enum Content {
    Sql {
        text: SavedText,
        original: Option<SavedText>,
        path: Option<PathBuf>,
        selection: [usize; 2],
        collapsed: bool,
        // DBear 0.1.12 requires this field when it reads the workspace after rollback.
        #[serde(default)]
        messages: bool,
        refresh_after_success: bool,
        #[serde(default)]
        generated: bool,
        #[serde(default)]
        requires_review: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oracle_editor: Option<Box<SavedOracleEditor>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<Box<ObjectBookmark>>,
    },
    Object(ObjectBookmark),
    Sessions(crate::sessions::SessionPreferences),
    InvalidObjects,
    #[serde(rename = "Admin", skip_serializing)]
    LegacyAdmin(database::admin::Report),
}

impl Content {
    fn empty_sql() -> Self {
        Self::Sql {
            text: String::new().into(),
            original: None,
            path: None,
            selection: [0, 0],
            collapsed: false,
            messages: false,
            refresh_after_success: false,
            generated: false,
            requires_review: false,
            oracle_editor: None,
            object: None,
        }
    }
}

impl Snapshot {
    fn capture(app: &App) -> Self {
        use crate::ui_diagnostics::{self, Stage};

        let mut timing = ui_diagnostics::measure(Stage::Recovery);
        let mut bytes = 0;
        // Indices refer only to the profiles and tabs inside this snapshot.
        // Runtime IDs and the order in settings.json can change on every launch.
        let mut profiles = Vec::new();
        let mut ids = Vec::new();
        for c in app.connections.iter().filter(|c| c.saved) {
            let mut target = c.profile.clone();
            target.credential_id = None;
            target.accent = None;
            ids.push(c.id);
            profiles.push(SavedProfile {
                target,
                filter: Some(c.filter.clone()),
                context: c.bound_context.clone(),
                expansion: c.tree.expansion().clone(),
                breakpoints: c.points.borrow().clone(),
            });
        }
        let index = |id| ids.iter().position(|&saved| Some(saved) == id);
        let mut active = None;
        let mut tabs = Vec::new();
        for tab in &app.tabs {
            let profile = index(tab.connection);
            let mut admin_report = None;
            let content = if tab.object.is_none() && tab.script_editor()
                || tab.object.is_some() && tab.sql_changed()
            {
                let text = SavedText(tab.editor.text.snapshot());
                let original = tab
                    .sql_changed()
                    .then(|| SavedText(Arc::clone(&tab.original)));
                bytes += text.0.len() + original.as_ref().map_or(0, |base| base.0.len());
                Content::Sql {
                    text,
                    original,
                    path: tab.path.clone(),
                    selection: tab.editor.selection_indices(),
                    collapsed: tab.collapsed,
                    messages: false,
                    refresh_after_success: tab.refresh_after_success,
                    generated: tab.pristine_generated(),
                    requires_review: tab.expected.is_some(),
                    oracle_editor: tab
                        .oracle_editor
                        .as_ref()
                        .filter(|_| profile.is_some())
                        .map(|editor| Box::new(SavedOracleEditor::capture(editor))),
                    // Older releases recover the same text as a standalone SQL tab.
                    object: tab
                        .object
                        .as_ref()
                        .filter(|_| profile.is_some())
                        .map(|object| Box::new(object.bookmark())),
                }
            } else if let Some(object) = &tab.object
                && profile.is_some()
            {
                Content::Object(object.bookmark())
            } else if let Some(monitor) = &tab.sessions
                && (profile.is_some() || tab.connection.is_none())
            {
                Content::Sessions(monitor.preferences())
            } else if tab.invalid_objects.is_some() && profile.is_some() {
                Content::InvalidObjects
            } else if let Some(center) = &tab.admin
                && profile.is_some()
            {
                admin_report = Some(center.report());
                Content::empty_sql()
            } else {
                // A standalone designer or inspector on a temporary profile
                // cannot be resumed safely without its original catalog.
                continue;
            };
            if Some(tab.id) == app.active {
                active = Some(tabs.len());
            }
            tabs.push(SavedTab {
                detached: tab.detached || (tab.connection.is_some() && profile.is_none()),
                name: tab.name.clone(),
                custom_name: tab.custom_name.clone(),
                pinned: tab.pinned,
                profile,
                content,
                admin_report,
                object_draft: None,
            });
        }
        timing.work(tabs.len(), bytes);
        Self {
            version: VERSION,
            layout: app.layout,
            sidebar: app.sidebar,
            filter: app.unbound_filter.clone(),
            profiles,
            selected: index(app.selected),
            tabs,
            active,
            next_sql: app
                .tabs
                .iter()
                .filter_map(|tab| tab.name.strip_prefix("Consulta ")?.parse::<usize>().ok())
                .max()
                .unwrap_or_default()
                .max(app.tabs.len())
                .saturating_add(1),
            migrated_admin_tabs: false,
        }
    }

    fn restore(&self, app: &mut App) {
        use crate::ui_diagnostics::{self, Stage};

        let mut timing = ui_diagnostics::operation(Stage::Restore);
        let mut sql_bytes = 0;
        app.layout = self.layout;
        app.sidebar = self.sidebar;
        app.unbound_filter.clone_from(&self.filter);
        let ids: Vec<_> = self
            .profiles
            .iter()
            .enumerate()
            .map(|(index, saved)| {
                let p = &saved.target;
                let c = app.connections.iter_mut().find(|c| {
                    c.saved
                        && c.profile.name == p.name
                        && same_target(&c.profile, p)
                        && c.profile.tls == p.tls
                        && c.profile.ca_file == p.ca_file
                })?;
                if c.bound_context.is_some() && c.bound_context != saved.context {
                    return None;
                }
                if let Some(filter) = saved
                    .filter
                    .as_ref()
                    .or_else(|| (Some(index) == self.selected).then_some(&self.filter))
                {
                    c.filter.clone_from(filter);
                }
                c.bound_context.clone_from(&saved.context);
                c.tree.restore_expansion(saved.expansion.clone());
                c.points.borrow_mut().clone_from(&saved.breakpoints);
                Some(c.id)
            })
            .collect();
        let resolve = |index: Option<usize>| -> Option<Id> { *ids.get(index?)? };
        let mut active = None;
        let mut missing = false;
        for (i, saved) in self.tabs.iter().enumerate() {
            let connection = resolve(saved.profile);
            if saved.profile.is_some() && connection.is_none() {
                missing = true;
                if saved.admin_report.is_some() || !matches!(saved.content, Content::Sql { .. }) {
                    continue;
                }
            }
            let name = saved.name.clone();
            let tab = match (&saved.content, saved.admin_report) {
                (_, Some(report)) => {
                    let Some(id) = connection else { continue };
                    let tab = app.push_tab(name, String::new(), Some(id), None);
                    tab.admin = Some(Box::new(super::admin::Center::reopen(report)));
                    tab
                }
                (
                    Content::Sql {
                        text,
                        original,
                        path,
                        selection,
                        collapsed,
                        refresh_after_success,
                        generated,
                        requires_review,
                        oracle_editor,
                        object,
                        ..
                    },
                    None,
                ) => {
                    sql_bytes += text.0.len();
                    let object = object.as_deref().and_then(|bookmark| {
                        app.connection(connection)
                            .map(|c| ObjectState::restore(bookmark.clone(), &c.profile))
                    });
                    let tab = app.push_tab_with_original(
                        name,
                        Arc::clone(&text.0),
                        Arc::clone(&original.as_ref().unwrap_or(text).0),
                        connection,
                        object,
                    );
                    tab.detached =
                        saved.detached || (saved.profile.is_some() && connection.is_none());
                    if *generated && connection.is_some() {
                        tab.mark_generated();
                        if *requires_review {
                            tab.expected = Some(super::admin::Expected::expired());
                        }
                    }
                    tab.path.clone_from(path);
                    tab.editor.restore_selection(*selection);
                    tab.collapsed = *collapsed;
                    tab.refresh_after_success = *refresh_after_success;
                    if let Some(editor) = oracle_editor
                        && connection.is_some()
                    {
                        tab.oracle_editor = Some(Box::new(OracleObjectEditor::new(
                            editor.object.clone(),
                            editor.context.clone(),
                        )));
                    }
                    tab
                }
                (Content::Object(bookmark), None) => {
                    let Some(connection_state) = app.connection(connection) else {
                        continue;
                    };
                    let object = ObjectState::restore(bookmark.clone(), &connection_state.profile);
                    app.push_tab(name, String::new(), connection, Some(object))
                }
                (Content::Sessions(prefs), None) => {
                    let tab = app.push_tab(name, String::new(), connection, None);
                    tab.sessions = Some(crate::session_monitor::SessionMonitor::reopen(*prefs));
                    tab
                }
                (Content::InvalidObjects, None) => {
                    let tab = app.push_tab(name, String::new(), connection, None);
                    tab.invalid_objects = Some(Box::default());
                    tab
                }
                (Content::LegacyAdmin(_), None) => {
                    unreachable!("workspace tabs are migrated on read")
                }
            };
            tab.custom_name.clone_from(&saved.custom_name);
            tab.pinned = saved.pinned;
            if Some(i) == self.active {
                active = Some(tab.id);
            }
        }
        app.focus_tab(active);
        // The explorer selection may intentionally differ from the SQL target.
        if let Some(selected) = resolve(self.selected) {
            app.selected = Some(selected);
        }
        if missing && app.notice.is_none() {
            app.notice = Some("Perfil removido ou alterado. Os scripts afetados ficaram sem conexão e os respectivos painéis não foram reabertos.".into());
        }
        timing.work(self.tabs.len(), sql_bytes);
    }

    fn write(&self, file: &WorkspaceFile) -> io::Result<()> {
        file.write(&Zeroizing::new(serde_json::to_vec(self)?))
    }
}

pub(crate) struct Workspace {
    file: WorkspaceFile,
    _lease: std::fs::File,
    saved: Option<Snapshot>,
    pending: Option<JoinHandle<io::Result<Snapshot>>>,
    next_check: Instant,
    quiet_after: Option<Instant>,
    scheduled: bool,
}

impl Workspace {
    pub fn open(file: WorkspaceFile) -> io::Result<Self> {
        use crate::ui_diagnostics::{self, Stage};

        let mut timing = ui_diagnostics::operation(Stage::WorkspaceLoad);
        let (file, lease, saved) = instances::open(file)?;
        if let Some(saved) = &saved {
            timing.work(saved.tabs.len(), 0);
        }
        Ok(Self {
            file,
            _lease: lease,
            saved,
            pending: None,
            next_check: Instant::now() + INTERVAL,
            quiet_after: None,
            scheduled: false,
        })
    }

    fn read(file: &WorkspaceFile) -> io::Result<Option<Snapshot>> {
        file.read()?
            .map(|bytes| {
                let mut snapshot: Snapshot = serde_json::from_slice(&Zeroizing::new(bytes))?;
                if snapshot.version != VERSION {
                    return Err(io::Error::other("Versão da área de trabalho incompatível."));
                }
                for tab in &mut snapshot.tabs {
                    if let Content::LegacyAdmin(report) = tab.content {
                        tab.admin_report = Some(report);
                        tab.content = Content::empty_sql();
                        snapshot.migrated_admin_tabs = true;
                    }
                    if let (Content::Object(bookmark), Some(draft)) =
                        (&tab.content, tab.object_draft.take())
                    {
                        tab.content = Content::Sql {
                            text: draft.text,
                            original: Some(draft.original),
                            path: None,
                            selection: draft.selection,
                            collapsed: false,
                            messages: false,
                            refresh_after_success: false,
                            generated: false,
                            requires_review: false,
                            oracle_editor: draft.oracle_editor.map(Box::new),
                            object: Some(Box::new(bookmark.clone())),
                        };
                    }
                }
                let [width, height] = &mut snapshot.layout.size;
                *width = width.clamp(800., 16384.);
                *height = height.clamp(550., 16384.);
                Ok(snapshot)
            })
            .transpose()
    }

    pub fn layout(&self) -> LayoutState {
        self.saved.as_ref().map(|s| s.layout).unwrap_or_default()
    }

    fn finish(&mut self) -> io::Result<()> {
        if let Some(writer) = self.pending.take() {
            self.saved = Some(
                writer
                    .join()
                    .map_err(|_| io::Error::other("Gravação interrompida."))??,
            );
        }
        Ok(())
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        // Never let a background writer outlive its lease.
        let _ = self.finish();
    }
}

impl App {
    pub(crate) fn schedule_workspace(&mut self) {
        if let Some(workspace) = self.recovery.as_mut()
            && !workspace.scheduled
        {
            workspace.scheduled = true;
            self.ctx.request_repaint_after(
                workspace
                    .next_check
                    .saturating_duration_since(Instant::now()),
            );
        }
    }

    pub(crate) fn resume_workspace(&mut self, workspace: io::Result<Workspace>) {
        match workspace {
            Ok(workspace) => {
                if let Some(saved) = &workspace.saved {
                    saved.restore(self);
                }
                // Never replace profile bindings if settings could not be read.
                if self.settings_writer.is_some() {
                    self.recovery = Some(workspace);
                    self.schedule_workspace();
                }
            }
            Err(error) => {
                self.notice = Some(format!(
                    "Não foi possível abrir workspace.dat. Restauração e gravação da área de trabalho suspensas. {error}"
                ));
            }
        }
    }

    pub(crate) fn autosave_workspace(&mut self, interacted: bool) {
        let Some(workspace) = &mut self.recovery else {
            return;
        };
        if self.exit || (!workspace.scheduled && workspace.pending.is_none()) {
            return;
        }
        let now = Instant::now();
        // Give the key that triggered this pass a chance to reach the screen
        // before capturing the session. Continuous typing cannot starve recovery.
        if interacted && workspace.scheduled {
            workspace.quiet_after =
                Some((now + INPUT_PAUSE).min(workspace.next_check + MAX_DEFERRAL));
        }
        let due = workspace
            .quiet_after
            .unwrap_or(workspace.next_check)
            .max(workspace.next_check);
        if now < due {
            self.ctx.request_repaint_after(due - now);
            return;
        }
        workspace.quiet_after = None;
        workspace.next_check = now + INTERVAL;
        if workspace.pending.as_ref().is_some_and(|w| !w.is_finished()) {
            self.ctx.request_repaint_after(INTERVAL);
            return;
        }
        if let Err(error) = workspace.finish() {
            self.notice = Some(format!("Falha ao salvar a área de trabalho. {error}"));
            workspace.scheduled = true;
        }
        // The final wake for a successful writer only drops its handle.
        // A new snapshot is needed only if a change arrived in the meantime.
        if !workspace.scheduled {
            return;
        }
        let current = Snapshot::capture(self);
        let workspace = self.recovery.as_mut().unwrap();
        workspace.scheduled = false;
        if workspace.saved.as_ref() != Some(&current) {
            // One delayed check collects the writer and retries a failed save.
            // A stable snapshot never keeps an idle window awake.
            self.ctx.request_repaint_after(INTERVAL);
            let file = workspace.file.clone();
            let writer = thread::Builder::new()
                .name("workspace".into())
                .spawn(move || {
                    current.write(&file)?;
                    Ok(current)
                });
            match writer {
                Ok(writer) => workspace.pending = Some(writer),
                Err(error) => {
                    workspace.scheduled = true;
                    self.notice = Some(format!("Falha ao salvar a área de trabalho. {error}"))
                }
            }
        }
    }

    /// Poll the previous write before starting the final one. The window
    /// remains responsive and the lease is held until the last rename.
    pub(crate) fn save_for_exit(&mut self, started: bool) -> io::Result<bool> {
        let Some(workspace) = self.recovery.as_mut() else {
            return self.flush_workspace().map(|_| true);
        };
        if workspace.pending.as_ref().is_some_and(|w| !w.is_finished()) {
            self.ctx.request_repaint_after(Duration::from_millis(40));
            return Ok(false);
        }
        let result = workspace.finish();
        if started {
            result?;
        }
        let current = Snapshot::capture(self);
        let workspace = self.recovery.as_mut().unwrap();
        if workspace.saved.as_ref() == Some(&current) {
            return Ok(true);
        }
        let file = workspace.file.clone();
        let ctx = self.ctx.clone();
        workspace.pending = Some(thread::Builder::new().name("workspace-exit".into()).spawn(
            move || {
                let result = current.write(&file);
                ctx.request_repaint();
                result.map(|_| current)
            },
        )?);
        self.dialog = Some(super::Dialog::SavingWorkspace(true));
        self.ctx.request_repaint_after(Duration::from_millis(100));
        Ok(false)
    }

    pub(crate) fn flush_workspace(&mut self) -> io::Result<()> {
        let Some(workspace) = &mut self.recovery else {
            return if self
                .tabs
                .iter()
                .any(|tab| tab.script_editor() && tab.dirty())
            {
                Err(io::Error::other(
                    "A gravação da área de trabalho está suspensa.",
                ))
            } else {
                Ok(())
            };
        };
        // A previous failure gets a final retry with the latest text. Wait for
        // the worker first so an older snapshot can never win the race at exit.
        let _ = workspace.finish();
        let current = Snapshot::capture(self);
        let workspace = self.recovery.as_mut().unwrap();
        if workspace.saved.as_ref() != Some(&current) {
            current.write(&workspace.file)?;
            workspace.saved = Some(current);
        }
        Ok(())
    }
}

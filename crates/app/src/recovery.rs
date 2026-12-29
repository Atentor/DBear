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
    next_sql: usize,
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
    profile: Option<usize>,
    content: Content,
}

/// A cursor move or a change in another tab should not copy every SQL
/// buffer again. Compare bytes before sharing, even if a tab was reordered.
/// Keep the version-1 JSON contract: each saved buffer is a plain string.
#[derive(Clone, PartialEq, Eq, Deserialize)]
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

impl SavedText {
    fn capture(text: &str, previous: Option<&Self>) -> Self {
        if let Some(old) = previous
            && old.0.as_str() == text
        {
            old.clone()
        } else {
            Self::from(text.to_owned())
        }
    }
}

#[derive(PartialEq, Serialize, Deserialize)]
struct SavedOracleEditor {
    object: dbear_oracle::invalid::Object,
    context: Option<database::OracleContext>,
}

#[derive(PartialEq, Serialize, Deserialize)]
enum Content {
    Sql {
        text: SavedText,
        original: Option<SavedText>,
        path: Option<PathBuf>,
        selection: [usize; 2],
        collapsed: bool,
        messages: bool,
        refresh_after_success: bool,
        #[serde(default)]
        generated: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        oracle_editor: Option<Box<SavedOracleEditor>>,
    },
    Object(ObjectBookmark),
    Sessions(crate::sessions::SessionPreferences),
    InvalidObjects,
}

impl Snapshot {
    fn capture(app: &App) -> Self {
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
        let previous = app.recovery.as_ref().and_then(|w| w.saved.as_ref());
        for tab in &app.tabs {
            let profile = index(tab.connection);
            let content = if tab.script_editor() {
                // The original is immutable and can outlive the tab, including
                // while a background write is still serializing this snapshot.
                let base = SavedText(Arc::clone(&tab.original));
                let (text, original) = if tab.editor.text == base.0.as_str() {
                    (base, None)
                } else {
                    let old_text = previous
                        .and_then(|snapshot| snapshot.tabs.get(tabs.len()))
                        .and_then(|saved| match &saved.content {
                            Content::Sql { text, .. } => Some(text),
                            _ => None,
                        });
                    (SavedText::capture(&tab.editor.text, old_text), Some(base))
                };
                Content::Sql {
                    text,
                    original,
                    path: tab.path.clone(),
                    selection: tab.editor.selection_indices(),
                    collapsed: tab.collapsed,
                    messages: tab.messages,
                    refresh_after_success: tab.refresh_after_success,
                    generated: tab.pristine_generated(),
                    oracle_editor: tab
                        .oracle_editor
                        .as_ref()
                        .filter(|_| profile.is_some())
                        .map(|editor| {
                            Box::new(SavedOracleEditor {
                                object: editor.object.clone(),
                                context: editor.context.clone(),
                            })
                        }),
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
                profile,
                content,
            });
        }
        Self {
            version: VERSION,
            layout: app.layout,
            sidebar: app.sidebar,
            filter: app.unbound_filter.clone(),
            profiles,
            selected: index(app.selected),
            tabs,
            active,
            next_sql: app.next_sql,
        }
    }

    fn restore(&self, app: &mut App) {
        app.layout = self.layout;
        app.sidebar = self.sidebar;
        app.unbound_filter.clone_from(&self.filter);
        app.next_sql = self.next_sql.clamp(1, usize::MAX / 2);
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
                if !matches!(saved.content, Content::Sql { .. }) {
                    continue;
                }
            }
            let name = saved.name.clone();
            let tab = match &saved.content {
                Content::Sql {
                    text,
                    original,
                    path,
                    selection,
                    collapsed,
                    messages,
                    refresh_after_success,
                    generated,
                    oracle_editor,
                } => {
                    let tab = app.push_tab_with_original(
                        name,
                        text.0.as_ref().clone(),
                        Arc::clone(&original.as_ref().unwrap_or(text).0),
                        connection,
                        None,
                    );
                    if original.is_some() {
                        tab.refresh_sql_indicator();
                    }
                    tab.detached =
                        saved.detached || (saved.profile.is_some() && connection.is_none());
                    if *generated && connection.is_some() {
                        tab.mark_generated();
                    }
                    tab.path.clone_from(path);
                    tab.editor.restore_selection(*selection);
                    tab.collapsed = *collapsed;
                    tab.messages = *messages;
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
                Content::Object(bookmark) => {
                    let Some(c) = app.connection(connection) else {
                        continue;
                    };
                    let object = ObjectState::restore(bookmark.clone(), &c.profile);
                    app.push_tab(name, String::new(), connection, Some(object))
                }
                Content::Sessions(prefs) => {
                    let tab = app.push_tab(name, String::new(), connection, None);
                    tab.sessions = Some(crate::session_monitor::SessionMonitor::reopen(*prefs));
                    tab
                }
                Content::InvalidObjects => {
                    let tab = app.push_tab(name, String::new(), connection, None);
                    tab.invalid_objects = Some(Box::default());
                    tab
                }
            };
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
        let (file, lease, saved) = instances::open(file)?;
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
        // Capture copies the changed SQL before handing off to the writer.
        // Give the key that triggered this pass a chance to reach the
        // screen first. Continuous typing cannot starve periodic recovery.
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

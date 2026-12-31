//! Navigation runs before polling asynchronous jobs. All other application
//! commands reuse the same operations as menu and toolbar clicks.
use crate::model::{App, ChooseAction, Dialog, Tab, TxRequest};
use egui::{Context, ViewportCommand};
use shortcuts::{Action, Group, bindings};

impl App {
    pub(super) fn panel_shortcut(&self, ctx: &Context) -> bool {
        if !ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        }) {
            return false;
        }
        let group = if self.tab().is_some_and(|tab| {
            tab.admin.as_ref().map_or_else(
                || tab.grid.has_focus(ctx),
                |center| center.grid_has_focus(ctx),
            )
        }) {
            Group::Grid
        } else if self.sidebar && self.connections.iter().any(|c| c.tree.has_focus(ctx)) {
            Group::Explorer
        } else {
            return false;
        };
        let keys = bindings(ctx);
        ctx.input(|i| i.events.iter().any(|event| {
            matches!(event, egui::Event::Key {key, modifiers, pressed: true, ..}
                if Action::ALL.iter().any(|a| a.group() == group && keys.matches(*a,*key,*modifiers)))
        }))
    }

    pub(super) fn dispatch_shortcut(&mut self, ctx: &Context, debugging: bool) {
        if !ctx.input(|i| {
            i.events
                .iter()
                .any(|e| matches!(e, egui::Event::Key { pressed: true, .. }))
        }) {
            return;
        }
        let keys = bindings(ctx);
        // Never execute the SQL behind a search field, grid cell editor
        // or navigator. In SQL profiles using F5, execution takes precedence
        // over refresh only in the focused query.
        let focused = self.tab().is_some_and(|t| {
            !t.editor.tools_focused(ctx)
                && (t.script_editor() && t.editor.has_focus(ctx)
                    || t.grid.has_focus(ctx)
                    || ctx.memory(|m| m.focused().is_none()))
        });
        if focused
            && self.tab().is_some_and(Tab::sql_tab)
            && let Some(a) = keys.consume_matching(ctx, Action::query_execution)
        {
            match a {
                Action::ExecuteSelectionOrScript => self.execute_selection_or_script(),
                _ => self.execute(a == Action::ExecuteScript),
            }
            return;
        }
        if let Some(action) = keys.consume_group(ctx, Group::General) {
            match action {
                Action::OpenFile => self.open_file(),
                Action::SaveAs => self.save_file(true),
                Action::Save => self.save_active(),
                Action::CloseTab => {
                    if let Some(id) = self.active {
                        self.close_tab(id, false);
                    }
                }
                Action::CloseAll => self.close_all_tabs(false),
                Action::Home => self.activate(None),
                Action::ToggleExplorer => self.sidebar = !self.sidebar,
                Action::Refresh => self.refresh_current_view(),
                Action::ToggleTheme => self.toggle_theme(ctx),
                Action::Fullscreen => toggle_fullscreen(ctx),
                Action::Preferences => self.open_shortcuts(),
                Action::Sessions => self.show_sessions(),
                Action::PinTab => {
                    if let Some(id) = self.active {
                        self.toggle_tab_pin(id);
                    }
                }
                Action::RenameTab => {
                    if let Some(tab) = self.tab() {
                        self.dialog = Some(Dialog::RenameTab {
                            id: tab.id,
                            name: tab.display_name().to_owned(),
                            focus: true,
                        });
                    }
                }
                _ => {} // Already handled by prioritize_navigation.
            }
            return;
        }
        if keys.consume(ctx, Action::Cancel) {
            self.cancel();
            return;
        }
        if debugging || !focused {
            return;
        }
        let Some(tab) = self.tab() else { return };
        if !tab.sql_tab() && keys.consume(ctx, Action::Execute) {
            self.execute(false);
        } else if keys.consume(ctx, Action::ToggleResults) {
            if let Some(tab) = self.tab_mut().filter(|t| t.sql_tab()) {
                tab.collapsed = !tab.collapsed;
                if tab.collapsed {
                    tab.editor.request_focus();
                }
            }
        } else if keys.consume(ctx, Action::History) {
            if tab.sql_tab() {
                egui::Popup::toggle_id(ctx, history_id(tab));
            }
        } else if keys.consume(ctx, Action::Commit) {
            self.shortcut_transaction(TxRequest::Commit);
        } else if keys.consume(ctx, Action::Rollback) {
            self.shortcut_transaction(TxRequest::Rollback);
        }
        // Paging is handled by the visible result footer, where the existing
        // read limits, availability checks and confirmation dialog are shared.
    }

    pub(super) fn execute_selection_or_script(&mut self) {
        if let Some(tab) = self.tab().filter(|t| t.sql_tab()) {
            let [start, end] = tab.editor.selection_indices();
            self.execute(start == end);
        }
    }

    fn shortcut_transaction(&mut self, request: TxRequest) {
        let Some(tab) = self.tab() else { return };
        if tab.oracle_editor.is_some() && !tab.object_script_page() {
            return;
        }
        if let Some(conn) = self.connection(tab.connection)
            && let Some(live) = &conn.live
            && live.activity.transaction.allows(request)
            && self.transaction_ready(conn)
        {
            self.request_transaction(conn.id, request);
        }
    }

    /// Do not advertise a refresh key that executes SQL in the current view.
    pub(super) fn refresh_hint<'a>(&self, keys: &'a shortcuts::Bindings) -> &'a str {
        if self.tab().is_some_and(|t| {
            t.sql_tab()
                && keys.keys(Action::Refresh).iter().any(|k| {
                    Action::ALL
                        .iter()
                        .any(|a| a.query_execution() && keys.keys(*a).contains(k))
                })
        }) {
            ""
        } else {
            keys.hint(Action::Refresh)
        }
    }

    pub(super) fn refresh_tooltip(&self, label: &str) -> String {
        let keys = bindings(&self.ctx);
        if self.refresh_hint(&keys).is_empty() {
            label.to_owned()
        } else {
            keys.tooltip(Action::Refresh, label)
        }
    }

    pub(super) fn show_sessions(&mut self) {
        let profile = self.tab().and_then(|tab| tab.connection).or(self.selected);
        if let Some(id) = profile {
            self.use_profile(id, ChooseAction::Sessions);
        } else {
            self.choose(ChooseAction::Sessions);
        }
    }
}

pub(super) fn history_id(tab: &Tab) -> egui::Id {
    egui::Id::unique(("sql-history", tab.id))
}

pub(super) fn toggle_fullscreen(ctx: &Context) {
    let fullscreen = ctx.input(|i| i.viewport().fullscreen == Some(true));
    ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!fullscreen));
}

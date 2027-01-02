//! Tab-local editor commands, independent from the SQL connection.
mod bar;
mod markers;
pub(super) mod native;
#[cfg(test)]
mod tests;

use crate::{
    SqlEditor,
    edit::Edit,
    layout::Document,
    search::{Search, selection_bytes},
};
use egui::{
    Context, Event, Id, Key, Ui,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};
use shortcuts::{Action, Bindings, bindings};
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Find,
    Replace,
    Line,
}

#[derive(Clone, Copy)]
enum Command {
    Open(Panel),
    Step(bool),
    Replace(bool),
    Go,
    Jump,
    Inside,
    Complete,
    SelectStatement,
    SelectLine,
    ToggleBookmark,
    StepBookmark(bool),
    Format,
    Edit(Edit),
    Close,
}

const SEARCH: &[(Action, Command)] = &[
    (Action::Find, Command::Open(Panel::Find)),
    (Action::Replace, Command::Open(Panel::Replace)),
    (Action::GoToLine, Command::Open(Panel::Line)),
    (Action::FindNext, Command::Step(false)),
    (Action::FindPrevious, Command::Step(true)),
    (Action::ReplaceNext, Command::Replace(false)),
];

const CODE: &[(Action, Command)] = &[
    (Action::Complete, Command::Complete),
    (Action::FormatSql, Command::Format),
    (Action::SelectStatement, Command::SelectStatement),
    (Action::JumpPair, Command::Jump),
    (Action::SelectInside, Command::Inside),
    (Action::LineComment, Command::Edit(Edit::LineComment)),
    (Action::BlockComment, Command::Edit(Edit::BlockComment)),
    (Action::Uppercase, Command::Edit(Edit::Uppercase)),
    (Action::Lowercase, Command::Edit(Edit::Lowercase)),
];

const LINES: &[(Action, Command)] = &[
    (Action::SelectLine, Command::SelectLine),
    (Action::Duplicate, Command::Edit(Edit::Duplicate)),
    (Action::DeleteLine, Command::Edit(Edit::DeleteLine)),
    (Action::MoveLineUp, Command::Edit(Edit::MoveUp)),
    (Action::MoveLineDown, Command::Edit(Edit::MoveDown)),
    (Action::Indent, Command::Edit(Edit::Indent)),
    (Action::Outdent, Command::Edit(Edit::Outdent)),
];

const BOOKMARKS: &[(Action, Command)] = &[
    (Action::ToggleBookmark, Command::ToggleBookmark),
    (Action::NextBookmark, Command::StepBookmark(false)),
    (Action::PreviousBookmark, Command::StepBookmark(true)),
];

#[derive(Default)]
pub(super) struct Tools {
    panel: Option<Panel>,
    pending: Option<Command>,
    pub(super) search: Search,
    original: Option<Range<usize>>,
    line: String,
    jump_back: Option<(usize, usize)>,
    pub(super) manual_completion: bool,
    pub(super) bookmarks: std::collections::BTreeSet<usize>,
}

impl Tools {
    pub(super) fn toggle_bookmark(&mut self, row: usize) {
        if !self.bookmarks.remove(&row) {
            self.bookmarks.insert(row);
        }
    }

    pub(super) fn needs_text_snapshot(&self) -> bool {
        self.panel.is_some() || self.jump_back.is_some()
    }

    pub(super) fn cursor_moved(&mut self, selection: CCursorRange) {
        self.jump_back = None;
        if self.search.selection() != Some(selection) {
            self.search.current = None;
        }
    }
}

impl SqlEditor {
    pub fn request_tool(&mut self, action: Action) {
        if let Some(&(_, command)) = SEARCH
            .iter()
            .chain(CODE)
            .chain(LINES)
            .chain(BOOKMARKS)
            .find(|(candidate, _)| *candidate == action)
        {
            self.tools.pending = Some(command);
        }
    }

    pub fn open_search(&mut self) {
        self.tools.pending = Some(Command::Open(Panel::Find));
    }

    pub fn request_indent(&mut self) {
        self.tools.pending = Some(Command::Format);
    }

    pub fn tools_menu(&mut self, ui: &mut Ui) {
        let keys = bindings(ui.ctx());
        let mut list = |ui: &mut Ui, entries: &[(Action, Command)]| {
            ui.set_min_width(266.);
            for &(action, command) in entries {
                let available = !matches!(command, Command::StepBookmark(_))
                    || !self.tools.bookmarks.is_empty();
                let item = egui::Button::new(action.label()).shortcut_text(keys.hint(action));
                if ui.add_enabled(available, item).clicked() {
                    self.tools.pending = Some(command);
                    ui.close();
                    ui.ctx().request_repaint();
                }
            }
        };
        list(ui, SEARCH);
        ui.separator();
        list(ui, CODE);
        ui.separator();
        ui.menu_button("Linhas e recuo", |ui| list(ui, LINES));
        ui.menu_button("Marcadores", |ui| list(ui, BOOKMARKS));
    }

    pub fn tools_focused(&self, ctx: &Context) -> bool {
        self.tools.panel.is_some()
            && ctx.memory(|m| {
                m.has_focus(self.id.with("find"))
                    || m.has_focus(self.id.with("replacement"))
                    || m.has_focus(self.id.with("line"))
            })
    }

    pub fn has_focus(&self, ctx: &Context) -> bool {
        self.focus || ctx.memory(|m| m.has_focus(self.id)) || self.tools_focused(ctx)
    }

    pub(super) fn text_changed(&mut self) {
        self.pending_indent = None;
        self.diagnostics.clear();
        self.undo.text_changed();
        self.dismiss_completion();
        self.demand = Default::default();
        self.link_gesture = Default::default();
        self.tools.jump_back = None;
        self.tools.original = None;
        // A manual edit invalidates the saved scope. Never silently widen a
        // selection-only replacement to the whole script.
        if self.tools.search.scope.take().is_some() {
            self.tools.panel = None;
        }
        if matches!(self.tools.panel, Some(Panel::Find | Panel::Replace)) {
            self.tools
                .search
                .refresh(&self.text, self.selection.primary.index.0);
            self.tools.search.current = None;
        } else {
            self.tools.search.hits.clear();
            self.tools.search.current = None;
        }
    }

    fn shortcut(&mut self, ui: &Ui, keys: &Bindings) -> Option<Command> {
        let editing = ui.memory(|m| m.has_focus(self.id));
        let in_bar = self.tools_focused(ui.ctx());
        if !editing && !in_bar {
            return None;
        }
        let replacing = ui.memory(|m| m.has_focus(self.id.with("replacement")));
        let mut command = None;
        let mut prior_edit = false;
        let mut consumed_tab = false;
        let mut alt = None;
        ui.input_mut(|input| {
            input.events.retain(|event| {
                if native::echo(alt.take(), event) {
                    return false;
                }
                if command.is_none()
                    && matches!(event, Event::Text(_) | Event::Paste(_) | Event::Cut)
                {
                    prior_edit = true;
                }
                let Event::Key {
                    key,
                    pressed: true,
                    modifiers: m,
                    ..
                } = event
                else {
                    return true;
                };
                if command.is_some() || (Key::ShiftLeft..=Key::SuperRight).contains(key) {
                    return true;
                }
                // Tab steps through generated fields. Explicitly requested
                // suggestions still take precedence, as does list navigation.
                if let Some(list) = &self.completion
                    && m.is_none()
                    && !(*key == Key::Tab && !list.manual && self.in_generated_field())
                    && matches!(
                        key,
                        Key::Tab | Key::Enter | Key::Escape | Key::ArrowUp | Key::ArrowDown
                    )
                {
                    return true;
                }
                let enter = *key == Key::Enter && !m.alt && !m.ctrl && !m.command;
                let action = if *key == Key::Escape && m.is_none() && self.tools.panel.is_some() {
                    Command::Close
                } else if enter && in_bar {
                    if self.tools.panel == Some(Panel::Line) {
                        Command::Go
                    } else if replacing && !m.shift {
                        Command::Replace(false)
                    } else {
                        Command::Step(m.shift)
                    }
                } else if enter && !m.shift {
                    Command::Edit(Edit::Newline)
                } else if let Some((_, command)) = SEARCH
                    .iter()
                    .chain(
                        [CODE, LINES, BOOKMARKS]
                            .into_iter()
                            .filter(|_| editing)
                            .flatten(),
                    )
                    .find(|(action, _)| keys.matches(*action, *key, *m))
                {
                    *command
                } else {
                    prior_edit = true;
                    return true;
                };
                command = Some(action);
                consumed_tab = *key == Key::Tab && m.is_none();
                alt = Some((*key, *m));
                false
            })
        });
        // egui may schedule focus traversal before the first frame with
        // TextEdit's Tab lock. A handled Tab must not focus the next popup.
        if consumed_tab {
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
        // A single frame can contain e.g. Paste followed by Enter. Let
        // TextEdit commit the earlier changes before reading its cursor.
        if editing && prior_edit && !matches!(command, None | Some(Command::Complete)) {
            self.tools.pending = command;
            ui.ctx().request_repaint();
            None
        } else {
            command
        }
    }

    pub(super) fn move_to(&mut self, ctx: &Context, selection: CCursorRange, text: Option<String>) {
        let mut state = TextEditState::load(ctx, self.id).unwrap_or_default();
        if let Some(text) = text
            && text != self.text
        {
            self.undo.text_changed();
            let mut undo = state.undoer();
            let previous = std::mem::replace(&mut self.text, text.into()).into_string();
            undo.add_undo(&(self.selection, previous));
            state.set_undoer(undo);
            Document::sync_editor(
                &mut self.highlighted,
                &mut self.brackets,
                self.engine,
                &self.text,
                &mut self.tools.bookmarks,
            );
        }
        self.selection = selection;
        self.tools.jump_back = None;
        self.reveal_cursor = true;
        state.cursor.set_char_range(Some(selection));
        state.store(ctx, self.id);
    }

    fn line_command(&mut self, ctx: &Context, action: Command) {
        let Some(doc) = &self.highlighted else { return };
        let row = doc.layout_cursor(self.selection.primary).row;
        let range = match action {
            Command::SelectLine => {
                let start = doc.first_char(row);
                let end = if row + 1 < doc.count() {
                    doc.first_char(row + 1)
                } else {
                    doc.source_position(row + 1, usize::MAX).unwrap()
                };
                CCursorRange::two(CCursor::new(start), CCursor::new(end))
            }
            Command::ToggleBookmark => {
                self.tools.toggle_bookmark(row);
                return;
            }
            Command::StepBookmark(previous) => {
                let marks = &self.tools.bookmarks;
                let target = if previous {
                    marks.range(..row).next_back().or_else(|| marks.last())
                } else {
                    marks.range(row + 1..).next().or_else(|| marks.first())
                };
                let Some(&line) = target else { return };
                CCursorRange::one(CCursor::new(doc.first_char(line)))
            }
            _ => unreachable!(),
        };
        self.move_to(ctx, range, None);
    }

    pub(super) fn show_tools(&mut self, ui: &mut Ui, can_focus: bool, keys: Option<&Bindings>) {
        let pending = self.tools.pending.take();
        let mut action = if can_focus {
            pending.or_else(|| keys.and_then(|keys| self.shortcut(ui, keys)))
        } else {
            None
        };
        if matches!(action, Some(Command::Replace(false)))
            && self.tools.panel != Some(Panel::Replace)
        {
            action = Some(Command::Open(Panel::Replace));
        }
        let ctx = &ui.ctx().clone();
        let cursor = self.selection.primary.index.0;
        let mut focus = false;
        if let Some(Command::Open(panel)) = action {
            self.dismiss_completion();
            if panel == Panel::Line {
                self.tools.line = self.cursor().0.to_string();
            } else if !self.tools_focused(ctx) && self.tools.search.scope.is_none() {
                let bytes = selection_bytes(&self.text, self.selection);
                let selected = &self.text[bytes.clone()];
                self.tools.original = (!selected.is_empty()).then_some(bytes);
                self.tools.search.scope = None;
                if !selected.is_empty() && !selected.contains(['\n', '\r']) {
                    self.tools.search.query = if self.tools.search.regex {
                        regex::escape(selected)
                    } else {
                        selected.to_owned()
                    };
                }
            }
            self.tools.panel = Some(panel);
            focus = true;
            action = None;
        }
        if let Some(panel) = self.tools.panel {
            let mut changed = focus && panel != Panel::Line;
            let click = self
                .tools
                .bar(ui, self.id, panel, focus, &mut changed, &self.text);
            action = click.or(action);
            if changed {
                let anchor = self.selection.sorted_cursors()[0].index.0;
                self.tools.search.refresh(&self.text, anchor);
                if let Some(selection) = self.tools.search.selection() {
                    self.move_to(ctx, selection, None);
                }
                ctx.request_repaint();
            }
        }
        let Some(action) = action else { return };
        self.dismiss_completion();
        match action {
            Command::Step(back) => {
                if !matches!(self.tools.panel, Some(Panel::Find | Panel::Replace)) {
                    if self.tools.search.query.is_empty() {
                        self.open_search();
                        ctx.request_repaint();
                        return;
                    }
                    self.tools.search.refresh(&self.text, cursor);
                    self.tools.search.current = None;
                }
                self.tools.search.step(
                    self.selection.sorted_cursors()[usize::from(!back)].index.0,
                    back,
                );
                if let Some(selection) = self.tools.search.selection() {
                    self.move_to(ctx, selection, None);
                }
            }
            Command::Replace(all) => {
                if !all && self.tools.search.current.is_none() {
                    self.tools.search.step(cursor, false);
                    if let Some(selection) = self.tools.search.selection() {
                        self.move_to(ctx, selection, None);
                    }
                } else if let Some((text, selection)) = self.tools.search.replace(&self.text, all) {
                    self.move_to(ctx, selection, Some(text));
                    self.tools.original = self.tools.search.scope.clone();
                    self.tools.jump_back = None;
                    if all || !self.tools_focused(ctx) {
                        self.focus = true;
                        ctx.memory_mut(|m| m.request_focus(self.id));
                    }
                }
            }
            Command::Go | Command::Close => {
                if matches!(action, Command::Go) {
                    let Some(target) = self.tools.line_target(&self.text) else {
                        return;
                    };
                    self.move_to(ctx, CCursorRange::one(CCursor::new(target)), None);
                }
                self.tools.panel = None;
                self.tools.search.scope = None;
                self.tools.search.hits.clear();
                self.tools.search.current = None;
                self.focus = true;
                ctx.memory_mut(|m| m.request_focus(self.id));
                ctx.request_repaint();
            }
            Command::Jump
            | Command::Inside
            | Command::Complete
            | Command::SelectStatement
            | Command::SelectLine
            | Command::ToggleBookmark
            | Command::StepBookmark(_)
            | Command::Format
            | Command::Edit(_) => {
                self.focus = true;
                ctx.memory_mut(|m| m.request_focus(self.id));
                if matches!(action, Command::Jump | Command::Inside)
                    && let Some(doc) = &mut self.highlighted
                {
                    doc.finish_index(self.engine, &mut self.brackets);
                }
                match action {
                    Command::Complete => self.tools.manual_completion = true,
                    Command::SelectStatement => {
                        if let Some(range) =
                            crate::sql::statement_range(self.engine, &self.text, self.cursor_byte())
                        {
                            let start = self.text[..range.start].chars().count();
                            let end = start + self.text[range].chars().count();
                            self.move_to(
                                ctx,
                                CCursorRange::two(CCursor::new(start), CCursor::new(end)),
                                None,
                            );
                        }
                    }
                    Command::SelectLine | Command::ToggleBookmark | Command::StepBookmark(_) => {
                        self.line_command(ctx, action);
                    }
                    Command::Jump => {
                        let target = self
                            .tools
                            .jump_back
                            .filter(|&(at, _)| at == cursor)
                            .map(|(_, from)| from)
                            .or_else(|| self.brackets.jump(cursor));
                        if let Some(at) = target {
                            self.move_to(ctx, CCursorRange::one(CCursor::new(at)), None);
                            self.tools.jump_back = Some((at, cursor));
                        }
                    }
                    Command::Inside => {
                        if let Some(range) = self.brackets.inside(cursor) {
                            self.move_to(ctx, range, None);
                        }
                    }
                    Command::Format => self.start_indent(ctx),
                    Command::Edit(edit) => {
                        if self.auto_pairs
                            && matches!(edit, Edit::Newline | Edit::Indent)
                            && (self.advance_block(ctx, matches!(edit, Edit::Indent))
                                || self.expand_block(ctx, 0))
                        {
                            ctx.request_repaint();
                            return;
                        }
                        let changes = (self.auto_indent && matches!(edit, Edit::Newline))
                            .then(|| self.indent_newline())
                            .flatten()
                            .or_else(|| {
                                edit.apply_for(
                                    self.engine,
                                    &self.text,
                                    self.selection,
                                    self.highlighted.as_ref(),
                                )
                            });
                        if let Some((text, range)) = changes {
                            self.move_to(ctx, range, Some(text));
                            self.text_changed();
                        }
                    }
                    _ => unreachable!(),
                }
            }
            Command::Open(_) => unreachable!(),
        }
        ctx.request_repaint();
    }
}

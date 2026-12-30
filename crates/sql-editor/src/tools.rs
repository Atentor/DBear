//! Tab-local editor commands, independent from the SQL connection.
mod bar;
mod markers;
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
    Edit(Edit),
    Close,
}

const MENU: &[(Command, &str, &str)] = &[
    (Command::Open(Panel::Find), "Localizar", "Ctrl+F"),
    (Command::Open(Panel::Replace), "Substituir", "Ctrl+H"),
    (Command::Open(Panel::Line), "Ir para linha", "Ctrl+L"),
    (Command::Jump, "Ir para o par", "Ctrl+Shift+["),
    (
        Command::Inside,
        "Selecionar entre delimitadores",
        "Ctrl+Shift+]",
    ),
    (
        Command::Edit(Edit::LineComment),
        "Comentar ou descomentar linhas",
        "Ctrl+/",
    ),
    (
        Command::Edit(Edit::BlockComment),
        "Comentar ou descomentar bloco",
        "Ctrl+Shift+/",
    ),
    (
        Command::Edit(Edit::Duplicate),
        "Duplicar linha ou seleção",
        "Ctrl+D",
    ),
];

pub fn shortcuts() -> impl Iterator<Item = (&'static str, &'static str)> {
    MENU.iter().map(|&(_, label, keys)| (label, keys)).chain([
        ("Abrir objeto no editor SQL", "Ctrl + clique"),
        ("Próxima ocorrência", "F3 ou Ctrl+K"),
        ("Ocorrência anterior", "Shift+F3 ou Ctrl+Shift+K"),
        ("Aumentar ou reduzir recuo", "Tab ou Shift+Tab"),
    ])
}

#[derive(Default)]
pub(super) struct Tools {
    panel: Option<Panel>,
    pending: Option<Command>,
    pub(super) search: Search,
    original: Option<Range<usize>>,
    line: String,
    jump_back: Option<(usize, usize)>,
}

impl Tools {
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
    pub fn open_search(&mut self) {
        self.tools.pending = Some(Command::Open(Panel::Find));
    }

    pub fn tools_menu(&mut self, ui: &mut Ui) {
        ui.set_min_width(266.);
        for &(command, label, keys) in MENU {
            if ui
                .add(egui::Button::new(label).shortcut_text(keys))
                .clicked()
            {
                self.tools.pending = Some(command);
                ui.close();
                ui.ctx().request_repaint();
            }
        }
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

    fn shortcut(&mut self, ui: &Ui) -> Option<Command> {
        let editing = ui.memory(|m| m.has_focus(self.id));
        let in_bar = self.tools_focused(ui.ctx());
        if !editing && !in_bar && ui.memory(|m| m.focused().is_some()) {
            return None;
        }
        let replacing = ui.memory(|m| m.has_focus(self.id.with("replacement")));
        let mut command = None;
        let mut prior_edit = false;
        ui.input_mut(|input| {
            input.events.retain(|event| {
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
                if m.alt || command.is_some() {
                    return true;
                }
                let ctrl = m.command || m.ctrl;
                let action = match (*key, ctrl, m.shift) {
                    (Key::F, true, false) => Command::Open(Panel::Find),
                    (Key::H, true, false) => Command::Open(Panel::Replace),
                    (Key::L, true, false) => Command::Open(Panel::Line),
                    (Key::F3, false, back) | (Key::K, true, back) => Command::Step(back),
                    (Key::Escape, false, _)
                        if self.tools.panel.is_some() && self.completion.is_none() =>
                    {
                        Command::Close
                    }
                    (Key::Enter, false, _) if in_bar && self.tools.panel == Some(Panel::Line) => {
                        Command::Go
                    }
                    (Key::Enter, false, false) if replacing => Command::Replace(false),
                    (Key::Enter, false, back) if in_bar => Command::Step(back),
                    _ if !editing => return true,
                    (Key::OpenBracket | Key::OpenCurlyBracket, true, true) => Command::Jump,
                    (Key::CloseBracket | Key::CloseCurlyBracket, true, true) => Command::Inside,
                    (Key::Slash | Key::Questionmark, true, true) => {
                        Command::Edit(Edit::BlockComment)
                    }
                    (Key::Slash, true, false) => Command::Edit(Edit::LineComment),
                    (Key::D, true, false) => Command::Edit(Edit::Duplicate),
                    (Key::Tab, false, true) => Command::Edit(Edit::Outdent),
                    (Key::Tab, false, false)
                        if self.completion.is_none() && !self.selection.is_empty() =>
                    {
                        Command::Edit(Edit::Indent)
                    }
                    (Key::Enter, false, false) if self.completion.is_none() => {
                        Command::Edit(Edit::Newline)
                    }
                    _ => {
                        prior_edit = true;
                        return true;
                    }
                };
                command = Some(action);
                false
            })
        });
        // A single frame can contain e.g. Paste followed by Enter. Let
        // TextEdit commit the earlier changes before reading its cursor.
        if editing && prior_edit && command.is_some() {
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
            Document::sync(
                &mut self.highlighted,
                &mut self.brackets,
                self.engine,
                &self.text,
            );
        }
        self.selection = selection;
        self.tools.jump_back = None;
        self.reveal_cursor = true;
        state.cursor.set_char_range(Some(selection));
        state.store(ctx, self.id);
    }

    pub(super) fn show_tools(&mut self, ui: &mut Ui) {
        let mut action = self.tools.pending.take().or_else(|| self.shortcut(ui));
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
            Command::Jump | Command::Inside | Command::Edit(_) => {
                self.focus = true;
                ctx.memory_mut(|m| m.request_focus(self.id));
                if matches!(action, Command::Jump | Command::Inside)
                    && let Some(doc) = &mut self.highlighted
                {
                    doc.finish_index(self.engine, &mut self.brackets);
                }
                match action {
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
                    Command::Edit(edit) => {
                        if let Some((text, range)) = edit.apply_for(
                            self.engine,
                            &self.text,
                            self.selection,
                            self.highlighted.as_ref(),
                        ) {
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

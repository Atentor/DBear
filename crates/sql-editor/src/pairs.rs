//! Pair only typed delimiters. Leave paste, IME composition, search fields,
//! and edits inside comments or quoted data to TextEdit.
use crate::{
    SqlEditor,
    sql::{self, Kind},
    syntax,
};
use database::Engine;
use egui::{
    Event, Key, Ui,
    text::{CCursor, CCursorRange},
};
use std::borrow::Cow;

#[cfg(test)]
mod tests;

fn closing(engine: Engine, c: char) -> Option<char> {
    Some(match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '\'' | '"' => c,
        '`' if engine == Engine::MySql => c,
        _ => return None,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Context {
    Code,
    MatchedClose,
    Quoted,
    EndQuote { empty: bool },
    OracleDelimiter,
    OracleClose,
}

impl Context {
    fn code(self) -> bool {
        matches!(self, Self::Code | Self::MatchedClose)
    }
}

// The lexer consumes EOF for unfinished tokens too. Probe from the same
// boundary, since a PostgreSQL escape string can continue on the next line.
fn unfinished(engine: Engine, text: &str) -> bool {
    let mut probe = String::with_capacity(text.len() + 1);
    probe.push_str(text);
    probe.push(' ');
    !matches!(sql::tokens(engine, &probe).last(), Some((Kind::Space, _)))
}

fn context(engine: Engine, text: &str, at: usize, outer: bool) -> Context {
    let mut start = 0;
    let track = text[at..].starts_with([')', ']', '}']);
    let mut expected = Vec::new();
    for (kind, raw) in sql::tokens(engine, text) {
        if start >= at {
            break;
        }
        let end = start + raw.len();
        if track && kind == Kind::Symbol {
            match raw {
                "(" => expected.push(')'),
                "[" => expected.push(']'),
                "{" => expected.push('}'),
                ")" | "]" | "}" => {
                    if expected.pop() != raw.chars().next() {
                        expected.clear();
                    }
                }
                ";" => expected.clear(),
                _ => (),
            }
        }
        if end >= at
            && (matches!(kind, Kind::Comment | Kind::Literal | Kind::Identifier)
                || kind == Kind::Parameter && raw.starts_with(":\""))
        {
            if outer
                && engine == Engine::PostgreSql
                && let Some(body) = syntax::routine_range(text, start, raw)
                && (body.start..=body.end).contains(&at)
            {
                return context(engine, &text[body.clone()], at - body.start, false);
            }
            if kind == Kind::Comment && (at < end || raw.starts_with("--") || raw.starts_with('#'))
            {
                return Context::Quoted;
            }
            let alternative = (engine == Engine::Oracle && kind == Kind::Literal)
                .then(|| raw.split_once('\''))
                .flatten()
                .filter(|(p, _)| p.eq_ignore_ascii_case("q") || p.eq_ignore_ascii_case("nq"));
            if let Some((prefix, _)) = alternative
                && at == start + prefix.len() + 1
                && text[at..].starts_with('\'')
            {
                return Context::OracleDelimiter;
            }
            if end == text.len() && end - at <= 2 && unfinished(engine, text) {
                return Context::Quoted;
            }
            if at == end {
                break;
            }
            if alternative.is_some()
                && at + 2 == end
                && text[at..].starts_with([')', ']', '}', '>'])
            {
                return Context::OracleClose;
            }
            if at + 1 == end
                && (text[at..].starts_with(['\'', '"', '`'])
                    || engine == Engine::SqlServer
                        && raw.starts_with('[')
                        && text[at..].starts_with(']'))
                && !raw.starts_with('$')
            {
                return Context::EndQuote {
                    empty: matches!(
                        raw,
                        "''" | "``" | "\"\"" | "[]" | "e''" | "E''" | "n''" | "N''" | ":\"\""
                    ),
                };
            }
            return Context::Quoted;
        }
        start = end;
    }
    if expected.last().is_some_and(|&c| text[at..].starts_with(c)) {
        Context::MatchedClose
    } else {
        Context::Code
    }
}

enum Input {
    Type(String),
    Erase,
}

fn input(engine: Engine, events: &[Event]) -> Option<Input> {
    let mut erase = false;
    let mut special = false;
    let mut typed = 0;
    for event in events {
        match event {
            Event::Text(s) => {
                typed += s.len();
                // Leave bulk input to TextEdit, without inserting each
                // character into a separate copy or rescanning per pair.
                if typed > 64 || s.contains(['\n', '\r', '\t']) {
                    return None;
                }
                special |= s.contains(['(', ')', '[', ']', '{', '}', '\'', '"'])
                    || engine == Engine::MySql && s.contains('`')
                    || engine == Engine::Oracle && s.contains(['<', '>']);
            }
            Event::Key {
                key: Key::Backspace,
                pressed: true,
                modifiers,
                ..
            } if modifiers.is_none() && !erase => erase = true,
            Event::Key {
                key:
                    Key::ArrowLeft
                    | Key::Backspace
                    | Key::ArrowRight
                    | Key::ArrowUp
                    | Key::ArrowDown
                    | Key::Delete
                    | Key::PageUp
                    | Key::PageDown
                    | Key::Enter
                    | Key::Tab
                    | Key::Home
                    | Key::End,
                pressed: true,
                ..
            }
            | Event::Paste(_)
            | Event::Copy
            | Event::Cut
            | Event::Ime(_)
            | Event::PointerButton { pressed: true, .. } => return None,
            Event::Key {
                pressed: true,
                modifiers,
                ..
            } if modifiers.command && !modifiers.alt => return None,
            _ => (),
        }
    }
    if erase {
        return (!events.iter().any(|e| matches!(e, Event::Text(_)))).then_some(Input::Erase);
    }
    special.then(|| {
        Input::Type(
            events
                .iter()
                .filter_map(|event| match event {
                    Event::Text(s) => Some(s.as_str()),
                    _ => None,
                })
                .collect(),
        )
    })
}

// Batch consecutive keystrokes in the bounded lexical window. An overtype
// moves only the cursor, and ordinary edits stay with TextEdit.
fn type_pairs(engine: Engine, text: &mut Cow<'_, str>, mut at: usize, typed: &str) -> bool {
    let mut handled = false;
    let mut budget = 8 * crate::indent::AUTO_BYTES;
    for c in typed.chars() {
        let next = &text[at..];
        let oracle_delimiter = engine == Engine::Oracle && next.starts_with('\'');
        let opening = closing(engine, c).or_else(|| (oracle_delimiter && c == '<').then_some('>'));
        let overtype = matches!(c, ')' | ']' | '}' | '\'' | '"' | '>' | '`') && next.starts_with(c);
        let boundary =
            next.is_empty() || next.starts_with(|x: char| x.is_whitespace() || ",;)]}".contains(x));
        if overtype || opening.is_some() && (boundary || oracle_delimiter) {
            // If a burst would require too many rescans, let TextEdit insert
            // the original events in order, never a partially processed batch.
            let Some(remaining) = budget.checked_sub(text.len()) else {
                return false;
            };
            budget = remaining;
            let state = context(engine, text, at, true);
            if overtype
                && matches!(
                    state,
                    Context::MatchedClose | Context::OracleClose | Context::EndQuote { .. }
                )
            {
                at += 1;
                handled = true;
                continue;
            }
            if let Some(close) = opening
                && match state {
                    // Reuse an orphaned closer, but never steal an outer one.
                    Context::Code => boundary && !next.starts_with(close),
                    Context::MatchedClose => true,
                    Context::OracleDelimiter => !matches!(c, '\'' | '"'),
                    _ => false,
                }
            {
                text.to_mut().insert(at, close);
                handled = true;
            }
        }
        text.to_mut().insert(at, c);
        at += c.len_utf8();
    }
    handled
}

impl SqlEditor {
    pub(super) fn pair_input(&mut self, ui: &Ui) {
        let Some(event) = ui.input(|i| input(self.engine, &i.events)) else {
            return;
        };
        if !self.can_analyze_input() {
            return;
        }
        let Some(doc) = self.highlighted.as_ref() else {
            return;
        };
        let [a, b] = self.selection.sorted_cursors();
        let start = doc.cursor_byte(a.index.0);
        let end = if a.index == b.index {
            start
        } else {
            doc.cursor_byte(b.index.0)
        };
        // Lexical pairs, unlike PL/SQL blocks, never span a top-level
        // semicolon. Include the entire selection when checking its ends.
        let scope = self
            .brackets
            .scope(start..end.max(start + 1), self.text.len());
        if scope.len() > crate::indent::AUTO_BYTES {
            return;
        }
        let at = start - scope.start;
        let source = &self.text[scope.clone()];
        let zone = |offset| context(self.engine, source, offset, true);
        let mut text = Cow::Borrowed(source);
        let mut selection = self.selection;
        let mut indent = 0;
        match &event {
            Input::Erase => {
                if a.index != b.index {
                    return;
                }
                let Some(left) = text[..at].chars().next_back() else {
                    return;
                };
                let Some(right) = closing(self.engine, left)
                    .or_else(|| (self.engine == Engine::Oracle && left == '<').then_some('>'))
                else {
                    return;
                };
                if !text[at..].starts_with(right)
                    || !matches!(
                        zone(at),
                        Context::MatchedClose
                            | Context::EndQuote { empty: true }
                            | Context::OracleClose
                            | Context::OracleDelimiter
                    )
                {
                    return;
                }
                text.to_mut().replace_range(at - 1..at + 1, "");
                selection = CCursorRange::one(CCursor::new(a.index.0 - 1));
            }
            Input::Type(typed) if a.index != b.index => {
                let end = end - scope.start;
                if typed.len() != 1 || !zone(at).code() || !zone(end).code() {
                    return;
                }
                let left = typed.chars().next().unwrap();
                let Some(right) = closing(self.engine, left) else {
                    return;
                };
                text.to_mut().insert(end, right);
                text.to_mut().insert(at, left);
                selection.primary.index.0 += 1;
                selection.secondary.index.0 += 1;
            }
            Input::Type(typed) => {
                if !type_pairs(self.engine, &mut text, at, typed) {
                    return;
                }
                selection = CCursorRange::one(CCursor::new(a.index.0 + typed.chars().count()));
                if self.auto_indent && typed.contains(['(', ' ', ';']) {
                    indent = typed.len();
                }
            }
        }
        ui.input_mut(|i| {
            i.events.retain(|e| {
                !matches!(
                    (&event, e),
                    (Input::Type(_), Event::Text(_))
                        | (
                            Input::Erase,
                            Event::Key {
                                key: Key::Backspace,
                                pressed: true,
                                ..
                            }
                        )
                )
            })
        });
        let changed = text != source;
        let replacement = changed.then(|| {
            if scope.len() == self.text.len() {
                return text.into_owned();
            }
            let mut result = String::with_capacity(self.text.len() - scope.len() + text.len());
            result.push_str(&self.text[..scope.start]);
            result.push_str(&text);
            result.push_str(&self.text[scope.end..]);
            result
        });
        self.dismiss_completion();
        self.move_to(ui.ctx(), selection, replacement);
        if changed {
            self.text_changed();
            if indent > 0 {
                self.try_indent(ui.ctx(), indent);
            }
        }
    }
}

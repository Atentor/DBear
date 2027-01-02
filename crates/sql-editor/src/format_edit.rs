//! Editor-side scope, lexical guards and caret mapping for SQL indentation.
mod blocks;
pub(super) use blocks::Fields;
mod manual;
use crate::{
    SqlEditor, dialect, indent,
    sql::{self, Kind},
    syntax,
};
use database::Engine;
use egui::{
    Context,
    text::{CCursor, CCursorRange},
};
pub(super) use manual::Pending;
use std::ops::Range;

// Limit context scans on the keystroke path. The bracket index can safely
// narrow PostgreSQL scripts at top-level semicolons, but not PL/SQL units.
const SCAN_BYTES: usize = 64 * 1024;
const AUTO_DOCUMENT_BYTES: usize = 1024 * 1024;

impl SqlEditor {
    // A semicolon inside a client script can be followed by raw COPY data.
    // Never try to infer SQL context from that payload alone.
    pub(super) fn can_analyze_input(&self) -> bool {
        self.text.len() <= AUTO_DOCUMENT_BYTES
            && (self.engine != Engine::PostgreSql
                || !indent::may_have_copy_data(&self.text)
                || self.text.len() <= SCAN_BYTES
                    && database::postgres_sql::check_copy(&self.text).is_ok())
    }

    pub fn indent_too_large(&self) -> bool {
        if self.text.len() <= indent::MAX_BYTES {
            return false;
        }
        if self.selection.is_empty() {
            return true;
        }
        // Counting bytes of a selection on a multi-megabyte line can take
        // a full scan per toolbar frame. Check exact UTF-8 size on the worker.
        let [start, end] = self.selection.sorted_cursors();
        end.index.0 - start.index.0 > indent::MAX_BYTES
    }

    pub(super) fn try_indent(&mut self, ctx: &Context, typed_bytes: usize) -> bool {
        if self.auto_pairs && self.in_block_header() {
            return false;
        }
        let Some((text, range)) = self.indent_at_keyword(typed_bytes) else {
            return false;
        };
        self.move_to(ctx, range, Some(text));
        self.text_changed();
        true
    }

    pub(super) fn indent_at_keyword(&self, typed_bytes: usize) -> Option<(String, CCursorRange)> {
        if !self.selection.is_empty()
            || typed_bytes > indent::AUTO_BYTES
            || self.text.len() > AUTO_DOCUMENT_BYTES
        {
            return None;
        }
        let caret = self
            .highlighted
            .as_ref()?
            .cursor_byte(self.selection.primary.index.0);
        let prefix = &self.text[..caret];
        // Enter and completion arrive at the end of the word. Text input
        // arrives after insertion of a delimiter. Don't act on a prefix
        // such as "and" while the user is still typing "android".
        let trigger = if typed_bytes == 0 {
            keyword(self.engine, prefix)
        } else {
            // A single frame may include the first letters after the space.
            let start = caret.checked_sub(typed_bytes)?;
            prefix
                .get(start..)?
                .rmatch_indices([' ', '\n', '(', ';'])
                .find_map(|(i, sep)| {
                    let pos = start + i;
                    if sep == ";" {
                        Some(pos..pos + 1)
                    } else {
                        keyword(self.engine, &prefix[..pos])
                    }
                })
        }?;
        let region = self.indent_region(trigger, Target::Keyword)?;
        if caret > region.range.end {
            return None;
        }
        // Only reflow the part already typed. Leave later lines, closing
        // delimiters and unfinished clauses ahead of the caret untouched.
        let range = region.range.start..caret;
        let prefix = &self.text[range.clone()];
        let (formatted, _) = indent::format_prefix(self.engine, prefix, self.eol(), region.body);
        (formatted != prefix).then(|| self.replace_prefix(range, formatted))
    }

    fn eol(&self) -> &'static str {
        if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        }
    }

    fn indent_region(&self, trigger: Range<usize>, target: Target) -> Option<Region> {
        let len = self.text.len();
        if len > AUTO_DOCUMENT_BYTES {
            return None;
        }
        let context = if len <= SCAN_BYTES {
            0..len
        } else if self.engine == Engine::PostgreSql {
            self.brackets.scope(trigger.clone(), len)
        } else {
            return None;
        };
        if context.len() > SCAN_BYTES || !self.can_analyze_input() {
            return None;
        }
        let mut scope = sql::command_range(
            self.engine,
            self.text.get(context.clone())?,
            trigger.start.checked_sub(context.start)?,
        );
        scope.start += context.start;
        scope.end += context.start;
        if scope.len() > indent::AUTO_BYTES
            || trigger.start < scope.start
            || trigger.end > scope.end
        {
            return None;
        }
        // A standalone procedural fragment can cross statement boundaries
        // (e.g. an IF pasted without CREATE FUNCTION). Use the formatter's
        // open blocks, never broaden what Ctrl+Enter would execute.
        if scope.start > 0
            && self.engine != Engine::SqlServer
            && context.start == 0
            && let Some(start) = indent::fragment_start(self.engine, &self.text[..scope.start])
        {
            if scope.end - start > indent::AUTO_BYTES {
                return None;
            }
            scope.start = start;
        }
        let mut region = editable(
            self.engine,
            &self.text[scope.clone()],
            trigger.start - scope.start..trigger.end - scope.start,
            target,
            true,
        )?;
        region.range.start += scope.start;
        region.range.end += scope.start;
        Some(region)
    }

    /// Enter is one undoable edit, even when a branch also has to dedent.
    pub(super) fn indent_newline(&self) -> Option<(String, CCursorRange)> {
        if !self.selection.is_empty() || self.text.len() > AUTO_DOCUMENT_BYTES {
            return None;
        }
        let caret = self
            .highlighted
            .as_ref()?
            .cursor_byte(self.selection.primary.index.0);
        let prefix = self.text[..caret].trim_end_matches([' ', '\t']);
        let (last, ch) = prefix.char_indices().next_back()?;
        // Keep the editor's paired-bracket newline and blank-line handling.
        if matches!(ch, '(' | '[' | '\n' | '\r') {
            return None;
        }
        let region = self.indent_region(last..prefix.len(), Target::Newline)?;
        let start = region.range.start;
        let (mut formatted, level) =
            indent::format_prefix(self.engine, &prefix[start..], self.eol(), region.body);
        // A predicate connector already starts a continuation line. Enter
        // confirms it, leaving the insertion point beside it, not below it.
        if let Some(trigger) = keyword(self.engine, prefix)
            && matches!(
                prefix[trigger.clone()].to_ascii_uppercase().as_str(),
                "AND" | "OR"
            )
            && self.indent_region(trigger, Target::Keyword).is_some()
        {
            formatted.push(' ');
            let end = self.text.len() - self.text[caret..].trim_start_matches([' ', '\t']).len();
            let mut result = self.replace_prefix(start..caret, formatted);
            if end > caret {
                let at = result.0.len() - (self.text.len() - caret);
                result.0.replace_range(at..at + end - caret, "");
            }
            return Some(result);
        }
        let Some(level) = level else {
            // Plain SQL still formats when Enter confirms a clause keyword.
            let trigger = keyword(self.engine, prefix)?;
            self.indent_region(trigger, Target::Keyword)?;
            let indent = formatted
                .rsplit('\n')
                .next()?
                .chars()
                .take_while(|c| matches!(c, ' ' | '\t'))
                .collect::<String>();
            formatted.push_str(self.eol());
            formatted.push_str(&indent);
            return Some(self.replace_prefix(start..caret, formatted));
        };
        formatted.push_str(self.eol());
        formatted.push_str(&"    ".repeat(level.min(32)));
        let mut result = self.replace_prefix(start..caret, formatted);
        // In a compact block, keep the closer on its own line. Its owner
        // can be several levels above the current CASE or exception arm.
        let remaining = &self.text[caret..];
        let rest = remaining.trim_start_matches([' ', '\t']);
        let first = rest
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .next()?;
        let closing_indent = if level == 0 {
            None
        } else if region.body
            && self.text.len() - rest.len() == region.range.end
            && rest.starts_with('$')
        {
            Some(0)
        } else if first.len() <= 9
            && matches!(
                first.to_ascii_uppercase().as_str(),
                "END" | "ELSE" | "ELSIF" | "ELSEIF" | "EXCEPTION" | "WHEN"
            )
        {
            let end = self.text.len() - rest.len() + first.len();
            let (split, _) =
                indent::format_prefix(self.engine, &self.text[start..end], self.eol(), region.body);
            split.rsplit_once('\n').and_then(|(_, line)| {
                let code = line.trim_start();
                (code == first).then_some(line.len() - code.len())
            })
        } else {
            None
        };
        if let Some(spaces) = closing_indent {
            let pos = result.0.len() - remaining.len();
            result.0.replace_range(
                pos..pos + remaining.len() - rest.len(),
                &format!("{}{}", self.eol(), " ".repeat(spaces)),
            );
        }
        Some(result)
    }

    fn replace_prefix(&self, range: Range<usize>, replacement: String) -> (String, CCursorRange) {
        let index = self.selection.primary.index.0 - self.text[range.clone()].chars().count()
            + replacement.chars().count();
        let mut text = self.text.to_string();
        text.replace_range(range, &replacement);
        (text, CCursorRange::one(CCursor::new(index)))
    }
}
fn keyword(engine: Engine, prefix: &str) -> Option<Range<usize>> {
    let start = prefix
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '_')
        .len();
    let word = &prefix[start..];
    (dialect::keyword(engine, word) || dialect::procedural_keyword(word))
        .then_some(start..prefix.len())
}

struct Region {
    range: Range<usize>,
    body: bool,
    sql_only: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Target {
    Keyword,
    Selection,
    Newline,
}

// A manual selection may include entire strings and comments. Neither
// typing nor Enter should interpret their contents as code. A PostgreSQL
// routine body, even without its closing tag, has its own token stream.
fn editable(
    engine: Engine,
    text: &str,
    range: Range<usize>,
    target: Target,
    outer: bool,
) -> Option<Region> {
    let mut pos = 0;
    let mut previous = "";
    let region = Region {
        range: 0..text.len(),
        body: !outer,
        sql_only: false,
    };
    for (kind, raw) in sql::tokens(engine, text) {
        if pos >= range.end {
            break;
        }
        let end = pos + raw.len();
        if end > range.start {
            let cuts_token = pos < range.start || end > range.end;
            if (cuts_token || target == Target::Newline)
                && matches!(
                    kind,
                    Kind::Literal | Kind::Identifier | Kind::Comment | Kind::Parameter
                )
            {
                if outer
                    && engine == Engine::PostgreSql
                    && kind == Kind::Literal
                    && let Some((body, sql_only)) = syntax::routine_info(text, pos, raw)
                    && range.start >= body.start
                    && range.end <= body.end
                {
                    let inner = range.start - body.start..range.end - body.start;
                    editable(engine, &text[body.clone()], inner, target, false)?;
                    return Some(Region {
                        range: body,
                        body: true,
                        sql_only,
                    });
                }
                if target == Target::Newline
                    && end == range.end
                    && kind == Kind::Comment
                    && (raw.starts_with("--") || raw.ends_with("*/"))
                {
                    return Some(region);
                }
                return None;
            }
            if target == Target::Keyword {
                return (pos == range.start
                    && end == range.end
                    && (raw == ";"
                        || kind == Kind::Word && !matches!(previous, "." | ":" | "::")))
                .then_some(region);
            }
        }
        pos = end;
        if !matches!(kind, Kind::Space | Kind::Comment) {
            previous = raw;
        }
    }
    (target != Target::Keyword).then_some(region)
}
// Indentation only changes whitespace. Keep the caret attached to the same
// code, including when an operator gains spaces or a clause moves down.
fn mapped_caret(source: &str, caret: usize, formatted: &str) -> usize {
    let prefix = &source[..caret];
    let count = prefix.chars().filter(|c| !c.is_ascii_whitespace()).count();
    let mut pos = formatted
        .char_indices()
        .filter(|(_, c)| !c.is_ascii_whitespace())
        .take(count)
        .last()
        .map_or(0, |(i, c)| i + c.len_utf8());
    if prefix.ends_with(char::is_whitespace) {
        // Immediately before a keyword, follow it past any new alignment
        // spaces. Inside a gap, retain the original offset instead.
        if source[caret..].starts_with(|c: char| !c.is_whitespace()) {
            return formatted.len() - formatted[pos..].trim_ascii_start().len();
        }
        let gap = prefix.len() - prefix.trim_ascii_end().len();
        pos += formatted[pos..]
            .bytes()
            .take(gap)
            .take_while(u8::is_ascii_whitespace)
            .count();
        if formatted[..pos].ends_with('\r') && formatted[pos..].starts_with('\n') {
            pos += 1;
        }
    }
    pos
}

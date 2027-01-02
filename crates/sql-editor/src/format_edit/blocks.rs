//! Complete procedural SQL only at a statement boundary. The fields are
//! ordinary SQL whitespace, so saved scripts never contain snippet markers.
mod existing;
mod fields;
pub(crate) use fields::Fields;

use super::{Region, Target};
use crate::{
    SqlEditor, indent,
    sql::{self, Kind},
};
use database::Engine;
use egui::{
    Context,
    text::{CCursor, CCursorRange},
};
use std::borrow::Cow;

struct Opener {
    region: Region,
    start: usize,
    word: String,
    lower: bool,
    end: usize,
    typed: usize,
    shares_closer: bool,
}

// Reuse the formatter's statement boundaries, including declarations, labels,
// handlers and the distinction between procedural CASE and CASE expressions.
fn procedural_head(engine: Engine, before: &str, opener: &str) -> Option<indent::Blocks> {
    let mut tokens = sql::tokens(engine, before)
        .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
        .peekable();
    let mut blocks = indent::Blocks::default();
    let mut parens = 0usize;
    let mut level = 0;
    let mut previous = Cow::Borrowed("");
    let oracle = engine == Engine::Oracle;
    while let Some(token @ (_, raw)) = tokens.next() {
        let next = tokens.peek().map_or(opener, |v| v.1);
        let key = indent::key(token, &previous);
        if !oracle && key == "BEGIN" && next.eq_ignore_ascii_case("atomic") {
            return None;
        }
        if raw == ")" {
            parens = parens.checked_sub(1)?;
        }
        blocks.layout(&mut level, &key, next, parens, engine);
        if raw == "(" {
            parens += 1;
        }
        previous = key;
    }
    (parens == 0 && blocks.allows_template(opener, &previous)).then_some(blocks)
}

impl SqlEditor {
    fn block_cursor(&self) -> Option<usize> {
        if self.text.len() > super::AUTO_DOCUMENT_BYTES {
            return None;
        }
        let doc = self.highlighted.as_ref()?;
        (self.view_revision.as_ptr() == std::sync::Arc::as_ptr(&self.text.0)
            || doc.matches(&self.text))
        .then(|| doc.cursor_byte(self.selection.primary.index.0))
    }

    pub(crate) fn at_block_opener(&self) -> bool {
        self.block_opener(0).is_some()
    }

    fn block_opener(&self, typed_bytes: usize) -> Option<Opener> {
        if !self.selection.is_empty() || typed_bytes > 64 {
            return None;
        }
        let caret = self.block_cursor()?;
        let prefix = &self.text[..caret];
        let prefix = if typed_bytes > 0 {
            // The first characters of a condition can arrive in the same
            // batch as the space. Never interpret a paste-sized edit.
            let from = caret.checked_sub(typed_bytes)?;
            let space = prefix.get(from..)?.find(' ')? + from;
            &prefix[..space]
        } else {
            prefix
        };
        let len = prefix
            .bytes()
            .rev()
            .take(8)
            .take_while(u8::is_ascii_alphabetic)
            .count();
        let start = prefix.len() - len;
        let raw = &prefix[start..];
        if !(2..=7).contains(&raw.len()) {
            return None;
        }
        let word = raw.to_ascii_uppercase();
        if !matches!(
            word.as_str(),
            "IF" | "WHILE" | "LOOP" | "FOR" | "FOREACH" | "BEGIN" | "DECLARE" | "CASE"
        ) {
            return None;
        }
        let typed = caret.saturating_sub(prefix.len() + 1);
        if typed != 0
            && (!matches!(word.as_str(), "IF" | "FOR" | "FOREACH" | "WHILE")
                || !self.text[caret - typed..caret]
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_'))
        {
            return None;
        }
        let region = self.indent_region(start..prefix.len(), Target::Keyword)?;
        if region.sql_only
            || self.engine == Engine::PostgreSql
                && !region.body
                && matches!(word.as_str(), "BEGIN" | "DECLARE")
            || self.engine == Engine::Oracle && word == "FOREACH"
        {
            return None;
        }
        let before = &prefix[region.range.start..start];
        if self.engine == Engine::SqlServer
            && !matches!(word.as_str(), "IF" | "WHILE")
            && !(word == "BEGIN" && typed_bytes == 0)
        {
            // Leave BEGIN + Space available for TRAN, TRY and CATCH.
            return None;
        }
        if self.engine == Engine::MySql
            && (matches!(word.as_str(), "DECLARE" | "FOR" | "FOREACH")
                || word == "BEGIN" && database::mysql_sql::verb(before).is_empty())
        {
            // A bare BEGIN opens a transaction. DECLARE adds a variable,
            // condition, handler or cursor inside an existing block.
            return None;
        }
        let blocks = procedural_head(self.engine, before, &word)?;
        // An existing header or expression to the right belongs to the user.
        let rest = &self.text[caret..];
        let remaining = rest.trim_start_matches([' ', '\t']);
        let tail = remaining.strip_prefix(';').unwrap_or(remaining);
        if !tail.is_empty()
            && !tail.starts_with(['\n', '\r'])
            && !(region.body && self.text.len() - tail.len() == region.range.end)
        {
            return None;
        }
        let end = self.text.len() - tail.len();
        Some(Opener {
            region,
            start,
            shares_closer: blocks.shares_closer(&word),
            word,
            lower: raw.as_bytes()[0].is_ascii_lowercase(),
            end,
            typed,
        })
    }

    pub(crate) fn expand_block(&mut self, ctx: &Context, typed_bytes: usize) -> bool {
        let Some(opener) = self.block_opener(typed_bytes) else {
            return false;
        };
        let Opener {
            region,
            start,
            word,
            lower,
            end,
            typed,
            shares_closer,
        } = opener;
        let line = self.text[..start]
            .rfind('\n')
            .map_or(0, |i| i + 1)
            .max(region.range.start);
        let current = &self.text[line..start];
        let eol = self.eol();
        let mut base = current;
        let formatted;
        if self.auto_indent {
            formatted = indent::format_prefix(
                self.engine,
                &self.text[region.range.start..start + word.len()],
                eol,
                region.body,
            )
            .0;
            let last = formatted.rsplit('\n').next().unwrap();
            base = &last[..last.len() - last.trim_start().len()];
        }
        let inline = !current.trim().is_empty();
        if inline && !self.auto_indent {
            return false;
        }
        let step = if self.auto_indent { "    " } else { "" };
        let inner = format!("{base}{step}");
        let close = match word.as_str() {
            "IF" | "WHILE" if self.engine == Engine::SqlServer => "END;",
            "WHILE" if self.engine == Engine::MySql => "END WHILE;",
            "IF" => "END IF;",
            "CASE" => "END CASE;",
            "BEGIN" | "DECLARE" => "END;",
            _ => "END LOOP;",
        };
        let scope_end = if region.body {
            region.range.end
        } else {
            self.text.len()
        };
        let Some(tail) = self.text.get(end..scope_end) else {
            return false;
        };
        if existing::has_closer(
            self.engine,
            tail,
            &word,
            if shares_closer { base } else { "" },
        ) {
            return false;
        }
        let mut insert = String::new();
        if inline {
            insert.push_str(eol);
        }
        insert.push_str(base);
        insert.push_str(&self.text[start..start + word.len()]);
        let generated = insert.len();
        let separator = match word.as_str() {
            "FOR" => " IN ",
            "FOREACH" => " IN ARRAY ",
            _ => "",
        };
        let header = match word.as_str() {
            "IF" | "WHILE" if self.engine == Engine::SqlServer => " BEGIN",
            "WHILE" if self.engine == Engine::MySql => " DO",
            "IF" | "CASE" => " THEN",
            "WHILE" | "FOR" | "FOREACH" => " LOOP",
            _ => "",
        };
        if word == "CASE" {
            insert.push_str(&format!("{eol}{inner}WHEN"));
        }
        if header.is_empty() {
            insert.push_str(eol);
            insert.push_str(&inner);
        } else {
            insert.push(' ');
        }
        let field = insert.len();
        insert.push_str(separator);
        insert.push_str(header);
        if word == "DECLARE" {
            insert.push_str(&format!("{eol}{base}BEGIN"));
        }
        if !header.is_empty() || word == "DECLARE" {
            insert.push_str(eol);
            insert.push_str(&inner);
            if word == "CASE" {
                insert.push_str(step);
            }
        }
        let body = insert.len();
        insert.push_str(eol);
        insert.push_str(base);
        insert.push_str(close);
        if lower {
            insert[generated..].make_ascii_lowercase();
        }
        if region.body && end == region.range.end && self.text[end..].starts_with('$') {
            insert.push_str(eol);
        }
        let from = if inline { start } else { line };
        let caret = self.block_cursor().unwrap();
        let fields = (body != field).then(|| {
            Fields::new(
                from,
                &insert,
                field,
                body,
                self.text.len() - end,
                separator.len(),
            )
        });
        // Preserve the spelling and Unicode characters of the typed value.
        insert.insert_str(field, &self.text[caret - typed..caret]);
        let index = self.selection.primary.index.0 - self.text[from..caret - typed].chars().count()
            + insert[..field].chars().count();
        let mut text = self.text.to_string();
        text.replace_range(from..end, &insert);
        self.move_to(ctx, CCursorRange::one(CCursor::new(index)), Some(text));
        self.text_changed();
        self.block_fields = fields;
        true
    }
}

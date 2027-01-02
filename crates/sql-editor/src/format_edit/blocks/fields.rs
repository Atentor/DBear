//! A field is the gap between two known pieces of a generated template.
//! Anchor the left side to the document start and the right side to its end.
//! This permits typing, deleting and pairing inside the gap without retaining
//! a snapshot of the script or interpreting a hand-written block as a snippet.
use super::{Engine, Kind, SqlEditor, Target, indent, sql};
use egui::{
    Context,
    text::{CCursor, CCursorRange},
};
use std::ops::Range;

pub(crate) struct Fields {
    start: usize,
    left: String,
    right: String,
    trailing: usize,
    body: usize,
    separator: usize,
}

impl Fields {
    pub(super) fn new(
        from: usize,
        insert: &str,
        first: usize,
        body: usize,
        trailing: usize,
        separator: usize,
    ) -> Self {
        Self {
            start: from,
            left: insert[..first].into(),
            right: insert[first..].into(),
            trailing,
            body: body - first,
            separator,
        }
    }

    fn range(&self, text: &str, at: usize) -> Option<Range<usize>> {
        let first = self.start + self.left.len();
        let end = text.len().checked_sub(self.trailing + self.right.len())?;
        (first <= at
            && at <= end
            && end - first <= indent::AUTO_BYTES
            && text.get(self.start..first)? == self.left
            && text.get(end..end + self.right.len())? == self.right)
            .then_some(first..end)
    }

    fn declaration(&self) -> bool {
        self.right.starts_with(['\n', '\r'])
    }

    // A developer may type part or all of the scaffold before pressing Tab.
    // Only remove generated words, never a word inside the edited value.
    fn next(&self, engine: Engine, value: &str) -> Option<Step<'_>> {
        let (separator, tail) = self.right[..self.body].split_at(self.separator);
        let mut code = sql::tokens(engine, value)
            .filter(|(k, _)| !matches!(k, Kind::Space | Kind::Comment))
            .peekable();
        let word = |token: (Kind, &str), expected: &str| {
            token.0 == Kind::Word && token.1.eq_ignore_ascii_case(expected)
        };
        if !separator.is_empty() {
            if !code.any(|t| word(t, "IN")) {
                return Some(Step::Range(separator));
            }
            let rest = &separator[" IN".len()..];
            if code.peek().is_none() {
                return Some(Step::Range(rest));
            }
            if !rest.trim().is_empty() {
                if !word(code.next()?, "ARRAY") {
                    return None;
                }
                if code.peek().is_none() {
                    return Some(Step::Range(" "));
                }
            }
        }
        let keyword = tail.trim_end();
        let typed =
            !self.declaration() && code.last().is_some_and(|t| word(t, keyword.trim_start()));
        Some(Step::Body(if typed { "" } else { keyword }))
    }
}

enum Step<'a> {
    Range(&'a str),
    Body(&'a str),
}

impl SqlEditor {
    pub(crate) fn in_generated_field(&self) -> bool {
        self.block_fields.as_ref().is_some_and(|fields| {
            self.block_cursor()
                .and_then(|at| fields.range(&self.text, at))
                .is_some_and(|field| {
                    self.selection.is_empty()
                        || self.highlighted.as_ref().is_some_and(|doc| {
                            let anchor = doc.cursor_byte(self.selection.secondary.index.0);
                            (field.start..=field.end).contains(&anchor)
                        })
                })
        })
    }

    pub(crate) fn in_block_header(&self) -> bool {
        self.block_fields.as_ref().is_some_and(|f| !f.declaration()) && self.in_generated_field()
    }

    pub(crate) fn advance_block(&mut self, ctx: &Context, tab: bool) -> bool {
        if !self.selection.is_empty() {
            return false;
        }
        let Some(fields) = &self.block_fields else {
            return false;
        };
        let Some(at) = self.block_cursor() else {
            return false;
        };
        let Some(field) = fields.range(&self.text, at) else {
            return false;
        };
        // Enter remains available for multiple declarations or splitting a
        // line mid-edit. Tab can leave a field even inside a completed pair.
        if !tab && (fields.declaration() || at != field.end) {
            return false;
        }
        let generated = fields.right[..fields.body].trim_end();
        let keyword = generated.split_ascii_whitespace().next_back().unwrap();
        let end = field.end + generated.len();
        let Some(region) = self.indent_region(end - keyword.len()..end, Target::Keyword) else {
            return false;
        };
        if !fields.declaration() && region.range.start > field.start {
            return false;
        }
        let value = &self.text[field.clone()];
        let Some(step) = fields.next(self.engine, value) else {
            return false;
        };
        let gap = |s: &str| usize::from(value.ends_with([' ', '\t']) && s.starts_with(' '));
        let mut index = self.selection.primary.index.0 + self.text[at..field.end].chars().count();
        let (range, code, more) = match step {
            Step::Range(separator) => {
                let code = separator[gap(separator)..].to_owned();
                (field.end..field.end + fields.separator, code, true)
            }
            Step::Body(keyword) => {
                let keyword = &keyword[gap(keyword)..];
                let mut range = field.end..field.end + fields.body;
                let mut code = format!("{keyword}{}", &self.text[end..range.end]);
                if self.auto_indent && !fields.declaration() {
                    let prefix = &self.text[region.range.start..field.end];
                    let (mut formatted, depth) = indent::format_prefix(
                        self.engine,
                        &format!("{prefix}{keyword}"),
                        self.eol(),
                        region.body,
                    );
                    if let Some(depth) = depth {
                        index -= prefix.chars().count();
                        range.start = region.range.start;
                        formatted.push_str(self.eol());
                        formatted.push_str(&"    ".repeat(depth.min(32)));
                        code = formatted;
                    }
                }
                (range, code, false)
            }
        };
        index += code.chars().count();
        let text = (code != self.text[range.clone()]).then(|| {
            let mut edited = self.text.to_string();
            edited.replace_range(range, &code);
            edited
        });
        if more {
            let fields = self.block_fields.as_mut().unwrap();
            fields.left.push_str(value);
            fields.left.push_str(&code);
            fields.body -= fields.separator;
            fields.right.drain(..fields.separator);
            fields.separator = 0;
        } else {
            self.block_fields = None;
        }
        let changed = text.is_some();
        self.move_to(ctx, CCursorRange::one(CCursor::new(index)), text);
        if changed {
            self.text_changed();
        }
        true
    }
}

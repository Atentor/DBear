//! Search ranges use bytes for Rust string edits and characters for egui.
use egui::{
    TextBuffer,
    text::{CCursor, CCursorRange},
};
use regex::{Regex, RegexBuilder};
use std::ops::Range;

pub(super) struct Hit {
    bytes: Range<usize>,
    pub chars: Range<usize>,
}

#[derive(Default)]
pub(super) struct Search {
    pub engine: database::Engine,
    pub query: String,
    pub replacement: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub scope: Option<Range<usize>>,
    pub hits: Vec<Hit>,
    pub current: Option<usize>,
    pub error: Option<String>,
    pub replaced: Option<usize>,
    pattern: Option<Regex>,
}

pub(super) fn selection_bytes(text: &str, selection: CCursorRange) -> Range<usize> {
    let [from, to] = selection
        .sorted_cursors()
        .map(|c| text.byte_index_from_char_index(c.index).0);
    from..to
}

impl Search {
    pub fn refresh(&mut self, text: &str, anchor: usize) {
        self.hits.clear();
        self.current = None;
        self.replaced = None;
        self.error = None;
        self.pattern = None;
        if self.query.is_empty() {
            return;
        }
        let pattern = if self.regex {
            self.query.clone()
        } else {
            regex::escape(&self.query)
        };
        let re = match RegexBuilder::new(&pattern)
            .case_insensitive(!self.case)
            .multi_line(true)
            .crlf(true)
            .build()
        {
            Ok(re) => re,
            Err(err) => {
                self.error = Some(err.to_string());
                return;
            }
        };
        let scope = self.scope.clone().unwrap_or(0..text.len());
        let mut byte = 0;
        let mut character = 0;
        let in_name = |c: char| {
            c.is_alphanumeric()
                || matches!(c, '_' | '$')
                || (self.engine == database::Engine::Oracle && c == '#')
        };
        for found in re.find_iter(&text[scope.clone()]) {
            let start = scope.start + found.start();
            let end = scope.start + found.end();
            if self.word
                && (text[..start].chars().next_back().is_some_and(in_name)
                    || text[end..].chars().next().is_some_and(in_name))
            {
                continue;
            }
            // Advance monotonically, even with many matches in a large script.
            let first = character + text[byte..start].chars().count();
            character = first + found.as_str().chars().count();
            byte = end;
            self.hits.push(Hit {
                bytes: start..end,
                chars: first..character,
            });
        }
        self.pattern = Some(re);
        self.step(anchor, false);
    }

    pub fn step(&mut self, anchor: usize, backwards: bool) {
        self.replaced = None;
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        let at = match self.current {
            Some(i) if !backwards => i + 1,
            Some(i) => i,
            None => self.hits.partition_point(|h| h.chars.start < anchor),
        };
        self.current = Some(if backwards { (at + n - 1) % n } else { at % n });
    }

    pub fn selection(&self) -> Option<CCursorRange> {
        let hit = self.hits.get(self.current?)?;
        Some(CCursorRange::two(
            CCursor::new(hit.chars.start),
            CCursor::new(hit.chars.end),
        ))
    }

    // Build a single edit against the original input. Replacement strings can
    // themselves match the pattern, so never search a partially edited buffer.
    pub fn replace(&mut self, text: &str, all: bool) -> Option<(String, CCursorRange)> {
        let pattern = self.pattern.as_ref()?;
        let hits = if all {
            self.hits.as_slice()
        } else {
            std::slice::from_ref(self.hits.get(self.current?)?)
        };
        let last = hits.last()?;
        let count = hits.len();
        let scope = self.scope.clone().unwrap_or(0..text.len());
        let mut output = String::with_capacity(text.len());
        let mut from = 0;
        for hit in hits {
            output.push_str(&text[from..hit.bytes.start]);
            if self.regex && self.replacement.contains('$') {
                let captures =
                    pattern.captures_at(&text[scope.clone()], hit.bytes.start - scope.start)?;
                captures.expand(&self.replacement, &mut output);
            } else {
                output.push_str(&self.replacement);
            }
            from = hit.bytes.end;
        }
        let caret = output.chars().count();
        let anchor = caret + usize::from(last.bytes.is_empty());
        output.push_str(&text[from..]);
        if let Some(scope) = &mut self.scope {
            scope.end = output.len() - (text.len() - scope.end);
        }
        self.refresh(&output, anchor);
        if all {
            self.current = None;
            self.replaced = Some(count);
        }
        let selection = self
            .selection()
            .unwrap_or_else(|| CCursorRange::one(CCursor::new(caret)));
        Some((output, selection))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_boundaries_navigation_and_literal_replacements() {
        let text = "🐻 Área área_id área$2 área ÁREA";
        let mut s = Search {
            query: "área".into(),
            word: true,
            replacement: "$1".into(),
            ..Default::default()
        };
        s.refresh(text, 0);
        assert_eq!(s.hits.len(), 3);
        assert_eq!(s.selection().unwrap().slice_str(text), "Área");
        s.step(0, true);
        assert_eq!(s.selection().unwrap().slice_str(text), "ÁREA");
        s.step(0, false);
        assert_eq!(s.current, Some(0));
        s.case = true;
        s.refresh(text, 0);
        assert_eq!(
            s.replace(text, true).unwrap().0,
            "🐻 Área área_id área$2 $1 ÁREA"
        );
    }

    #[test]
    fn regex_captures_stay_in_scope_even_as_replacements_grow() {
        let text = "í a1 a2 a3";
        let selection = CCursorRange::two(CCursor::new(7), CCursor::new(2));
        let mut s = Search {
            query: r"a(\d)".into(),
            regex: true,
            replacement: "á${1}_a".into(),
            scope: Some(selection_bytes(text, selection)),
            ..Default::default()
        };
        s.refresh(text, 0);
        let (one, next) = s.replace(text, false).unwrap();
        assert_eq!(one, "í á1_a a2 a3");
        assert_eq!(next.slice_str(&one), "a2");
        assert_eq!(s.replace(&one, true).unwrap().0, "í á1_a á2_a a3");
        s.query = "(".into();
        s.refresh("í á1_a á2_a a3", 0);
        assert!(s.error.is_some() && s.hits.is_empty());
    }
}

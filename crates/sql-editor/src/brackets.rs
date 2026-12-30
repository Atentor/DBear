use crate::sql::{self, Kind};
use egui::text::{CCursor, CCursorRange};

#[cfg_attr(test, derive(Debug, PartialEq))]
struct Bracket {
    at: usize,
    mate: Option<usize>,
    // Index of the enclosing opener immediately after this character.
    enclosing: Option<usize>,
}

/// Sorted by character offset, like egui's cursors. Cursor movement only
/// needs a binary search, even when the matching delimiter is far offscreen.
#[derive(Default)]
pub(super) struct Brackets(Vec<Bracket>, Vec<Boundary>);

/// Immediately after a top-level semicolon, the lexer has no pending
/// string, comment, escape continuation, parenthesis or bracket stack.
/// PostgreSQL also excludes BEGIN ATOMIC blocks, allowing completion to start
/// from a known boundary. Execution always uses its own dialect rules.
#[derive(Default, Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct Boundary {
    byte: usize,
    character: usize,
    entries: usize,
}

/// Unchanged bytes at either end of an edit. Compare whole blocks before
/// looking for the first unequal byte. The split may be inside a UTF-8 code
/// point, so callers must round outwards to a line or lexer boundary.
pub(super) struct Unchanged {
    pub prefix: usize,
    pub suffix: usize,
    /// From a safe lexer restart through the first common boundary.
    pub rescanned: std::ops::Range<usize>,
}

impl Unchanged {
    fn between(old: &str, new: &str) -> (usize, usize) {
        const BLOCK: usize = 1024;
        let (a, b) = (old.as_bytes(), new.as_bytes());
        let common = a.len().min(b.len());
        let mut prefix = 0;
        while prefix + BLOCK <= common && a[prefix..prefix + BLOCK] == b[prefix..prefix + BLOCK] {
            prefix += BLOCK;
        }
        while prefix < common && a[prefix] == b[prefix] {
            prefix += 1;
        }
        let mut suffix = 0;
        while suffix + BLOCK <= common - prefix
            && a[a.len() - suffix - BLOCK..a.len() - suffix]
                == b[b.len() - suffix - BLOCK..b.len() - suffix]
        {
            suffix += BLOCK;
        }
        while suffix < common - prefix && a[a.len() - suffix - 1] == b[b.len() - suffix - 1] {
            suffix += 1;
        }
        (prefix, suffix)
    }

    pub(super) fn unindexed(old: &str, new: &str) -> Self {
        let (prefix, suffix) = Self::between(old, new);
        Self {
            prefix,
            suffix,
            rescanned: 0..new.len(),
        }
    }
}

impl Brackets {
    pub(super) fn cache_bytes(&self) -> usize {
        self.0.capacity() * size_of::<Bracket>() + self.1.capacity() * size_of::<Boundary>()
    }

    #[cfg(test)]
    fn new(text: &str) -> Self {
        let mut index = Self::default();
        index.update(database::Engine::PostgreSql, "", text);
        index
    }

    pub(super) fn scope(
        &self,
        range: std::ops::Range<usize>,
        len: usize,
    ) -> std::ops::Range<usize> {
        let first = self.1.partition_point(|b| b.byte <= range.start);
        let last = self.1.partition_point(|b| b.byte < range.end);
        self.1[..first].last().map_or(0, |b| b.byte)..self.1.get(last).map_or(len, |b| b.byte)
    }

    pub(super) fn completion_start(&self, engine: database::Engine, cursor: usize) -> usize {
        // PL/SQL blocks can contain ordinary semicolons up to an isolated slash.
        if engine == database::Engine::Oracle {
            return 0;
        }
        let first = self.1.partition_point(|b| b.byte < cursor);
        self.1[..first].last().map_or(0, |b| b.byte)
    }

    pub(super) fn update(&mut self, engine: database::Engine, old: &str, text: &str) -> Unchanged {
        self.update_while(engine, old, text, || true).unwrap()
    }

    pub(super) fn update_while(
        &mut self,
        engine: database::Engine,
        old: &str,
        text: &str,
        mut current_revision: impl FnMut() -> bool,
    ) -> Option<Unchanged> {
        let (prefix, suffix) = Unchanged::between(old, text);
        let first = self.1.partition_point(|b| b.byte <= prefix);
        let start = self.1[..first].last().copied().unwrap_or_default();
        let mut entries: Vec<Bracket> = Vec::new();
        let mut boundaries = Vec::new();
        let mut stack = Vec::new();
        let mut depth = 0usize;
        let mut block = sql::AtomicBlock::default();
        let mut current = start;
        let mut resume = None;
        for (i, (kind, token)) in sql::tokens(engine, &text[start.byte..]).enumerate() {
            if i % 1024 == 0 && !current_revision() {
                return None;
            }
            let at = current.character;
            current.byte += token.len();
            current.character += token.chars().count();
            if engine == database::Engine::PostgreSql
                && !matches!(kind, Kind::Comment | Kind::Space)
            {
                block.consume(token);
            }
            if kind != Kind::Symbol {
                continue;
            }
            let mut mate = None;
            match token {
                "(" | "[" => {
                    depth += usize::from(token == "(");
                    stack.push((token, entries.len()));
                }
                ")" | "]" => {
                    depth = depth.saturating_sub(usize::from(token == ")"));
                    if let Some((opener, i)) = stack.pop()
                        && matches!((opener, token), ("(", ")") | ("[", "]"))
                    {
                        entries[i].mate = Some(at);
                        mate = Some(entries[i].at);
                    }
                }
                ";" => {
                    stack.clear();
                    if depth == 0 && block.depth == 0 {
                        current.entries = start.entries + entries.len();
                        boundaries.push(current);
                        // Reuse a suffix only when both lexers agree at its
                        // boundary. Quotes and comments can carry across edits.
                        if current.byte >= text.len() - suffix {
                            let previous = old.len() - (text.len() - current.byte);
                            if let Ok(i) = self.1.binary_search_by_key(&previous, |b| b.byte) {
                                resume = Some(i);
                                break;
                            }
                        }
                    }
                    continue;
                }
                _ => continue,
            }
            entries.push(Bracket {
                at,
                mate,
                enclosing: stack.last().map(|&(_, i)| start.entries + i),
            });
        }
        let (end, stop) = if let Some(i) = resume {
            let prior = self.1[i];
            for b in &mut self.0[prior.entries..] {
                b.at = b.at - prior.character + current.character;
                b.mate = b.mate.map(|at| at - prior.character + current.character);
                b.enclosing = b.enclosing.map(|j| j - prior.entries + current.entries);
            }
            for b in &mut self.1[i + 1..] {
                b.byte = b.byte - prior.byte + current.byte;
                b.character = b.character - prior.character + current.character;
                b.entries = b.entries - prior.entries + current.entries;
            }
            (prior.entries, i + 1)
        } else {
            (self.0.len(), self.1.len())
        };
        self.0.splice(start.entries..end, entries);
        self.1.splice(first..stop, boundaries);
        Some(Unchanged {
            prefix,
            suffix,
            rescanned: start.byte..current.byte,
        })
    }

    pub(super) fn adjacent(&self, cursor: usize) -> Option<(usize, Option<usize>)> {
        let i = self.0.partition_point(|b| b.at < cursor);
        let left = self.0[..i].last().filter(|b| b.at + 1 == cursor);
        let right = self.0.get(i).filter(|b| b.at == cursor);
        // Between two openers or two closers prefer the inner pair.
        let bracket = right
            .filter(|b| b.mate.is_some_and(|end| end > cursor))
            .or(left.filter(|b| b.mate.is_some()))
            .or(right)
            .or(left)?;
        Some((bracket.at, bracket.mate))
    }

    pub(super) fn jump(&self, cursor: usize) -> Option<usize> {
        let (at, mate) = self.adjacent(cursor)?;
        // Keep the caret on the same side of the pair (inside or outside).
        Some(mate? + usize::from(cursor == at))
    }

    pub(super) fn inside(&self, cursor: usize) -> Option<CCursorRange> {
        let (a, b) = match self.adjacent(cursor) {
            Some((at, Some(mate))) => (at, mate),
            _ => {
                let i = self.0.partition_point(|b| b.at < cursor);
                let opener = &self.0[self.0[..i].last()?.enclosing?];
                (opener.at, opener.mate?)
            }
        };
        Some(CCursorRange::two(
            CCursor::new(a.min(b) + 1),
            CCursor::new(a.max(b)),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_index_equals_full_scan_after_multiline_and_utf8_edits() {
        let sql = "select f(1);\nselect $q$; ([🐻])$q$;\nselect q'[a; ()]';\n/* (; */ select [b];\nselect (x + (y))";
        for engine in [database::Engine::Oracle, database::Engine::PostgreSql] {
            let mut index = Brackets::default();
            index.update(engine, "", sql);
            for (offset, ch) in sql.char_indices() {
                for replacement in ["(", ";", "", "á🐻;", "*/", "'", "/*", "$q$"] {
                    let mut edited = sql.to_owned();
                    edited.replace_range(offset..offset + ch.len_utf8(), replacement);
                    index.update(engine, sql, &edited);
                    let mut expected = Brackets::default();
                    expected.update(engine, "", &edited);
                    assert_eq!(index.0, expected.0, "{engine:?} {edited}");
                    assert_eq!(index.1, expected.1, "{engine:?} {edited}");
                    index.update(engine, &edited, sql);
                }
            }
        }
    }

    #[test]
    fn ignores_quoted_and_commented_symbols_and_counts_unicode() {
        let sql = "á🐻('(', \"]\", $tag$[)$tag$, /* ( /* ] */ ] */ -- [\n ç)";
        let index = Brackets::new(sql);
        let end = sql.chars().count();
        assert_eq!(index.0.len(), 2);
        assert_eq!(index.adjacent(2), Some((2, Some(end - 1))));
        assert_eq!(index.adjacent(end), Some((end - 1, Some(2))));
        assert_eq!(index.adjacent(5), None);
        assert_eq!(
            index.inside(5).unwrap().slice_str(sql),
            &sql["á🐻(".len()..sql.len() - 1]
        );
    }

    #[test]
    fn jumps_from_either_side_and_prefers_the_inner_pair() {
        let index = Brackets::new("([abc])");
        for (start, end) in [(0, 7), (1, 6), (2, 5)] {
            assert_eq!(index.jump(start), Some(end));
            assert_eq!(index.jump(end), Some(start));
        }
        assert_eq!(index.adjacent(1), Some((1, Some(5))));
        assert_eq!(index.adjacent(6), Some((5, Some(1))));
        assert_eq!(index.jump(3), None);
    }

    #[test]
    fn selects_the_innermost_content_including_after_a_nested_expression() {
        let sql = "f(arr[abc] + xyz)";
        let index = Brackets::new(sql);
        for cursor in [5, 7, 10] {
            assert_eq!(index.inside(cursor).unwrap().slice_str(sql), "abc");
        }
        for cursor in [1, 3, 13, sql.len()] {
            assert_eq!(
                index.inside(cursor).unwrap().slice_str(sql),
                "arr[abc] + xyz"
            );
        }
        assert_eq!(index.inside(0), None);
        assert!(Brackets::new("()").inside(1).unwrap().is_empty());
    }

    #[test]
    fn unfinished_or_mismatched_pairs_do_not_cross_statements() {
        let index = Brackets::new("(a; b) [x) (y");
        for cursor in [0, 5, 7, 9, 11] {
            assert_eq!(index.adjacent(cursor), Some((cursor, None)));
            assert_eq!(index.jump(cursor), None);
            assert_eq!(index.inside(cursor), None);
        }
        assert_eq!(Brackets::default().adjacent(0), None);
    }
}

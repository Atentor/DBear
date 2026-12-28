use crate::sql::{self, Kind};
use egui::text::{CCursor, CCursorRange};

struct Bracket {
    at: usize,
    mate: Option<usize>,
    // Index of the enclosing opener immediately after this character.
    enclosing: Option<usize>,
}

/// Sorted by character offset, like egui's cursors. Cursor movement only
/// needs a binary search, even when the matching delimiter is far offscreen.
#[derive(Default)]
pub(super) struct Brackets(Vec<Bracket>);

impl Brackets {
    #[cfg(test)]
    fn new(text: &str) -> Self {
        Self::for_engine(database::Engine::PostgreSql, text)
    }

    pub(super) fn for_engine(engine: database::Engine, text: &str) -> Self {
        let mut entries: Vec<Bracket> = Vec::new();
        let mut stack = Vec::new();
        let mut offset = 0;
        for (kind, token) in sql::tokens(engine, text) {
            let at = offset;
            offset += token.chars().count();
            if kind != Kind::Symbol {
                continue;
            }
            let mut mate = None;
            match token {
                "(" | "[" => stack.push((token, entries.len())),
                ")" | "]" => {
                    if let Some((opener, i)) = stack.pop()
                        && matches!((opener, token), ("(", ")") | ("[", "]"))
                    {
                        entries[i].mate = Some(at);
                        mate = Some(entries[i].at);
                    }
                }
                ";" => {
                    stack.clear();
                    continue;
                }
                _ => continue,
            }
            entries.push(Bracket {
                at,
                mate,
                enclosing: stack.last().map(|&(_, i)| i),
            });
        }
        Self(entries)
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

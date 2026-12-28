//! Pure edits. Compute byte offsets once and restore the selection in characters.
use crate::sql::{self, Kind};
use egui::{
    TextBuffer,
    text::{CCursor, CCursorRange},
};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(super) enum Edit {
    LineComment,
    BlockComment,
    Indent,
    Outdent,
    Duplicate,
    Newline,
}

impl Edit {
    #[cfg(test)]
    fn apply(self, text: &str, selection: CCursorRange) -> Option<(String, CCursorRange)> {
        self.apply_for(database::Engine::PostgreSql, text, selection, None)
    }

    pub(super) fn apply_for(
        self,
        engine: database::Engine,
        text: &str,
        selection: CCursorRange,
        document: Option<&crate::layout::Document>,
    ) -> Option<(String, CCursorRange)> {
        let [start, end] = selection.sorted_cursors().map(|c| {
            let pos = document.map_or_else(
                || text.byte_index_from_char_index(c.index).0,
                |doc| doc.cursor_byte(c.index.0),
            );
            // Do not insert text in the middle of a Windows line ending.
            pos - usize::from(text[..pos].ends_with('\r') && text[pos..].starts_with('\n'))
        });
        let mut range = start..end;
        let first = text[..start].rfind('\n').map_or(0, |n| n + 1);
        // An endpoint at column one belongs to the preceding selected line.
        let last = if start < end && text[..end].ends_with('\n') {
            end - 1
        } else {
            text[end..].find('\n').map_or(text.len(), |n| end + n)
        };
        let lines = &text[first..last];
        let eol =
            if lines.ends_with('\r') || (last == text.len() && text[..first].ends_with("\r\n")) {
                "\r\n"
            } else {
                "\n"
            };
        let lines = lines.strip_suffix('\r').unwrap_or(lines);
        let mut out = String::with_capacity(text.len() + 128);
        out.push_str(text);
        match self {
            Self::Indent if range.is_empty() => return None, // ordinary Tab is handled by egui
            Self::LineComment | Self::Indent | Self::Outdent => {
                let edited = self.lines(lines, first, &mut range);
                if edited == lines {
                    return None;
                }
                out.replace_range(first..first + lines.len(), &edited);
            }
            Self::BlockComment => {
                let (at, body) = if range.is_empty() {
                    (first, lines)
                } else {
                    (start, &text[range.clone()])
                };
                // Keep indentation and any final line ending outside the markers.
                let at = at + body.len() - body.trim_ascii_start().len();
                let body = body.trim_ascii();
                if body.is_empty() && !range.is_empty() {
                    return None;
                }
                let (replacement, shift) = block(engine, body)?;
                out.replace_range(at..at + body.len(), &replacement);
                if range.is_empty() {
                    let caret = if start < at {
                        start
                    } else if start > at + body.len() {
                        start - body.len() + replacement.len()
                    } else {
                        at + (start - at)
                            .saturating_add_signed(shift)
                            .min(replacement.len())
                    };
                    range = caret..caret;
                } else {
                    range.end = end - body.len() + replacement.len();
                }
            }
            Self::Duplicate => {
                if range.is_empty() {
                    let duplicate = format!("{eol}{lines}");
                    out.insert_str(first + lines.len(), &duplicate);
                    range = start + duplicate.len()..start + duplicate.len();
                } else {
                    out.insert_str(end, &text[range.clone()]);
                    range = end..end + range.len();
                }
            }
            Self::Newline => {
                let prefix = &text[first..start];
                let indent = &prefix[..indent_len(prefix)];
                let mut insert = format!("{eol}{indent}");
                let before = text[..start].trim_end_matches([' ', '\t']);
                if before.ends_with(['(', '['])
                    && let Some((Kind::Symbol, open)) = sql::tokens(engine, before).last()
                {
                    insert.push('\t');
                    let rest = text[end..].trim_start_matches([' ', '\t']);
                    if rest.starts_with(if open == "(" { ')' } else { ']' }) {
                        range.end = text.len() - rest.len();
                        out.insert_str(range.end, &format!("{eol}{indent}"));
                    }
                }
                out.replace_range(range, &insert);
                let caret = start + insert.len();
                range = caret..caret;
            }
        }
        let cursor = |pos| CCursor::new(out[..pos].chars().count());
        let mut result = CCursorRange::two(cursor(range.start), cursor(range.end));
        if selection.is_sorted() {
            std::mem::swap(&mut result.primary, &mut result.secondary);
        }
        Some((out, result))
    }

    fn lines(self, lines: &str, first: usize, range: &mut Range<usize>) -> String {
        let mut out = String::with_capacity(lines.len());
        let mut nonempty = lines
            .lines()
            .map(|s| &s[indent_len(s)..])
            .filter(|s| !s.is_empty())
            .peekable();
        let uncomment = matches!(self, Self::LineComment)
            && nonempty.peek().is_some()
            && nonempty.all(|s| s.starts_with("--"));
        let multi = lines.contains('\n');
        for (i, line) in lines.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let prefix = indent_len(line);
            let (offset, remove, add) = match self {
                _ if multi && line.trim_ascii().is_empty() => (0, 0, ""),
                Self::Outdent if line.starts_with('\t') => (0, 1, ""),
                Self::Outdent => (
                    0,
                    line.bytes().take(4).take_while(|&b| b == b' ').count(),
                    "",
                ),
                Self::Indent => (0, 0, "\t"),
                Self::LineComment if uncomment => (
                    prefix,
                    if line[prefix..].starts_with("-- ") {
                        3
                    } else {
                        2
                    },
                    "",
                ),
                Self::LineComment => (prefix, 0, "-- "),
                _ => unreachable!(),
            };
            let base = first + out.len();
            let at = base + offset;
            let adjust = |p: usize| {
                if p < at {
                    p
                } else {
                    p.saturating_sub(remove).max(at) + add.len()
                }
            };
            if range.start != base || range.start == range.end {
                range.start = adjust(range.start);
            }
            range.end = adjust(range.end);
            out.push_str(&line[..offset]);
            out.push_str(add);
            out.push_str(&line[offset + remove..]);
        }
        out
    }
}

fn indent_len(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

fn block(engine: database::Engine, body: &str) -> Option<(String, isize)> {
    // Inside a PostgreSQL block comment even delimiters inside SQL strings
    // affect nesting. A sentinel distinguishes an unterminated comment.
    let whole = |s: &str| {
        let test = format!("{s};");
        matches!(sql::tokens(engine, &test).next(), Some((Kind::Comment, raw)) if raw == s)
    };
    if let Some(inner) = body.strip_prefix("/*").and_then(|s| s.strip_suffix("*/"))
        && whole(body)
    {
        if let Some(inner) = inner.strip_prefix(' ').and_then(|s| s.strip_suffix(' ')) {
            return Some((inner.to_owned(), -3));
        }
        return Some((inner.to_owned(), -2));
    }
    let wrapped = format!("/* {body} */");
    whole(&wrapped).then_some((wrapped, 3))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(from: usize, to: usize) -> CCursorRange {
        CCursorRange::two(CCursor::new(from), CCursor::new(to))
    }

    #[test]
    fn line_commands_round_trip_reversed_selection_and_crlf() {
        let sql = "  á\r\n\r\n\t中\r\nfim";
        let range = span(11, 0);
        assert_eq!(range.slice_str(sql), "  á\r\n\r\n\t中\r\n");
        let (s, r) = Edit::LineComment.apply(sql, range).unwrap();
        assert_eq!(s, "  -- á\r\n\r\n\t-- 中\r\nfim");
        assert_eq!(Edit::LineComment.apply(&s, r), Some((sql.into(), range)));
        let (s, r) = Edit::Indent.apply(sql, range).unwrap();
        assert_eq!(s, "\t  á\r\n\r\n\t\t中\r\nfim");
        assert_eq!(Edit::Outdent.apply(&s, r), Some((sql.into(), range)));
    }

    #[test]
    fn caret_follows_code_and_unindent_stops_at_line_start() {
        assert_eq!(
            Edit::LineComment.apply("  é", span(3, 3)),
            Some(("  -- é".into(), span(6, 6)))
        );
        assert_eq!(
            Edit::Outdent.apply("á\n    x", span(3, 3)),
            Some(("á\nx".into(), span(2, 2)))
        );
        assert_eq!(Edit::Outdent.apply("á", span(0, 1)), None);
        assert_eq!(Edit::Indent.apply("á", span(1, 1)), None);
    }

    #[test]
    fn block_preserves_nested_comments_and_never_exposes_a_hidden_statement() {
        let sql = "  a /* ü */ b\r\nnext";
        let range = span(15, 0);
        let (s, r) = Edit::BlockComment.apply(sql, range).unwrap();
        assert_eq!(s, "  /* a /* ü */ b */\r\nnext");
        assert_eq!(Edit::BlockComment.apply(&s, r), Some((sql.into(), range)));
        assert_eq!(
            Edit::BlockComment.apply("SELECT '*/'; DROP TABLE t", span(0, 0)),
            None
        );
        assert_eq!(
            Edit::BlockComment
                .apply("/*a*/ + /*b*/", span(1, 1))
                .unwrap()
                .0,
            "/* /*a*/ + /*b*/ */"
        );
    }

    #[test]
    fn duplicate_copies_selection_or_line_including_last_without_newline() {
        assert_eq!(
            Edit::Duplicate.apply("a🍉b", span(2, 1)),
            Some(("a🍉🍉b".into(), span(3, 2)))
        );
        assert_eq!(
            Edit::Duplicate.apply("a\r\né", span(4, 4)),
            Some(("a\r\né\r\né".into(), span(7, 7)))
        );
    }

    #[test]
    fn newline_aligns_closer_and_ignores_quoted_or_commented_openers() {
        assert_eq!(
            Edit::Newline.apply("  α()\r\n", span(4, 4)),
            Some(("  α(\r\n  \t\r\n  )\r\n".into(), span(9, 9)))
        );
        for sql in ["-- (", "SELECT '(", "/* (", "DO $$ ("] {
            let i = sql.len();
            assert_eq!(
                Edit::Newline.apply(sql, span(i, i)).unwrap().0,
                format!("{sql}\n")
            );
        }
        assert_eq!(
            Edit::Newline.apply("\tfoo", span(2, 4)),
            Some(("\tf\n\t".into(), span(4, 4)))
        );
    }
}

//! Shared scanner for the editor colors and the statement under the cursor.
//! Assumes PostgreSQL's default standard_conforming_strings = on.

use database::{Engine, oracle_sql};
pub use oracle_sql::Kind;

/// Return the end of a string or quoted identifier, including doubled quotes.
/// An unclosed delimiter must consume the rest of the buffer.
fn quoted(s: &str, quote: u8, escapes: bool) -> usize {
    let bytes = s.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if bytes.get(i + 1) != Some(&quote) {
                return i + 1;
            }
            i += 2;
        } else if escapes && bytes[i] == b'\\' {
            i += 2;
        } else {
            i += 1;
        }
    }
    bytes.len()
}

fn block_comment(s: &str) -> usize {
    let mut depth = 1;
    let mut i = 2;
    while let Some(pair) = s.as_bytes().get(i..i + 2) {
        match pair {
            b"/*" => depth += 1,
            b"*/" => {
                depth -= 1;
                if depth == 0 {
                    return i + 2;
                }
            }
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    s.len()
}

fn word_start(c: char) -> bool {
    c == '_' || c.is_ascii_alphabetic() || !c.is_ascii()
}

fn dollar_literal(s: &str) -> Option<usize> {
    let (tag, body) = s[1..].split_once('$')?;
    if tag.starts_with(|c: char| c.is_ascii_digit())
        || !tag.chars().all(|c| word_start(c) || c.is_ascii_digit())
    {
        return None;
    }
    let delimiter = &s[..tag.len() + 2];
    Some(
        body.find(delimiter)
            .map_or(s.len(), |n| 2 * delimiter.len() + n),
    )
}

pub fn tokens(engine: Engine, sql: &str) -> impl Iterator<Item = (Kind, &str)> {
    // Only the selected lexer advances.
    let mut pg = postgres_tokens(sql);
    let mut oracle = oracle_sql::tokens(sql);
    std::iter::from_fn(move || match engine {
        Engine::PostgreSql => pg.next(),
        Engine::Oracle => oracle.next(),
    })
}

fn postgres_tokens(mut sql: &str) -> impl Iterator<Item = (Kind, &str)> {
    use Kind::*;
    // PostgreSQL permits a continued E'...' string on the following line
    // without repeating E before the opening quote.
    let mut escape = false;
    let mut newline = false;
    std::iter::from_fn(move || {
        let first = sql.chars().next()?;
        let continued_escape = first == '\'' && escape && newline;
        let (kind, end) = match first {
            '-' if sql.starts_with("--") => (Comment, sql.find(['\r', '\n']).unwrap_or(sql.len())),
            '/' if sql.starts_with("/*") => (Comment, block_comment(sql)),
            'e' | 'E' if sql[1..].starts_with('\'') => {
                (Literal, 1 + quoted(&sql[1..], b'\'', true))
            }
            '\'' => (Literal, quoted(sql, b'\'', continued_escape)),
            '"' => (Identifier, quoted(sql, b'"', false)),
            ':' if sql.starts_with("::") => (Symbol, 2),
            '$' if sql.as_bytes().get(1).is_some_and(u8::is_ascii_digit) => {
                let digits = sql[1..].bytes().take_while(u8::is_ascii_digit).count();
                (Parameter, 1 + digits)
            }
            '$' => dollar_literal(sql).map_or((Symbol, 1), |n| (Literal, n)),
            c if word_start(c) => {
                let n = sql.find(|x: char| !word_start(x) && !x.is_ascii_digit() && x != '$');
                (Word, n.unwrap_or(sql.len()))
            }
            c if c.is_ascii_whitespace() => {
                let n = sql.find(|x: char| !x.is_ascii_whitespace());
                (Space, n.unwrap_or(sql.len()))
            }
            '0'..='9' => {
                let n = sql.find(|x: char| !x.is_ascii_digit() && x != '.' && x != '_');
                (Number, n.unwrap_or(sql.len()))
            }
            _ => (Symbol, first.len_utf8()),
        };
        let (token, rest) = sql.split_at(end);
        sql = rest;
        match kind {
            Space => newline |= token.contains(['\n', '\r']),
            Comment if first == '-' => {}
            _ => {
                escape = continued_escape || (kind == Literal && matches!(first, 'e' | 'E'));
                newline = false;
            }
        }
        Some((kind, token))
    })
}

/// End of the first line and start of the last line in a whitespace token.
/// A Windows CRLF counts as a single line break.
pub(super) fn blank_lines(space: &str) -> Option<(usize, usize)> {
    let first = space.find(['\r', '\n'])?;
    let after = first
        + if space[first..].starts_with("\r\n") {
            2
        } else {
            1
        };
    let last = space[after..].rfind(['\r', '\n'])?;
    Some((first, after + last + 1))
}

/// Untrimmed byte range of the cursor's command, shared by execution and completion.
pub fn command_range(engine: Engine, sql: &str, cursor: usize) -> std::ops::Range<usize> {
    if engine == Engine::Oracle {
        return oracle_sql::command_range(sql, cursor);
    }
    let mut start = 0;
    let mut end = 0;
    let mut parens = 0_usize;
    let mut block_depth = 0_usize;
    let mut begin = false;
    for (kind, token) in postgres_tokens(sql) {
        let offset = end;
        end += token.len();
        if kind == Kind::Space
            && parens == 0
            && block_depth == 0
            && let Some((before, after)) = blank_lines(token)
        {
            if cursor <= offset + before {
                return start..offset + before;
            }
            if cursor < offset + after {
                return cursor..cursor;
            }
            start = offset + after;
            begin = false;
            continue;
        }
        if matches!(kind, Kind::Space | Kind::Comment) {
            continue;
        }
        // SQL-standard routine bodies can contain semicolons without
        // dollar quoting. CASE ... END also occurs within these bodies.
        if (begin && token.eq_ignore_ascii_case("atomic"))
            || (block_depth > 0 && token.eq_ignore_ascii_case("case"))
        {
            block_depth += 1;
        } else if token.eq_ignore_ascii_case("end") {
            block_depth = block_depth.saturating_sub(1);
        }
        begin = token.eq_ignore_ascii_case("begin");
        match token {
            "(" => parens += 1,
            ")" => parens = parens.saturating_sub(1),
            ";" if parens == 0 && block_depth == 0 => {
                let after = &sql[end..];
                if cursor < end
                    || (cursor == end && after.starts_with(char::is_whitespace))
                    || (after.trim_ascii_start().is_empty() && blank_lines(after).is_none())
                {
                    break;
                }
                start = end;
                continue;
            }
            _ => {}
        }
    }
    start..end
}

#[cfg(test)]
fn statement(sql: &str, cursor: usize) -> &str {
    statement_for(Engine::PostgreSql, sql, cursor)
}

pub fn statement_for(engine: Engine, sql: &str, cursor: usize) -> &str {
    let range = command_range(engine, sql, cursor);
    let block = &sql[range.clone()];
    let mut first = range.start;
    for (kind, token) in tokens(engine, block) {
        if matches!(kind, Kind::Space | Kind::Comment) {
            first += token.len();
            continue;
        }
        if token == ";"
            || (engine == Engine::Oracle && token == "/")
            || (cursor < first && !sql[cursor..first].trim_matches([' ', '\t']).is_empty())
        {
            break;
        }
        return block.trim_ascii();
    }
    ""
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(sql: &str, needle: &str) -> String {
        statement(sql, sql.find(needle).unwrap()).to_owned()
    }

    #[test]
    fn blank_lines_separate_commands_but_not_ordinary_line_breaks() {
        for newline in ["\n", "\r\n", "\r"] {
            let first = format!("select *{newline}  from tbvideos a");
            let sql = format!("{first}{newline} \t {newline}{newline}  where a.title = 'ação';");
            assert_eq!(statement(&sql, first.len()), first);
            assert_eq!(at(&sql, "\t"), "");
            assert_eq!(at(&sql, "  where"), "where a.title = 'ação';");
            assert_eq!(at(&sql, "ação"), "where a.title = 'ação';");
        }
        let sql = "select 1\n\nselect 2; select 3\n\nselect 4";
        for (at_text, expected) in [
            ("1", "select 1"),
            ("2", "select 2;"),
            ("3", "select 3"),
            ("4", "select 4"),
        ] {
            assert_eq!(at(sql, at_text), expected);
        }
        assert_eq!(statement("select 1;\n\n", 11), "");
    }

    #[test]
    fn embedded_blank_lines_stay_inside_their_construct() {
        for block in [
            "select 'a\n\nb'",
            "select \"a\n\nb\" from t",
            "select /* outer /* x\n\ny */ */ 1",
            "select * from (select 1\n\nunion all select 2) t",
            "do $tag$ begin\n\nperform 1; end $tag$;",
            "create procedure p() language sql begin atomic select 1;\n\nselect 2; end;",
        ] {
            let sql = format!("{block}\n\nselect 42");
            assert_eq!(at(&sql, "\n\n"), block);
            assert_eq!(at(&sql, "42"), "select 42");
        }
    }

    #[test]
    fn cursor_scope_includes_the_terminator() {
        let sql = "select 1;  \n  select 2;\n\nselect 3;\n";
        assert_eq!(at(sql, ";  "), "select 1;");
        assert_eq!(at(sql, "  \n"), "select 1;");
        assert_eq!(at(sql, "  select"), "select 2;");
        assert_eq!(at(sql, "2;"), "select 2;");
        assert_eq!(at(sql, "\nselect 3"), "");
        assert_eq!(statement(sql, sql.len()), "select 3;");
        assert_eq!(at("select 1;  -- hi\ndelete from t;", "hi"), "");
        assert_eq!(at("/* x */ ;", "x"), "");
        assert_eq!(statement("", 0), "");
        assert_eq!(statement("select 1", 8), "select 1");
        assert_eq!(at("delete from t;select 1;", "select"), "select 1;");
        assert_eq!(at("delete from t; select 1;", "select"), "select 1;");
    }

    #[test]
    fn punctuation_inside_strings_comments_and_identifiers() {
        let query = r#"select 'não; d''água', "a"";ç", E'it\'s;ok', coluna$tag$
             /* a /* ; */ ; */ -- ; ;
             from dados;"#;
        let sql = format!("select 0; {query} delete from t;");
        assert_eq!(at(&sql, "água"), query);
        assert_eq!(at(&sql, "from dados"), query);
        assert_eq!(at(&sql, "delete"), "delete from t;");
        assert_eq!(at("select 'xx; DELETE;", "DELETE"), "select 'xx; DELETE;");
        let escaped = "select E'first' -- hold\n'it\\'s; DELETE;';";
        assert_eq!(at(escaped, "DELETE"), escaped);
    }

    #[test]
    fn routines_are_atomic() {
        for body in [
            "do $$ begin perform 1; perform 2; end $$;",
            "do $ação$ begin perform $$;$$; perform 2; end $ação$;",
            "create procedure p() language sql begin atomic select case when true then 1 end; select 2; end;",
        ] {
            let sql = format!("select 0; {body} drop table t;");
            assert_eq!(at(&sql, "2;"), body);
            assert_eq!(at(&sql, "drop"), "drop table t;");
        }
    }
}

#[cfg(test)]
#[test]
fn oracle_caret_executes_one_unit_and_preserves_explicit_selections() {
    use egui::text::{CCursor, CCursorRange};
    let block = "DECLARE x VARCHAR2(30); BEGIN\n\nx := q'[á';\n/\nval]';\nIF x IS NOT NULL THEN NULL; END IF;\nEND;";
    let script = format!("select 1 from dual;\n{block}\n/\nselect 2 from dual;");
    let mut editor = crate::SqlEditor::new(&script);
    editor.set_engine(Engine::Oracle);
    for (needle, expected) in [
        ("1 from", "select 1 from dual"),
        ("val", block),
        ("THEN", block),
        ("END;", block),
        ("2 from", "select 2 from dual"),
    ] {
        let pos = script[..script.find(needle).unwrap()].chars().count();
        editor.selection = CCursorRange::one(CCursor::new(pos));
        assert_eq!(
            database::oracle_statements(&editor.current_sql()),
            [expected]
        );
    }
    editor.selection = CCursorRange::two(CCursor::new(script.chars().count()), CCursor::new(0));
    assert_eq!(
        database::oracle_statements(&editor.current_sql()),
        ["select 1 from dual", block, "select 2 from dual"]
    );
}

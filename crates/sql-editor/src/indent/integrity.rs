//! Whitespace is not always trivia. Validate the proposed layout with the
//! database scanners before exposing it to the editor.
use super::{Token, operator};
use crate::sql::{self, Kind};
use database::Engine;

/// The underlying scanner treats 1..10 as one numeric token, but 1 .. 10
/// as two numbers and two symbols. Use one representation for layout and
/// validation without collecting another token vector for either side.
pub(super) fn tokens(engine: Engine, source: &str) -> impl Iterator<Item = Token<'_>> {
    let mut lexer = sql::tokens(engine, source).peekable();
    let mut pending = [None, None];
    std::iter::from_fn(move || {
        if let Some(token) = pending[0].take() {
            pending[0] = pending[1].take();
            return Some(token);
        }
        let token @ (kind, raw) = lexer.next()?;
        if kind == Kind::Number
            && let Some((start, end)) = raw.split_once("..")
        {
            pending[0] = Some((Kind::Symbol, ".."));
            pending[1] = (!end.is_empty()).then_some((kind, end));
            Some((kind, start))
        } else if raw == "." && lexer.next_if_eq(&(Kind::Symbol, ".")).is_some() {
            Some((Kind::Symbol, ".."))
        } else {
            Some(token)
        }
    })
}

pub(super) fn preserved(engine: Engine, before: &str, after: &str) -> bool {
    compare(engine, before, after, engine == Engine::PostgreSql)
}

pub(super) fn preserved_fragment(engine: Engine, before: &str, after: &str) -> bool {
    compare(engine, before, after, false)
}

struct Part<'a> {
    token: Token<'a>,
    gap: &'a str,
    start: usize,
}

fn parts(engine: Engine, text: &str) -> impl Iterator<Item = Part<'_>> {
    let mut stream = tokens(engine, text).peekable();
    let mut pos = 0;
    std::iter::from_fn(move || {
        let gap = stream
            .next_if(|(k, s)| *k == Kind::Space && s.is_ascii())
            .map_or("", |(_, s)| s);
        let token = stream.next()?;
        let start = pos + gap.len();
        pos = start + token.1.len();
        Some(Part { token, gap, start })
    })
}

fn compare(engine: Engine, before: &str, after: &str, routines: bool) -> bool {
    if before == after {
        return true;
    }
    let mut output = parts(engine, after);
    let mut statement = 0;
    let mut prev = (Kind::Space, "");
    let mut custom_op = false;
    let mut exponent = false;
    let mut go = false;
    for a in parts(engine, before) {
        let Some(b) = output.next() else { return false };
        let (kind, raw) = a.token;
        go |= engine == Engine::SqlServer && kind == Kind::Word && raw.eq_ignore_ascii_case("go");
        if a.token != b.token
            && !(routines
                && kind == Kind::Literal
                && b.token.0 == Kind::Literal
                && same_body(&before[statement..], raw, b.token.1))
        {
            return false;
        }
        if engine == Engine::Oracle
            && raw == "/"
            && isolated(before, a.start) != isolated(after, b.start)
        {
            return false;
        }
        // PostgreSQL concatenates string constants across line breaks.
        if kind == Kind::Literal
            && prev.0 == Kind::Literal
            && a.gap.contains(['\r', '\n']) != b.gap.contains(['\r', '\n'])
        {
            return false;
        }
        if a.gap.is_empty() != b.gap.is_empty() {
            let (pk, p) = prev;
            // A basic comparison can be followed by a signed operand (x<=-1),
            // but the sign in a PostgreSQL operator such as @>- belongs to it.
            let sign =
                matches!(p, "=" | "<" | ">" | "*" | "/") && matches!(raw, "+" | "-") && !custom_op;
            if operator(p) && operator(raw) && !sign
                || p == ":"
                    && (matches!(kind, Kind::Word | Kind::Identifier | Kind::Number) || raw == "=")
                || p == "." && matches!(kind, Kind::Number)
                || pk == Kind::Number && kind == Kind::Word
                || exponent && matches!(raw, "+" | "-")
                || exponent && kind == Kind::Number
                || kind == Kind::Literal && matches!(p, "B" | "b" | "X" | "x" | "N" | "n")
                || matches!(p, "U" | "u") && raw == "&"
                || p == "&" && matches!(kind, Kind::Literal | Kind::Identifier)
            {
                return false;
            }
        }
        if raw == ";" {
            statement = a.start + 1;
        }
        exponent = a.gap.is_empty()
            && (prev.0 == Kind::Number && raw.eq_ignore_ascii_case("e")
                || exponent && matches!(raw, "+" | "-"));
        custom_op = engine == Engine::PostgreSql
            && operator(raw)
            && (custom_op && a.gap.is_empty() || "~!@#%^&|`?".contains(raw));
        prev = a.token;
    }
    output.next().is_none() && (!go || database::mssql_sql::preserves_batches(before, after))
}

// Oracle uses a slash alone on its line to end a PL/SQL unit.
pub(crate) fn isolated(sql: &str, pos: usize) -> bool {
    let indent = |c: char| c.is_whitespace() && !matches!(c, '\r' | '\n');
    let left = sql[..pos].trim_end_matches(indent);
    let right = sql[pos + 1..].trim_start_matches(indent);
    (left.is_empty() || left.ends_with(['\r', '\n']))
        && (right.is_empty() || right.starts_with(['\r', '\n']))
}

// Only the owning statement may designate a dollar literal as executable
// code. Nested literals (including dynamic SQL) must match byte for byte.
fn same_body(statement: &str, original: &str, proposed: &str) -> bool {
    let Some(tag) = original.strip_prefix('$').and_then(|s| s.find('$')) else {
        return false;
    };
    let delim = &original[..tag + 2];
    let Some(a) = original[delim.len()..].strip_suffix(delim) else {
        return false;
    };
    let Some(b) = proposed
        .strip_prefix(delim)
        .and_then(|s| s.strip_suffix(delim))
    else {
        return false;
    };
    let tokens: Vec<_> = sql::tokens(Engine::PostgreSql, statement)
        .take_while(|(_, s)| *s != ";")
        .collect();
    crate::syntax::routine_body(&tokens).is_some_and(|i| std::ptr::eq(tokens[i].1, original))
        && preserved_fragment(Engine::PostgreSql, a, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Engine::{Oracle, PostgreSql};

    #[test]
    fn accepts_layout_changes_around_intact_operators_binds_and_ranges() {
        for engine in [PostgreSql, Oracle] {
            for (a, b) in [
                ("for i in 1..10 loop", "for i in 1 .. 10 loop"),
                ("for i in 0..n loop", "for i in 0 .. n loop"),
                ("for i in lo..hi loop", "for i in lo .. hi loop"),
                ("x:=-1e-5;", "x := -1e-5;"),
                ("id=:id and x<=-1", "id = :id\n   and x <= -1"),
                ("select  'a'\n'b'", "select 'a'\r\n  'b'"),
            ] {
                assert!(preserved(engine, a, b), "{engine:?}: {a}");
            }
        }
        assert!(preserved(PostgreSql, "j->>'x'=$1", "j ->> 'x' = $1"));
        assert!(preserved(
            Oracle,
            "begin null;end;\n/",
            "begin\n    null;\nend;\n  /"
        ));
    }

    #[test]
    fn rejects_changed_tokens_and_significant_whitespace() {
        for (a, b) in [
            ("select a", "select a;"),
            ("select a,b", "select b,a"),
            ("select 'a  b'", "select 'a b'"),
            ("select \"a  b\"", "select \"a b\""),
            ("select 1 -- comment\n,2", "select 1 -- comment ,2"),
            ("select /* a  b */ 1", "select /* a b */ 1"),
            ("select :name", "select : name"),
            ("select :name", "select :other"),
            ("a<>b", "a < > b"),
            ("x: =y", "x := y"),
            ("1e-5", "1e - 5"),
            ("1e-5", "1e- 5"),
            ("1e5", "1 e5"),
            (".5", ". 5"),
            ("'a'\n'b'", "'a' 'b'"),
        ] {
            for engine in [PostgreSql, Oracle] {
                assert!(!preserved(engine, a, b), "{engine:?}: {a}");
                assert!(!preserved(engine, b, a), "{engine:?}: {b}");
            }
        }
        for (a, b) in [
            ("a->>b", "a -> > b"),
            ("a@>-b", "a @> -b"),
            ("U&\"abc\"", "U & \"abc\""),
            ("X'ff'", "X 'ff'"),
            ("$1::int", "$2::int"),
            ("$a$ x  y $a$", "$a$ x y $a$"),
        ] {
            assert!(!preserved(PostgreSql, a, b), "{a}");
        }
        assert!(!preserved(Oracle, "end;\n/\nselect 1", "end; / select 1"));
        assert!(!preserved(Oracle, "q'[a  b]'", "q'[a b]'"));
    }

    #[test]
    fn validates_only_the_declared_routine_body_and_never_its_literals() {
        let a = "select 1; DO $p$begin execute $$SELECT  a$$;end;$p$;";
        let b = "select 1;\nDO $p$\nbegin\n    execute $$SELECT  a$$;\nend;\n$p$;";
        assert!(preserved(PostgreSql, a, b));
        assert!(!preserved_fragment(PostgreSql, a, b));
        assert!(!preserved(
            PostgreSql,
            a,
            &b.replace("SELECT  a", "SELECT a")
        ));
        assert!(!preserved(PostgreSql, a, &b.replace("execute", "perform")));
        assert!(!preserved(PostgreSql, a, &b.replace("$p$", "$q$")));
        assert!(preserved(
            PostgreSql,
            "create function f() returns int as $$select  1$$ language sql;",
            "create function f() returns int as $$\nselect 1\n$$ language sql;"
        ));
        assert!(!preserved(
            PostgreSql,
            "DO $$print(  1)$$ language plpython3u;",
            "DO $$print(1)$$ language plpython3u;"
        ));
    }
}

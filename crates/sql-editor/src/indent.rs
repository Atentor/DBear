//! Indent the editor's actual tokens. Only gaps are rewritten, so incomplete
//! statements, spelling, parameter names and protected text survive typing.
use crate::sql::{self, Kind};
use database::Engine;
use std::borrow::Cow;

mod blocks;
mod integrity;
mod parse;
mod query;
use query::{Scope, query_head};
#[cfg(test)]
mod complex_tests;
#[cfg(test)]
mod performance_tests;
pub(super) use blocks::Blocks;
pub(super) use integrity::isolated;

type Token<'a> = (Kind, &'a str);

pub(super) const MAX_BYTES: usize = 4 * 1024 * 1024;
// Typing runs on the UI thread. Manual formatting can use a worker.
pub(super) const AUTO_BYTES: usize = 16 * 1024;
const MAX_TOKENS: usize = 1024 * 1024;

pub(super) fn may_have_copy_data(text: &str) -> bool {
    static STREAM: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    STREAM
        .get_or_init(|| regex::Regex::new("(?i-u:stdin|stdout)").unwrap())
        .is_match(text)
}

pub(crate) fn format_sql(engine: Engine, source: &str, eol: &str) -> String {
    checked_layout(engine, source, eol, false, true).0
}

pub(super) fn format_selection(engine: Engine, source: &str, eol: &str, body: bool) -> String {
    checked_layout(engine, source, eol, body, true).0
}

pub(super) fn valid_edit(engine: Engine, before: &str, after: &str) -> bool {
    integrity::preserved(engine, before, after) && parse::consistent(engine, before, after)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Script,
    Fragment,
    Body,
}

/// Run the exact same layout up to the cursor. The returned depth can be
/// used for Enter even before there is a token on the next line.
pub(super) fn format_prefix(
    engine: Engine,
    source: &str,
    eol: &str,
    inside_body: bool,
) -> (String, Option<usize>) {
    if source.len() > AUTO_BYTES {
        return (source.into(), None);
    }
    checked_layout(
        engine,
        source,
        eol,
        inside_body,
        source.trim_ascii_end().ends_with(';'),
    )
}

fn checked_layout(
    engine: Engine,
    source: &str,
    eol: &str,
    inside_body: bool,
    check_tree: bool,
) -> (String, Option<usize>) {
    if source.is_empty() || source.len() > MAX_BYTES {
        return (source.into(), None);
    }
    let result = format_script(
        engine,
        source,
        eol,
        if inside_body {
            Mode::Fragment
        } else {
            Mode::Script
        },
    );
    let safe = if inside_body {
        integrity::preserved_fragment(engine, source, &result.0)
    } else {
        integrity::preserved(engine, source, &result.0)
    };
    if safe && (!check_tree || parse::consistent(engine, source, &result.0)) {
        result
    } else {
        (source.into(), None)
    }
}

pub(super) fn key<'a>((kind, text): Token<'a>, previous: &str) -> Cow<'a, str> {
    match kind {
        Kind::Word if text.len() <= 16 && !matches!(previous, ":" | "." | "@") => {
            text.to_ascii_uppercase().into()
        }
        Kind::Symbol => text.into(),
        _ => "".into(),
    }
}

/// Standalone procedural snippets can span several execution commands.
/// The common case (ordinary SQL) only checks the first word of each
/// statement, streaming the lexer without building a token or output vector.
pub(super) fn fragment_start(engine: Engine, prefix: &str) -> Option<usize> {
    let mut lexer = sql::tokens(engine, prefix).peekable();
    let mut start = None;
    let mut head = true;
    let mut block = Blocks::default();
    let mut previous = Cow::Borrowed("");
    let mut level = 0;
    let mut depth = 0usize;
    let mut offset = 0;
    let oracle = engine == Engine::Oracle;
    while let Some(token @ (kind, raw)) = lexer.next() {
        let at = offset;
        offset += raw.len();
        if oracle && raw == "/" && integrity::isolated(prefix, at) {
            start = None;
            head = true;
            continue;
        }
        if kind == Kind::Space {
            if !oracle && sql::blank_lines(raw).is_some() {
                head = true;
            }
            continue;
        }
        if kind == Kind::Comment {
            continue;
        }
        if start.is_none() {
            if !head
                || kind != Kind::Word
                || ![
                    "begin", "declare", "if", "for", "foreach", "while", "loop", "case",
                ]
                .iter()
                .any(|s| raw.eq_ignore_ascii_case(s))
            {
                head = raw == ";" || oracle && raw == "/";
                continue;
            }
            start = Some(at);
            block = Blocks::default();
            previous = Cow::Borrowed("");
            level = 0;
            depth = 0;
        }
        while let Some((_, text)) = lexer.next_if(|(k, _)| matches!(k, Kind::Comment | Kind::Space))
        {
            offset += text.len();
        }
        let next = lexer.peek().map_or("", |v| v.1);
        let word = key(token, &previous);
        if raw == ")" {
            depth = depth.saturating_sub(1);
        }
        block.layout(&mut level, &word, next, depth, engine);
        if raw == "(" {
            depth += 1;
        }
        if !block.open() {
            start = None;
            head = raw == ";";
        }
        previous = word;
    }
    start
}

const INDENT: &str = "    ";

fn operator(s: &str) -> bool {
    s.len() == 1 && "+-*/<>=~!@#%^&|`?".contains(s)
}

fn space_before(
    prev: Token<'_>,
    key: &str,
    current: Token<'_>,
    next: &str,
    gap: &str,
    unary: bool,
    oracle: bool,
) -> bool {
    let (kind, text) = current;
    let (pk, p) = prev;
    match (p, text) {
        // Don't turn separate operators into a comment, or split an operator.
        _ if kind == Kind::Comment || pk == Kind::Comment => true,
        _ if operator(p) && operator(text) => !gap.is_empty(),
        (":", "=") => false,
        ("..", _) | (_, "..") => true,
        (_, ":") if next == "=" => true,
        (":", _) | (_, ":") => !gap.is_empty() || operator(p) || p == ",",
        (_, "," | ";" | ")" | "]" | "::") | ("(" | "[" | "::", _) => false,
        (_, ".") if next.starts_with(|c: char| c.is_ascii_digit()) => {
            !gap.is_empty() || operator(p)
        }
        (_, ".") | (".", _) => false,
        (_, "[") => false,
        ("@" | "%", _) | (_, "@" | "%") if oracle => !gap.is_empty(),
        ("&", _) | (_, "&") if gap.is_empty() => false, // U&"..." / substitution variables
        _ if unary => false,
        (_, "(") if matches!(pk, Kind::Word | Kind::Identifier) => matches!(
            key,
            "SELECT"
                | "INSERT"
                | "FROM"
                | "WHERE"
                | "JOIN"
                | "ON"
                | "USING"
                | "HAVING"
                | "IN"
                | "IS"
                | "NOT"
                | "EXISTS"
                | "OVER"
                | "AS"
                | "OR"
                | "AND"
                | "WHEN"
                | "THEN"
                | "ELSE"
                | "BY"
                | "IF"
                | "ELSIF"
                | "VALUES"
                | "WITH"
                | "DISTINCT"
                | "RETURN"
                | "FILTER"
                | "GROUP"
                | "MATERIALIZED"
                | "LATERAL"
                | "UNION"
        ),
        _ if !gap.is_empty() || operator(p) || operator(text) || matches!(p, "," | ")" | "]") => {
            true
        }
        _ => false,
    }
}

// Don't reflow inline COPY data, client directives, or embedded Java source.
fn unsupported(engine: Engine, tokens: &[Token<'_>], source: &str) -> bool {
    if engine == Engine::SqlServer {
        return false;
    }
    if engine == Engine::MySql {
        // DELIMITER is line-oriented. Never move it into SQL or split its value.
        return tokens
            .iter()
            .any(|(k, s)| *k == Kind::Word && s.eq_ignore_ascii_case("delimiter"));
    }
    if engine == Engine::PostgreSql {
        return tokens.iter().any(|(_, s)| *s == "\\")
            || tokens.iter().any(|(_, s)| s.eq_ignore_ascii_case("copy"))
                && database::postgres_sql::check_copy(source).is_err();
    }
    let mut java = false;
    for &(kind, text) in tokens {
        if matches!(kind, Kind::Space | Kind::Comment) {
            continue;
        }
        if java && text.eq_ignore_ascii_case("source") {
            return true;
        }
        java = text.eq_ignore_ascii_case("java");
    }
    database::oracle_sql::has_sqlplus_directive(source)
}

fn format_script(engine: Engine, source: &str, eol: &str, mode: Mode) -> (String, Option<usize>) {
    let mut tokens = Vec::new();
    for token in integrity::tokens(engine, source) {
        if tokens.len() == MAX_TOKENS {
            return (source.into(), None);
        }
        tokens.push(token);
    }
    if mode == Mode::Script && unsupported(engine, &tokens, source) {
        return (source.into(), None);
    }
    let oracle = engine == Engine::Oracle;
    let mut out = String::with_capacity(source.len());
    // A huge leading margin repeated on every new line must not turn a
    // small command into a multi-megabyte replacement.
    let max_output = (source.len().saturating_mul(4) + 4096).min(16 * 1024 * 1024);
    let mut scope = Scope::default();
    let mut stack = Vec::new();
    let mut block = Blocks::default();
    let mut prev = (Kind::Space, "");
    let mut prev_key = Cow::Borrowed("");
    let mut gap = "";
    let mut after_line = false;
    let mut unary = false;
    let mut custom_operator = false;
    let mut line_level = 0;
    let mut margin = "";
    let mut body = None;
    for (i, &token @ (kind, raw)) in tokens.iter().enumerate() {
        if engine == Engine::PostgreSql
            && mode == Mode::Script
            && (i == 0 || tokens[i - 1].1 == ";")
        {
            let end = tokens[i..]
                .iter()
                .position(|(_, t)| *t == ";")
                .map_or(tokens.len(), |n| n + i);
            body = crate::syntax::routine_body(&tokens[i..end]).map(|index| index + i);
        }
        if kind == Kind::Space {
            gap = raw;
            continue;
        }
        let comment = kind == Kind::Comment;
        let next = if comment {
            ""
        } else {
            tokens[i + 1..]
                .iter()
                .find(|(k, _)| !matches!(k, Kind::Space | Kind::Comment))
                .map_or("", |v| v.1)
        };
        let word = key(token, &prev_key);
        // Comments are tokens for spacing, but transparent to SQL grammar.
        let before = if prev.0 == Kind::Comment {
            ""
        } else {
            prev_key.as_ref()
        };
        // The shared scanner yields 1, e, -, 5 individually for 1e-5.
        let exponent_sign = matches!(raw, "+" | "-")
            && before == "E"
            && gap.is_empty()
            && i >= 2
            && tokens[i - 2].0 == Kind::Number;
        // Separate a negative operand from a comparison, but don't split
        // PostgreSQL user-defined operators such as @>-.
        let separate_sign = matches!(raw, "+" | "-")
            && matches!(prev.1, "=" | ">" | "<" | "*" | "/")
            && !custom_operator;
        let newline = gap.contains(['\n', '\r']);
        let blank = sql::blank_lines(gap).is_some();
        let go = engine == Engine::SqlServer && word == "GO" && newline;
        let slash = oracle
            && raw == "/"
            && newline
            && tokens.get(i + 1).is_none_or(|t| t.1.contains(['\n', '\r']));
        if slash
            || go
            || before == ";"
            || blank && stack.is_empty() && !block.open() && (query_head(&word) || word == "WITH")
        {
            margin = "";
            scope = Scope::new(if slash || go { 0 } else { scope.level }, false);
            stack.clear();
            if slash || go {
                block = Blocks::default();
            }
        }
        let closing_query = (raw == ")" && !scope.expression && !stack.is_empty())
            .then_some(scope.level.saturating_sub(1));
        if raw == ")"
            && let Some(parent) = stack.pop()
        {
            scope = parent;
        }
        // Openers change the depth of subsequent tokens, not their own.
        let merge_boundary = scope.merge_boundary(&word, next);
        let token_level = scope.level;
        let layout = if !comment && !slash {
            let structural = if merge_boundary { "" } else { &word };
            block.layout(&mut scope.level, structural, next, stack.len(), engine)
        } else {
            blocks::Layout::default()
        };
        let clause = if comment || layout.skip_clause {
            None
        } else {
            scope.clause(&word, &prev_key, next, oracle)
        };
        let continued = before == "," && newline;
        let padding = scope.padding(&word, clause.is_some(), continued);
        let mut level = closing_query
            .or(layout.before)
            .or(clause)
            .unwrap_or(token_level);
        if continued && !scope.cte {
            level += 1;
        }
        let break_line = layout.before.is_some()
            // GO is line-oriented, and T-SQL commands often omit semicolons.
            || engine == Engine::SqlServer && newline
            || after_line && !comment
            || clause.is_some()
            || closing_query.is_some()
            || slash
            || (before == ";" && (!comment || newline))
            || continued
            || (newline && (comment || matches!(prev.0, Kind::Comment | Kind::Literal)))
            || (before == "," && scope.cte)
            || (oracle && before == "/" && newline);
        if prev.0 == Kind::Space {
            if mode != Mode::Body {
                out.push_str(gap);
                // Preserve a pre-indented first query, including a selection
                // whose leading whitespace belongs to the selected text.
                if query_head(&word) || word == "WITH" {
                    margin = gap.rsplit(['\n', '\r']).next().unwrap_or_default();
                }
            }
        } else if break_line || blank {
            if blank {
                out.push_str(eol);
            }
            out.push_str(eol);
            out.push_str(margin);
            line_level = level;
            for _ in 0..level.min(32) {
                out.push_str(INDENT);
            }
            out.extend(std::iter::repeat_n(' ', padding));
        } else if separate_sign
            || !exponent_sign && space_before(prev, before, token, next, gap, unary, oracle)
        {
            out.push(' ');
        }
        after_line = layout.after || after_line && comment;
        if raw == "(" {
            // Bound memory on malformed/generated input and keep CTE writes
            // separate from ordinary arguments such as EXTRACT and OVER.
            if stack.len() >= 256 {
                return (source.into(), None);
            }
            let query = next.eq_ignore_ascii_case("select")
                || next.eq_ignore_ascii_case("with")
                || next.eq_ignore_ascii_case("values")
                || scope.cte
                    && ["insert", "delete", "update", "merge"]
                        .iter()
                        .any(|s| next.eq_ignore_ascii_case(s));
            let child = Scope::new(
                if query {
                    line_level + 1
                } else {
                    scope.level.max(line_level)
                },
                !query,
            );
            stack.push(std::mem::replace(&mut scope, child));
            after_line = query;
        }
        if body == Some(i) {
            format_body(&mut out, raw, eol);
        } else {
            out.push_str(raw);
        }
        if out.len() > max_output {
            return (source.into(), None);
        }
        unary = exponent_sign
            || matches!(raw, "+" | "-")
                && (operator(prev.1)
                    || matches!(
                        before,
                        "(" | "["
                            | ","
                            | "SELECT"
                            | "THEN"
                            | "ELSE"
                            | "RETURN"
                            | "BETWEEN"
                            | "AND"
                            | "IN"
                            | "REVERSE"
                            | ".."
                            | "BY"
                    ));
        custom_operator = !oracle
            && operator(raw)
            && (gap.is_empty() && custom_operator || "~!@#%^&|`?".contains(raw));
        prev = token;
        if !comment {
            prev_key = word;
        }
        gap = "";
    }
    if mode != Mode::Body {
        out.push_str(gap);
    }
    (out, block.next_level.map(|n| n.min(32)))
}

// Only recognized SQL or PL/pgSQL routine bodies get a second pass. Nested
// dollar strings and dynamic SQL are data, and are deliberately never recursed.
fn format_body(out: &mut String, raw: &str, eol: &str) {
    let delim = &raw[..raw[1..].find('$').unwrap() + 2];
    let rest = &raw[delim.len()..];
    if let Some(body) = rest.strip_suffix(delim)
        && !body.trim().is_empty()
    {
        out.push_str(delim);
        out.push_str(eol);
        out.push_str(&format_script(Engine::PostgreSql, body, eol, Mode::Body).0);
        out.push_str(eol);
        out.push_str(delim);
    } else {
        out.push_str(raw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Engine::{Oracle, PostgreSql};

    fn format_sql(engine: Engine, input: &str) -> String {
        super::format_sql(
            engine,
            input,
            if input.contains("\r\n") { "\r\n" } else { "\n" },
        )
    }

    fn check(engine: Engine, sql: &str, expected: &str) {
        let output = format_sql(engine, sql);
        assert_eq!(output, expected);
        assert_eq!(format_sql(engine, &output), output, "formatting twice");
    }

    #[test]
    fn active_fragment_only_extends_over_unclosed_standalone_blocks() {
        for engine in [PostgreSql, Oracle] {
            let prefix = "select 'if ;' from t; -- begin\nselect 'á' from dual;\n";
            assert_eq!(fragment_start(engine, prefix), None);
            for open in [
                "IF a THEN n:=1;",
                "FOR i IN 1..5 LOOP NULL;",
                "DECLARE n int; BEGIN LOOP EXIT; END LOOP;",
                "BEGIN CASE WHEN x THEN NULL; END CASE;",
            ] {
                let script = format!("{prefix}{open}");
                assert_eq!(
                    fragment_start(engine, &script),
                    Some(prefix.len()),
                    "{script}"
                );
            }
            let done = format!("{prefix}BEGIN IF a THEN NULL; END IF; END;");
            assert_eq!(fragment_start(engine, &done), None);
            let fresh = format!("{done}\nBEGIN LOOP EXIT;");
            assert_eq!(fragment_start(engine, &fresh), Some(done.len() + 1));
        }
        for sql in [
            "BEGIN; select 1;",
            "BEGIN /* note */ TRANSACTION;",
            "DO $$BEGIN IF ok THEN NULL; END IF; END;$$;",
        ] {
            assert_eq!(fragment_start(PostgreSql, sql), None);
        }
    }

    #[test]
    fn incomplete_dml_keeps_the_caret_gap_and_keyword_spelling() {
        for dialect in [PostgreSql, Oracle] {
            check(
                dialect,
                "select  a,b  FROM t where x=1 and ",
                "select a, b\n  FROM t\n where x = 1\n   and ",
            );
            check(
                dialect,
                "SELECT count(*), name FROM  t WHERE k IN(1,2) OR ",
                "SELECT count(*), name\n  FROM t\n WHERE k IN (1, 2)\n    OR ",
            );
            check(
                dialect,
                "update t set a=1,b = :id where a<>0 AND b<=-1",
                "update t\n   set a = 1, b = :id\n where a <> 0\n   AND b <= -1",
            );
            check(
                dialect,
                "delete from t where a is not null",
                "delete from t\n where a is not null",
            );
            check(
                dialect,
                "insert into t(a,b) values(:a,:b);",
                "insert into t(a, b)\nvalues (:a, :b);",
            );
        }
    }

    #[test]
    fn clause_edges_and_wrapped_lists_align_per_query() {
        for engine in [PostgreSql, Oracle] {
            check(
                engine,
                "select a.id,\na.nome from clientes a join vendas b on a.id=b.id where a.ativo=1 and b.valor>0 or b.id is null group by a.id,\na.nome having count(*)>1 order by a.nome,\na.id;",
                "select a.id,
       a.nome
  from clientes a
  join vendas b on a.id = b.id
 where a.ativo = 1
   and b.valor > 0
    or b.id is null
 group by a.id,
          a.nome
having count(*) > 1
 order by a.nome,
          a.id;",
            );
            check(
                engine,
                "    SELECT a FROM t WHERE n=1;\r\nUPDATE t SET x=1,\ny=2 WHERE id=3;",
                "    SELECT a\r\n      FROM t\r\n     WHERE n = 1;\r\nUPDATE t\r\n   SET x = 1,\r\n       y = 2\r\n WHERE id = 3;",
            );
            check(
                engine,
                "select id from t where a between 1 and 3 and (b=2 or c=3)\n\nselect * from u;",
                "select id\n  from t\n where a between 1 and 3\n   and (b = 2\n    or c = 3)\n\nselect *\n  from u;",
            );
        }
    }

    #[test]
    fn query_scopes_keep_expressions_and_compound_clauses_together() {
        check(
            PostgreSql,
            "WITH x AS(select extract(year from d) yr,sum(t.v) over (order by d) s from t) select x.yr,count(*) from x left outer join y on x.yr=y.yr where s between 1 and 2 and s is distinct from y.s group by x.yr having count(*)>1 order by 1;",
            "WITH x AS (\n    select extract(year from d) yr, sum(t.v) over (order by d) s\n      from t\n)\nselect x.yr, count(*)\n  from x\n  left outer join y on x.yr = y.yr\n where s between 1 and 2\n   and s is distinct from y.s\n group by x.yr\nhaving count(*) > 1\n order by 1;",
        );
        check(
            Oracle,
            "select * from a where exists(select 1 from b where b.id=a.id and b.n>0) order by 1",
            "select *\n  from a\n where exists (\n    select 1\n      from b\n     where b.id = a.id\n       and b.n > 0\n)\n order by 1",
        );
    }

    #[test]
    fn protected_text_and_operator_boundaries_survive() {
        check(
            PostgreSql,
            "select :order,:where, \"from\",$1::text, -1e-5,1.2E+7, foo(x=>1),j->>'AND', $$ where  and $$ from t -- from  and\r\n where x!=1;\r\n",
            "select :order, :where, \"from\", $1::text, -1e-5, 1.2E+7, foo(x => 1), j ->> 'AND', $$ where  and $$\r\n  from t -- from  and\r\n where x != 1;\r\n",
        );
        check(
            Oracle,
            "select /*+ index(x) */ q'[x  FROM]' from dual where id=:NEW.id and id2=:1;",
            "select /*+ index(x) */ q'[x  FROM]'\n  from dual\n where id = :NEW.id\n   and id2 = :1;",
        );
        for sql in [
            "select 'a'\n'b' from t where note='incomplete  from",
            "select u&\"id\", X'0100', foo::text, arr[1:3] from t where a <@ b and c >= $2",
            "select /* outer /* inner */ */ v --  note\nfrom t where value=1 - -2",
            "select - -- note\n1 from t",
            "select x / /* comment */ 2",
        ] {
            fn code(s: &str) -> Vec<Token<'_>> {
                sql::tokens(PostgreSql, s)
                    .filter(|(kind, _)| *kind != Kind::Space)
                    .collect()
            }
            assert_eq!(code(sql), code(&format_sql(PostgreSql, sql)));
        }
        check(PostgreSql, "select x@>-y from t", "select x @>-y\n  from t");
        let java = "CREATE OR REPLACE AND COMPILE JAVA SOURCE NAMED Foo AS\nclass Foo { // x\n int n; }\n/";
        check(Oracle, java, java);
    }

    #[test]
    fn routine_bodies_only_recurse_into_known_languages() {
        check(
            PostgreSql,
            "select 1;\n DO $$DECLARE n int:=0; BEGIN IF n=0 THEN SELECT 1 FROM t WHERE v=2; ELSE n:=1; END IF; END; -- fim$$;",
            "select 1;\nDO $$\nDECLARE\n    n int := 0;\nBEGIN\n    IF n = 0 THEN\n        SELECT 1\n          FROM t\n         WHERE v = 2;\n    ELSE\n        n := 1;\n    END IF;\nEND; -- fim\n$$;",
        );
        check(
            PostgreSql,
            "  CREATE FUNCTION f() RETURNS int AS $f$select 1 from t where x=1$f$ LANGUAGE sql;",
            "  CREATE FUNCTION f() RETURNS int AS $f$\nselect 1\n  from t\n where x = 1\n$f$ LANGUAGE sql;",
        );
        check(
            Oracle,
            "create or replace procedure p is n number; begin n:=1; if n>0 then dbms_output.put_line(q'[a  b]'); end if; end;\n/\n",
            "create or replace procedure p is\n    n number;\nbegin\n    n := 1;\n    if n > 0 then\n        dbms_output.put_line(q'[a  b]');\n    end if;\nend;\n/\n",
        );
        for unchanged in [
            "DO $$print('where  from')$$ LANGUAGE plpython3u;",
            "COPY t FROM STDIN;\n1   2\n\\.\n",
            "DO $$BEGIN SELECT a,b FROM foo WHERE bar",
        ] {
            check(PostgreSql, unchanged, unchanged);
        }
    }
}

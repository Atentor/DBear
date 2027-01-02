//! Oracle lexical rules shared by the script runner and desktop editor.
//!
//! SQL statements end at a semicolon or EOF. PL/SQL units end at a slash
//! alone on a line or EOF, so semicolons in nested blocks remain intact.
//! A slash is never an instruction to replay the previous command.
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Space,
    Comment,
    Literal,
    Identifier,
    Word,
    Number,
    Parameter,
    Symbol,
}

fn quoted(s: &str, quote: char) -> usize {
    let mut end = 1;
    while let Some(i) = s[end..].find(quote) {
        end += i + 1;
        if !s[end..].starts_with(quote) {
            return end;
        }
        end += 1;
    }
    s.len()
}

// q'[ ... ]', nq'! ... !', q'苹 ... 苹' and the other paired delimiters.
fn alternative_quoted(s: &str) -> usize {
    let Some(open) = s.chars().next() else {
        return 0;
    };
    let close = match open {
        '[' => ']',
        '(' => ')',
        '{' => '}',
        '<' => '>',
        c => c,
    };
    let mut end = open.len_utf8();
    while let Some(i) = s[end..].find(close) {
        end += i + close.len_utf8();
        if s[end..].starts_with('\'') {
            return end + 1;
        }
    }
    s.len()
}

fn name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '#')
}

fn space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}' // UTF-8 BOM in scripts saved on Windows
}

pub fn tokens(mut sql: &str) -> impl Iterator<Item = (Kind, &str)> {
    use Kind::*;
    std::iter::from_fn(move || {
        let first = sql.chars().next()?;
        let name_len = |s: &str| s.find(|c| !name_char(c)).unwrap_or(s.len());
        let (kind, size) = match first {
            '-' if sql.starts_with("--") => (Comment, sql.find(['\r', '\n']).unwrap_or(sql.len())),
            '/' if sql.starts_with("/*") => {
                (Comment, sql[2..].find("*/").map_or(sql.len(), |i| i + 4))
            }
            'q' | 'Q' if sql[1..].starts_with('\'') => (Literal, 2 + alternative_quoted(&sql[2..])),
            'n' | 'N' if sql.get(1..3).is_some_and(|p| p.eq_ignore_ascii_case("q'")) => {
                (Literal, 3 + alternative_quoted(&sql[3..]))
            }
            'n' | 'N' if sql[1..].starts_with('\'') => (Literal, 1 + quoted(&sql[1..], '\'')),
            '\'' => (Literal, quoted(sql, first)),
            '"' => (Identifier, quoted(sql, first)),
            ':' if sql[1..].starts_with('"') => (Parameter, 1 + quoted(&sql[1..], '"')),
            ':' if sql[1..].starts_with(name_char) => (Parameter, 1 + name_len(&sql[1..])),
            c if space(c) => (Space, sql.find(|x| !space(x)).unwrap_or(sql.len())),
            '0'..='9' => (
                Number,
                sql.find(|x: char| !x.is_ascii_digit() && x != '.')
                    .unwrap_or(sql.len()),
            ),
            c if name_char(c) => (Word, name_len(sql)),
            _ => (Symbol, first.len_utf8()),
        };
        let (token, rest) = sql.split_at(size);
        sql = rest;
        Some((kind, token))
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unit {
    Start,
    Create,
    With,
    Sql,
    Block,
    InlineFunction,
}

impl Unit {
    fn next(self, token: &str) -> Self {
        use Unit::*;
        if !matches!(self, Start | Create | With) {
            return self;
        }
        if token.len() > "NONEDITIONABLE".len() {
            return Sql;
        }
        match (self, token.to_ascii_uppercase().as_str()) {
            (Start, "BEGIN" | "DECLARE" | "<") => Block, // includes <<label>>
            (Start, "CREATE") => Create,
            (Start, "WITH") => With,
            (
                Create,
                "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE" | "AND" | "COMPILE" | "RESOLVE",
            ) => Create,
            (Create, "FUNCTION" | "PROCEDURE" | "TRIGGER" | "PACKAGE" | "TYPE" | "JAVA") => Block,
            (With, "FUNCTION" | "PROCEDURE") => InlineFunction,
            _ => Sql,
        }
    }
}

struct Command {
    // The editor also needs leading whitespace and the terminating delimiter.
    source: Range<usize>,
    first: Option<usize>,
    end: usize,
}

// Scan only adjacent indentation. A line with many divisions must stay linear.
fn isolated_slash(before: &str, after: &str) -> bool {
    let indent = |c| space(c) && !matches!(c, '\r' | '\n');
    let left = before.trim_end_matches(indent);
    let right = after.trim_start_matches(indent);
    (left.is_empty() || left.ends_with(['\r', '\n']))
        && (right.is_empty() || right.starts_with(['\r', '\n']))
}

fn commands(sql: &str) -> impl Iterator<Item = Command> {
    let mut lexer = tokens(sql);
    let mut pos = 0;
    let mut finished = false;
    std::iter::from_fn(move || {
        if finished {
            return None;
        }
        let start = pos;
        let mut first = None;
        let mut unit = Unit::Start;
        let mut last_semicolon = None;
        for (kind, raw) in lexer.by_ref() {
            let at = pos;
            pos += raw.len();
            if matches!(kind, Kind::Space | Kind::Comment) {
                continue;
            }
            let slash = raw == "/" && isolated_slash(&sql[..at], &sql[pos..]);
            if slash || (raw == ";" && !matches!(unit, Unit::Block | Unit::InlineFunction)) {
                return Some(Command {
                    source: start..pos,
                    first,
                    end: last_semicolon.unwrap_or(at),
                });
            }
            first.get_or_insert(at);
            unit = unit.next(raw);
            last_semicolon = (unit == Unit::InlineFunction && raw == ";").then_some(at);
        }
        finished = true;
        Some(Command {
            source: start..pos,
            first,
            end: last_semicolon.unwrap_or(pos),
        })
    })
}

/// Driver-ready input. Ordinary SQL loses its final semicolon, while PL/SQL
/// retains it. Ignore comments, empty commands and redundant delimiters.
pub fn oracle_statements(sql: &str) -> Vec<&str> {
    commands(sql)
        .filter_map(|cmd| {
            cmd.first
                .map(|_| sql[cmd.source.start..cmd.end].trim_matches(space))
        })
        .collect()
}

/// Preflight the entire script before sending its first statement. Client
/// directives must never be silently ignored after an earlier write or DDL.
/// This is not a SQL validator. Syntax and transaction semantics belong to
/// Oracle, including explicit commits in PL/SQL and implicit commits for DDL.
pub fn checked_statements(sql: &str) -> Result<Vec<&str>, String> {
    let mut result = Vec::new();
    for cmd in commands(sql) {
        let Some(first) = cmd.first else {
            if cmd.source.end > cmd.end && sql[cmd.source].ends_with('/') {
                return Err("Barra isolada sem bloco. O DBear não repete o comando anterior. Remova a barra antes de executar.".into());
            }
            continue;
        };
        let mut code = tokens(&sql[first..cmd.end])
            .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment));
        let Some((_, head)) = code.next() else {
            continue;
        };
        let upper = head.to_ascii_uppercase();
        let directive = match upper.as_str() {
            "SET" => client_setting(code.next()),
            "BEGIN" | "DECLARE" | "<" => {
                // Refuse a trailing COMMIT, DDL or other SQL concatenated to
                // an anonymous block without its required slash separator.
                let mut tail = ["", "", ""];
                for (_, token) in code {
                    tail = [tail[1], tail[2], token];
                }
                if tail[2] != ";"
                    || !(tail[1].eq_ignore_ascii_case("end") || tail[0].eq_ignore_ascii_case("end"))
                {
                    return Err("Finalize o bloco PL/SQL com END; e use / em uma linha separada antes do próximo comando.".into());
                }
                false
            }
            _ => sqlplus(&upper),
        };
        if directive {
            return Err("Diretiva SQL*Plus não suportada. Use apenas SQL e blocos PL/SQL. Nenhum comando deste script foi enviado.".into());
        }
        result.push(sql[cmd.source.start..cmd.end].trim_matches(space));
    }
    Ok(result)
}

fn client_setting(next: Option<(Kind, &str)>) -> bool {
    !next.is_some_and(|(_, word)| {
        matches!(
            word.to_ascii_uppercase().as_str(),
            "ROLE" | "CONSTRAINT" | "CONSTRAINTS" | "TRANSACTION"
        )
    })
}

/// A formatter must leave line-oriented client scripts alone. Unlike
/// execution preflight this also accepts unfinished procedural blocks.
pub fn has_sqlplus_directive(sql: &str) -> bool {
    commands(sql).any(|cmd| {
        let Some(first) = cmd.first else { return false };
        let mut code = tokens(&sql[first..cmd.end])
            .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment));
        let Some((_, head)) = code.next() else {
            return false;
        };
        match head.to_ascii_uppercase().as_str() {
            "SET" => client_setting(code.next()),
            word => sqlplus(word),
        }
    })
}

#[rustfmt::skip]
fn sqlplus(first: &str) -> bool {
    matches!(first,
        "@" | "!" | "?" | "&" | "/" | "ACCEPT" | "APPEND" | "ARCHIVE" | "ATTRIBUTE" |
        "BREAK" | "BTITLE" | "CHANGE" | "CLEAR" | "COL" | "COLUMN" | "COMPUTE" | "CONN" |
        "CONNECT" | "COPY" | "DEF" | "DEFINE" | "DEL" | "DESC" | "DESCRIBE" | "DISCONNECT" |
        "EDIT" | "EXEC" | "EXECUTE" | "EXIT" | "GET" | "HELP" | "HOST" | "INPUT" | "LIST" |
        "PASSWORD" | "PAUSE" | "PRINT" | "PRO" | "PROMPT" | "QUIT" | "REM" | "REMARK" |
        "REPFOOTER" | "REPHEADER" | "RUN" | "SAVE" | "SHO" | "SHOW" | "SHUTDOWN" |
        "SPO" | "SPOOL" | "STA" | "START" | "STARTUP" | "STORE" | "TIMING" | "TTITLE" |
        "UNDEF" | "UNDEFINE" | "VAR" | "VARIABLE" | "WHENEVER"
    )
}

/// Bytes of the editable statement at a UTF-8 cursor, including delimiters.
pub fn command_range(sql: &str, cursor: usize) -> Range<usize> {
    for cmd in commands(sql) {
        let end = cmd.source.end;
        let after = &sql[end..];
        if cursor < end
            || (cursor == end && (after.is_empty() || after.starts_with(space)))
            || (cmd.first.is_some()
                && after.trim_start_matches(space).is_empty()
                && after.lines().count() <= 1)
        {
            return cmd.source;
        }
    }
    sql.len()..sql.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_bom_and_empty_lines_after_a_command() {
        let sql = "\u{feff}BEGIN x(); y(); END;\r\n /\r\n\r\n";
        assert_eq!(oracle_statements(sql), ["BEGIN x(); y(); END;"]);
        assert!(sql[command_range(sql, sql.len())].trim().is_empty());
        let ordinary = "select 6/3/2 from dual;\n";
        assert_eq!(
            &ordinary[command_range(ordinary, ordinary.len())],
            "select 6/3/2 from dual;"
        );
    }

    #[test]
    fn preflight_rejects_sqlplus_before_any_dml_is_sent() {
        assert!(checked_statements("/* comment */").unwrap().is_empty());
        for unsupported in [
            "SET SERVEROUTPUT ON\nBEGIN NULL; END;\n/",
            "WHENEVER SQLERROR EXIT SQL.SQLCODE",
            "SPOOL result.log",
            "exec proc(1)",
            "@@more.sql",
            "/",
            "BEGIN UPDATE x SET a=2; END;\nCOMMIT;",
            "BEGIN NULL; END; CREATE TABLE x (id NUMBER);",
        ] {
            let sql = format!("DELETE FROM t; -- review\n{unsupported}");
            assert!(checked_statements(&sql).is_err(), "{unsupported}");
        }
        let block = "BEGIN IF x THEN BEGIN NULL; END; END IF; COMMIT; EXECUTE IMMEDIATE q'[CREATE TABLE x (id NUMBER)]'; END;";
        let script = format!(
            "SET TRANSACTION READ ONLY;\n{block}\n/\nSELECT 'SET SERVEROUTPUT ON' FROM dual;\nROLLBACK;"
        );
        assert_eq!(
            checked_statements(&script).unwrap(),
            [
                "SET TRANSACTION READ ONLY",
                block,
                "SELECT 'SET SERVEROUTPUT ON' FROM dual",
                "ROLLBACK"
            ]
        );
        assert!(checked_statements("<<label>> DECLARE x NUMBER; BEGIN NULL; END label;").is_ok());
    }

    #[test]
    fn preserves_nested_units_and_does_not_repeat_on_slash() {
        let block = "-- rotina\r\nCREATE OR REPLACE NONEDITIONABLE PACKAGE BODY teste AS\n\
                     PROCEDURE p IS BEGIN NULL; END;\n\nBEGIN p; END teste;";
        let anonymous = "DECLARE i NUMBER; BEGIN\n\n IF :p = 1 THEN i := 2; END IF; END;";
        let sql =
            format!(";{block}\r\n \t/  \r\n{anonymous}\n/\nSELECT 6 / 2 FROM dual;\n/\n/\n-- fim");
        assert_eq!(
            oracle_statements(&sql),
            [block, anonymous, "SELECT 6 / 2 FROM dual"]
        );
        let range = command_range(&sql, sql.find("NULL").unwrap());
        assert_eq!(oracle_statements(&sql[range]), [block]);
        assert!(oracle_statements(";\n/\n -- ok;\n/* ; */").is_empty());
    }

    #[test]
    fn sql_literals_comments_and_binds() {
        let query = "SELECT 'a'';b', \"a;\"\"b\", q'[a';\n/\nb]', nQ'!a';!', Q'苹a';苹', :p#1, :1 FROM dual /* ; */";
        assert_eq!(
            oracle_statements(&format!("{query};-- ;\ncommit;")),
            [query, "-- ;\ncommit"]
        );
        assert_eq!(
            tokens(query).filter(|(k, _)| *k == Kind::Parameter).count(),
            2
        );
        for s in [
            "SELECT q'{abc'; DELETE;",
            "SELECT 'a''; DELETE;",
            "/* unfinished ; DROP;",
        ] {
            assert!(oracle_statements(s).len() <= 1);
            assert_eq!(tokens(s).map(|(_, t)| t).collect::<String>(), s);
        }
    }

    #[test]
    fn plsql_at_eof_and_inline_functions() {
        for block in [
            "BEGIN a(); b(); END;",
            "<<l>> DECLARE x NUMBER; BEGIN NULL; END;",
            "CREATE TYPE t AS OBJECT(x NUMBER);",
            "CREATE OR REPLACE TRIGGER t BEFORE INSERT ON x BEGIN NULL; END;",
            "CREATE FUNCTION f RETURN NUMBER IS BEGIN RETURN 4; END;",
        ] {
            assert_eq!(oracle_statements(block), [block]);
        }
        let query = "WITH FUNCTION f RETURN NUMBER IS BEGIN RETURN 4; END; SELECT f FROM dual";
        assert_eq!(
            oracle_statements(&format!("{query};\n/\ncommit;")),
            [query, "commit"]
        );
        assert_eq!(
            oracle_statements("WITH t AS (SELECT 1 FROM dual) SELECT * FROM t;rollback;").len(),
            2
        );
    }
}

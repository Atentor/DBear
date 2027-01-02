//! MySQL's default quoting rules, shared by the editor and the connection worker.
//! Client-side DELIMITER commands must never reach the server.
pub use crate::oracle_sql::Kind;
use std::ops::Range;

pub fn quote_ident(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

/// When escaping would depend on NO_BACKSLASH_ESCAPES, use an explicit
/// character-set introducer on a hex literal. Keep ordinary text readable.
pub fn literal(text: &str) -> String {
    if !text.contains(['\\', '\0', '\u{1a}']) {
        return format!("'{}'", text.replace('\'', "''"));
    }
    use std::fmt::Write;
    let mut sql = String::from("_utf8mb4 X'");
    for b in text.bytes() {
        write!(sql, "{b:02X}").unwrap();
    }
    sql.push('\'');
    sql
}

fn quoted(text: &str, quote: u8) -> usize {
    let bytes = text.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if bytes.get(i + 1) != Some(&quote) {
                return i + 1;
            }
            i += 2;
        } else if bytes[i] == b'\\' && quote != b'`' {
            i += 2;
        } else {
            i += 1;
        }
    }
    text.len()
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || !c.is_ascii() || matches!(c, '_' | '$')
}

fn token(text: &str) -> (Kind, usize) {
    use Kind::*;
    let first = text.as_bytes()[0];
    let count = |test: fn(char) -> bool| text.find(|c| !test(c)).unwrap_or(text.len());
    match first {
        b'#' => (Comment, text.find(['\r', '\n']).unwrap_or(text.len())),
        b'-' if text.starts_with("--") && text.as_bytes().get(2).is_some_and(|b| *b <= 32) => {
            (Comment, text.find(['\r', '\n']).unwrap_or(text.len()))
        }
        b'/' if text.starts_with("/*") => {
            (Comment, text[2..].find("*/").map_or(text.len(), |i| i + 4))
        }
        b'`' => (Identifier, quoted(text, first)),
        b'\'' | b'"' => (Literal, quoted(text, first)),
        b'?' => (Parameter, 1),
        b':' if text[1..].starts_with(word) => (
            Parameter,
            text[1..].find(|c| !word(c)).map_or(text.len(), |i| 1 + i),
        ),
        b'@' => {
            // A user or system variable belongs to the session, not to the bind form.
            let at = if text.starts_with("@@") { 2 } else { 1 };
            let rest = &text[at..];
            let n = match rest.as_bytes().first() {
                Some(&q @ (b'\'' | b'"' | b'`')) => quoted(rest, q),
                _ => rest.find(|c| !word(c) && c != '.').unwrap_or(rest.len()),
            };
            (Word, at + n)
        }
        b'0'..=b'9' => {
            let end = count(word);
            if !text[..end].bytes().all(|b| b.is_ascii_digit()) {
                let numeric = text[..end].parse::<f64>().is_ok()
                    || first == b'0'
                        && matches!(text.as_bytes().get(1), Some(b'b' | b'B' | b'x' | b'X'));
                return (if numeric { Number } else { Word }, end);
            }
            (Number, count(|c| c.is_ascii_digit() || c == '.'))
        }
        b if b.is_ascii_whitespace() => (Space, count(|c| c.is_ascii_whitespace())),
        b if word(b as char) => (Word, count(word)),
        _ => (Symbol, 1),
    }
}

pub fn tokens(mut sql: &str) -> impl Iterator<Item = (Kind, &str)> {
    std::iter::from_fn(move || {
        if sql.is_empty() {
            return None;
        }
        let (kind, n) = token(sql);
        let (value, tail) = sql.split_at(n);
        sql = tail;
        Some((kind, value))
    })
}

pub fn verb(sql: &str) -> &str {
    tokens(sql)
        .find(|(k, _)| !matches!(k, Kind::Space | Kind::Comment))
        .map_or("", |(_, t)| t)
}

/// Starting another transaction in MySQL first commits the active one.
/// Flag SET autocommit even when the value is supplied by an expression.
pub fn resets_transaction(sql: &str) -> bool {
    statements(sql).iter().any(|stmt| {
        let mut words = tokens(stmt)
            .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
            .map(|(_, t)| t);
        match words
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase()
            .as_str()
        {
            "BEGIN" => true,
            "START" => words
                .next()
                .is_some_and(|w| w.eq_ignore_ascii_case("TRANSACTION")),
            "SET" => {
                let mut words = words.peekable();
                if words
                    .peek()
                    .is_some_and(|w| w.eq_ignore_ascii_case("PASSWORD"))
                {
                    return true;
                }
                while let Some(w) = words.next() {
                    // @@session.autocommit is one token. @autocommit, on
                    // the other hand, is just a user variable.
                    if [
                        "autocommit",
                        "@@autocommit",
                        "@@session.autocommit",
                        "@@local.autocommit",
                    ]
                    .iter()
                    .any(|name| w.trim_matches('`').eq_ignore_ascii_case(name))
                        && matches!(words.peek(), Some(&("=" | ":")))
                    {
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    })
}

/// A single source is necessary but not sufficient for editing: the caller
/// also checks each column's original name, table, schema and key metadata.
pub fn single_table(sql: &str) -> Option<(Option<String>, String)> {
    let mut code = tokens(sql)
        .filter(|(k, t)| !matches!(k, Kind::Space | Kind::Comment) || t.starts_with("/*!"))
        .peekable();
    if !code.next()?.1.eq_ignore_ascii_case("SELECT") {
        return None;
    }
    let name = |(k, t): (Kind, &str)| match k {
        Kind::Word if !t.starts_with('@') => Some(t.to_owned()),
        Kind::Identifier => t
            .strip_prefix('`')?
            .strip_suffix('`')
            .map(|s| s.replace("``", "`")),
        _ => None,
    };
    let mut target = None;
    let mut in_from = false;
    let mut depth = 0usize;
    while let Some((kind, text)) = code.next() {
        if kind == Kind::Comment || text.eq_ignore_ascii_case("SELECT") {
            return None;
        }
        match text {
            "(" => depth += 1,
            ")" => depth = depth.checked_sub(1)?,
            ";" if code.peek().is_some() => return None,
            "," if in_from && depth == 0 => return None,
            _ if depth == 0 && kind == Kind::Word => match text.to_ascii_uppercase().as_str() {
                "FROM" if target.is_none() => {
                    let first = name(code.next()?)?;
                    let relation = if code.next_if(|(_, t)| *t == ".").is_some() {
                        (Some(first), name(code.next()?)?)
                    } else {
                        (None, first)
                    };
                    if code.peek().is_some_and(|(_, t)| *t == "(") {
                        return None;
                    }
                    target = Some(relation);
                    in_from = true;
                }
                "FROM" | "DISTINCT" | "DISTINCTROW" | "JOIN" | "STRAIGHT_JOIN" | "UNION"
                | "INTERSECT" | "EXCEPT" | "GROUP" | "HAVING" | "WINDOW" | "INTO" => return None,
                "WHERE" | "ORDER" | "LIMIT" => in_from = false,
                _ => {}
            },
            _ => {}
        }
    }
    target.filter(|_| depth == 0)
}

/// SHOW CREATE returns routine definitions without a client DELIMITER
/// wrapper. Track the compound body to keep such definitions intact too.
#[derive(Default)]
struct Compound {
    create: bool,
    routine: bool,
    depth: usize,
    head: bool,
    after_end: bool,
}

impl Compound {
    fn consume(&mut self, raw: &str, first: bool) {
        if first {
            self.create = raw.eq_ignore_ascii_case("CREATE");
        }
        if !self.create {
            return;
        }
        let key = if raw.len() <= 10 {
            raw.to_ascii_uppercase()
        } else {
            String::new()
        };
        match key.as_str() {
            "PROCEDURE" | "FUNCTION" | "EVENT" | "TRIGGER" => self.routine = true,
            "TABLE" | "VIEW" | "INDEX" | "DATABASE" | "SCHEMA" if !self.routine => {
                self.create = false
            }
            "BEGIN" if self.routine => self.depth += 1,
            "END" => self.depth = self.depth.saturating_sub(1),
            "CASE" if self.depth > 0 && !self.after_end => self.depth += 1,
            "IF" | "WHILE" | "LOOP" | "REPEAT" if self.depth > 0 && self.head => self.depth += 1,
            _ => {}
        }
        self.head = matches!(
            key.as_str(),
            "BEGIN" | "THEN" | "ELSE" | "DO" | "LOOP" | "REPEAT" | ";" | ":"
        );
        self.after_end = key == "END";
    }
}

fn delimiter(line: &str) -> Result<&str, String> {
    let raw = line.trim_ascii();
    let delim = if raw.starts_with(['\'', '"', '`'])
        && raw.len() > 1
        && raw.as_bytes().first() == raw.as_bytes().last()
    {
        &raw[1..raw.len() - 1]
    } else {
        raw
    };
    if delim.is_empty() || delim.contains('\\') || delim.contains(char::is_whitespace) {
        return Err("Informe um DELIMITER MySQL sem espaços nem barras invertidas.".into());
    }
    Ok(delim)
}

/// The cursor and script runner share a scanner so a semicolon inside a
/// procedure never selects a standalone subcommand. Offsets are in bytes.
fn scan(sql: &str, mut visit: impl FnMut(Range<usize>, usize, bool) -> bool) -> Result<(), String> {
    let mut delim = ";";
    let mut start = 0;
    let mut pos = 0;
    let mut seen = false;
    let mut block = Compound::default();
    while pos < sql.len() {
        let rest = &sql[pos..];
        if rest.starts_with(delim) && (delim != ";" || block.depth == 0) {
            let after = pos + delim.len();
            if !visit(start..pos, after, seen) {
                return Ok(());
            }
            pos = after;
            start = pos;
            seen = false;
            block = Compound::default();
            continue;
        }
        let (kind, mut n) = token(rest);
        if kind == Kind::Space || kind == Kind::Comment && !rest.starts_with("/*!") {
            pos += n;
            continue;
        }
        if !seen
            && rest[..n].eq_ignore_ascii_case("DELIMITER")
            && rest[n..].starts_with(char::is_whitespace)
        {
            let eol = rest.find(['\r', '\n']).unwrap_or(rest.len());
            delim = delimiter(&rest[n..eol])?;
            pos += eol;
            start = pos;
            continue;
        }
        if delim != ";" && matches!(kind, Kind::Word | Kind::Number | Kind::Parameter) {
            // $$ can be part of an identifier, as in END$$.
            let limit = (n + delim.len()).min(rest.len());
            if let Some(i) = rest[..rest.floor_char_boundary(limit)].find(delim) {
                n = n.min(i);
            }
        }
        if delim == ";" {
            block.consume(&rest[..n], !seen);
        }
        seen = true;
        pos += n;
    }
    if block.depth != 0 {
        return Err(
            "O bloco da rotina MySQL está incompleto. Verifique BEGIN, END e DELIMITER.".into(),
        );
    }
    visit(start..pos, pos, seen);
    Ok(())
}

pub fn checked_statements(sql: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    scan(sql, |range, _, seen| {
        if seen {
            parts.push(sql[range].trim_ascii());
        }
        true
    })?;
    Ok(parts)
}

pub fn statements(sql: &str) -> Vec<&str> {
    checked_statements(sql).unwrap_or_else(|_| vec![sql])
}

pub fn command_range(sql: &str, cursor: usize) -> Range<usize> {
    let mut result = cursor..cursor;
    let mut start = 0;
    let checked = scan(sql, |range, after, _| {
        if cursor < range.start {
            return false;
        }
        if cursor <= range.end
            || cursor < after
            || cursor == after && sql[after..].starts_with(char::is_whitespace)
            || sql[after..].trim_ascii().is_empty()
        {
            result = range;
            return false;
        }
        start = after;
        true
    });
    if checked.is_err() {
        return start..sql.len();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_transaction_boundaries_distinguish_session_and_user_variables() {
        for sql in [
            "BEGIN WORK",
            "SELECT 1; START TRANSACTION READ ONLY",
            "SET @@session.autocommit = 1",
            "SET SESSION `autocommit` = ON",
            "SET @n = 0, @@LOCAL.autocommit := @n + 1",
            "SET @@AUTOCOMMIT=ON",
        ] {
            assert!(resets_transaction(sql), "{sql}");
        }
        for sql in [
            "SET @autocommit = 1",
            "SET @saved = @@session.autocommit",
            "SET @text='SET autocommit=1'",
            "START REPLICA",
        ] {
            assert!(!resets_transaction(sql), "{sql}");
        }
    }

    #[test]
    fn mysql_quotes_literals_and_bind_tokens_do_not_interfere() {
        assert_eq!(quote_ident("T`x"), "`T``x`");
        assert_eq!(literal("D'Ávila"), "'D''Ávila'");
        assert_eq!(literal("\\'\0é"), "_utf8mb4 X'5C2700C3A9'");
        let sql = r#"SELECT ? - -1, 2--3, `a``?`, ':a\'?', "?:b", @var := :v, @@global.time_zone # :comment
            FROM `order` WHERE `x` = ? /* ? */ -- :ignored"#;
        assert_eq!(tokens(sql).map(|(_, t)| t).collect::<String>(), sql);
        assert_eq!(
            tokens(sql)
                .filter_map(|(k, t)| (k == Kind::Parameter).then_some(t))
                .collect::<Vec<_>>(),
            ["?", ":v", "?"]
        );
        assert_eq!(verb("/* no */ # x\r\nselect 1"), "select");
        assert_eq!(
            statements("select 2--3;select 1;"),
            ["select 2--3", "select 1"]
        );
    }

    #[test]
    fn mysql_compound_procedure_is_one_step_with_or_without_delimiter() {
        let routine = r#"CREATE DEFINER=`user`@`localhost` PROCEDURE `ação`()
BEGIN
  DECLARE i INT DEFAULT 0;
  WHILE i < 2 DO
    IF i = 1 THEN
      SELECT IF(i, 'a;$$', 'b');
    ELSE
      SELECT CASE WHEN i > 1 THEN '//' ELSE 'x' END;
    END IF;
    SET i = i + 1;
  END WHILE;
  BEGIN SELECT `a``;` FROM `t`; END;
END"#;
        let first = "SELECT '🐻'";
        let last = "CALL `ação`()";
        for d in [";", "$$", "//", ";;", "💡"] {
            let sql = format!(
                "{first};\r\n# test\r\nDELIMITER {d}\r\n{routine}{d}\r\ndelimiter ;\n{last};"
            );
            assert_eq!(checked_statements(&sql).unwrap(), [first, routine, last]);
            for (needle, expected) in [
                ("🐻", first),
                ("DECLARE", routine),
                ("a;$$", routine),
                ("END WHILE;", routine),
                ("CALL", last),
            ] {
                let range = command_range(&sql, sql.find(needle).unwrap());
                assert_eq!(sql[range].trim(), expected, "delimiter {d}, {needle}");
            }
        }
        assert_eq!(statements(&format!("{routine}; {last}")), [routine, last]);
        assert_eq!(
            checked_statements("BEGIN; UPDATE t SET n=2; ROLLBACK;").unwrap(),
            ["BEGIN", "UPDATE t SET n=2", "ROLLBACK"]
        );
    }

    #[test]
    fn mysql_preserves_dump_comments_and_rejects_incomplete_units() {
        let sql = "/*!40101 SET @OLD_SQL_MODE=@@SQL_MODE */;\nDELIMITER ;;\n/*!50003 CREATE*/ /*!50003 TRIGGER tr BEFORE INSERT ON t FOR EACH ROW BEGIN SET NEW.x=1; END */;;\nDELIMITER ;\n/* ignore */";
        let parts = checked_statements(sql).unwrap();
        assert_eq!(parts.len(), 2);
        assert!(parts[0].starts_with("/*!40101"));
        assert!(parts[1].ends_with("1; END */"));
        for sql in [
            "SELECT 1;\nDELIMITER \n",
            "DELIMITER \\g\nSELECT 1",
            "CREATE PROCEDURE p() BEGIN SELECT 1;",
        ] {
            assert!(checked_statements(sql).is_err(), "{sql}");
        }
    }

    #[test]
    fn mysql_grid_origin_is_limited_to_one_table() {
        assert_eq!(
            single_table("SELECT a.* FROM `Lojá`.`x``y` AS a WHERE a.k=2 ORDER BY k,id LIMIT 1,3;"),
            Some((Some("Lojá".into()), "x`y".into()))
        );
        assert_eq!(
            single_table("SELECT id, title FROM Movie;"),
            Some((None, "Movie".into()))
        );
        for query in [
            "SELECT 1",
            "SELECT * FROM a, b",
            "SELECT * FROM a LEFT JOIN b ON true",
            "SELECT * FROM (SELECT * FROM b) a",
            "SELECT DISTINCT * FROM a",
            "SELECT * FROM x GROUP BY k",
            "SELECT id FROM a UNION SELECT id FROM b",
            "SELECT * FROM a; SELECT 2",
            "SELECT * FROM a /*! JOIN b ON TRUE */",
            "SELECT * FROM JSON_TABLE(x)",
        ] {
            assert_eq!(single_table(query), None, "{query}");
        }
    }
}

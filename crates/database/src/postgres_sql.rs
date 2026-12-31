//! PostgreSQL lexical rules shared by the driver and desktop editor.
//! Assumes PostgreSQL's default standard_conforming_strings = on.

pub use crate::oracle_sql::Kind;

/// Reject unsupported interactive COPY streams before any earlier statement
/// from the same script is sent. The lexer already hides quoted bodies, nested
/// comments and strings. A parenthesized query can have its own FROM clause.
pub fn check_copy(sql: &str) -> Result<(), String> {
    let mut start = true;
    let mut copy = None;
    let mut offset = 0;
    let mut previous = "";
    let mut depth = 0usize;
    let mut block = 0usize;
    for (kind, token) in tokens(sql) {
        let at = offset;
        offset += token.len();
        if matches!(kind, Kind::Space | Kind::Comment) {
            continue;
        }
        if (previous.eq_ignore_ascii_case("BEGIN") && token.eq_ignore_ascii_case("ATOMIC"))
            || (block > 0 && token.eq_ignore_ascii_case("CASE"))
        {
            block += 1;
        } else if token.eq_ignore_ascii_case("END") {
            block = block.saturating_sub(1);
        }
        if let Some(begin) = copy
            && depth == 0
            && (previous.eq_ignore_ascii_case("FROM") && token.eq_ignore_ascii_case("STDIN")
                || previous.eq_ignore_ascii_case("TO") && token.eq_ignore_ascii_case("STDOUT"))
        {
            let before = &sql[..begin];
            let line = 1 + before.matches('\n').count() + before.matches('\r').count()
                - before.matches("\r\n").count();
            return Err(format!(
                "Linha {line} do trecho selecionado para execução. COPY FROM STDIN e COPY TO STDOUT exigem transferência de dados. Nenhum comando foi enviado. Use Importar ou transferir para a grade ou execute o SELECT e use a exportação da grade."
            ));
        }
        match token {
            "(" => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            ";" if block == 0 && depth == 0 => {
                copy = None;
                start = true;
            }
            _ if start => {
                start = false;
                if token.eq_ignore_ascii_case("COPY") {
                    copy = Some(at);
                }
            }
            _ => {}
        }
        previous = token;
    }
    Ok(())
}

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

pub fn tokens(mut sql: &str) -> impl Iterator<Item = (Kind, &str)> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_preflight_prevents_partial_execution_but_allows_server_files() {
        for sql in [
            "UPDATE t SET x=1;\r\n/* inicio */ coPY t (a, b) FRom /* ... */ STdIN;",
            "select 1;\n COPY (SELECT * FROM t WHERE id IN (1,2)) TO -- saida\n STDOUT",
            "SELECT 1;\rCOPY binary t TO STDOUT WITH CSV HEADER",
            "CREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT CASE WHEN true THEN 1 END; END;\nCOPY t FROM STDIN;",
        ] {
            assert!(check_copy(sql).unwrap_err().starts_with("Linha 2"), "{sql}");
        }
        for sql in [
            "SELECT 'COPY t TO STDOUT', $$COPY t FROM STDIN$$, \"copy\"",
            "/* /* COPY */ COPY t TO STDOUT */ SELECT 1 -- COPY t FROM STDIN",
            "COPY (SELECT * FROM stdin) TO '/tmp/a.csv'",
            "COPY t FROM PROGRAM 'STDIN'",
            "DO $p$ BEGIN EXECUTE 'COPY t TO STDOUT'; END $p$",
            "SELECT copy FROM stdin",
        ] {
            check_copy(sql).unwrap();
        }
    }
}

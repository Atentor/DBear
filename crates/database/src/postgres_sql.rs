//! PostgreSQL lexical rules shared by the driver and desktop editor.
//! Assumes PostgreSQL's default standard_conforming_strings = on.

pub use crate::oracle_sql::Kind;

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

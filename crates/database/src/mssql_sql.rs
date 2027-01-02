//! T-SQL tokens and client-side GO batches shared by the driver and editor.
//! Semicolons do not end the scope of variables, routines or TRY/CATCH blocks.
pub use crate::oracle_sql::Kind;
use std::ops::Range;

pub fn quote_ident(name: &str) -> String {
    format!("[{}]", name.replace(']', "]]"))
}

pub fn literal(text: &str) -> String {
    format!("N'{}'", text.replace('\'', "''"))
}

/// Reject lossy implicit conversions of NVARCHAR parameters in the editable
/// grid and import preview. Keep data out of errors, including malformed keys.
pub fn validate_cell(data_type: &str, text: &str) -> Result<(), &'static str> {
    let (base, spec) = data_type.trim().split_once('(').unwrap_or((data_type, ""));
    let spec = spec.strip_suffix(')').unwrap_or(spec).trim();
    let width = spec.parse::<usize>().ok();
    let kind = base.trim().to_ascii_lowercase();
    match kind.as_str() {
        "tinyint" if text.parse::<u8>().is_err() => Err("tinyint exige um inteiro de 0 a 255"),
        "smallint" if text.parse::<i16>().is_err() => Err("inteiro de 16 bits inválido"),
        "int" if text.parse::<i32>().is_err() => Err("inteiro de 32 bits inválido"),
        "bigint" if text.parse::<i64>().is_err() => Err("inteiro de 64 bits inválido"),
        "real" | "float" if !text.parse::<f64>().is_ok_and(f64::is_finite) => {
            Err("use um número finito com ponto decimal")
        }
        "bit"
            if !matches!(text, "0" | "1")
                && !text.eq_ignore_ascii_case("true")
                && !text.eq_ignore_ascii_case("false") =>
        {
            Err("bit exige 0, 1, TRUE ou FALSE")
        }
        "uniqueidentifier" => {
            // Converting to uniqueidentifier can silently ignore a suffix.
            if text.len() != 36
                || !text.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
            {
                return Err("use um GUID no formato 8-4-4-4-12");
            }
            Ok(())
        }
        "decimal" | "numeric" | "money" | "smallmoney" => {
            let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
            let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
            if whole.is_empty() && fraction.is_empty()
                || !whole
                    .bytes()
                    .chain(fraction.bytes())
                    .all(|b| b.is_ascii_digit())
            {
                return Err("use um número decimal sem expoente, com ponto decimal");
            }
            let whole = whole.trim_start_matches('0');
            let fraction = fraction.trim_end_matches('0');
            if matches!(kind.as_str(), "money" | "smallmoney") {
                let max = if kind == "money" {
                    i64::MAX as u64
                } else {
                    i32::MAX as u64
                };
                if fraction.len() > 4 {
                    return Err("o valor monetário excede quatro casas decimais");
                }
                let units = format!("{whole}{fraction:0<4}");
                if units
                    .parse::<u64>()
                    .map_or(true, |n| n > max + u64::from(text.starts_with('-')))
                {
                    return Err("valor monetário fora do intervalo da coluna");
                }
            } else if let Some((p, s)) = spec.split_once(',')
                && let (Ok(p), Ok(s)) = (p.trim().parse::<usize>(), s.trim().parse::<usize>())
                && (fraction.len() > s || whole.len() > p.saturating_sub(s))
            {
                return Err("valor excede a precisão ou as casas decimais da coluna");
            }
            Ok(())
        }
        "date" | "datetime" | "smalldatetime" | "time" | "datetime2" | "datetimeoffset" => {
            if text.trim().is_empty() {
                return Err("informe uma data ou hora, ou escolha NULL");
            }
            if let Some(scale) = width
                && let Some((_, tail)) = text.split_once(':')
                && let Some((_, fraction)) = tail.split_once('.')
            {
                let digits = fraction
                    .split(|c: char| !c.is_ascii_digit())
                    .next()
                    .unwrap_or_default();
                if digits.trim_end_matches('0').len() > scale {
                    return Err("a fração de segundo excede a precisão da coluna");
                }
            }
            Ok(())
        }
        "nchar" | "nvarchar" if width.is_some_and(|n| text.encode_utf16().count() > n) => {
            Err("texto excede o tamanho da coluna em UTF-16")
        }
        // VARCHAR counts bytes in the column's code page. The server must
        // determine the exact byte length for multibyte encodings.
        "char" | "varchar" if width.is_some_and(|n| text.chars().count() > n) => {
            Err("texto excede o tamanho da coluna")
        }
        "varbinary" | "binary" | "image" => {
            let Some(hex) = text.strip_prefix("0x") else {
                return Err("use dados hexadecimais com prefixo 0x");
            };
            if !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("use dois dígitos hexadecimais por byte");
            }
            if width.is_some_and(|n| hex.len() / 2 > n) {
                return Err("dados binários excedem o tamanho da coluna");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn quoted(sql: &str, closing: char) -> usize {
    let mut at = 1;
    while let Some(i) = sql[at..].find(closing) {
        at += i + 1;
        if !sql[at..].starts_with(closing) {
            return at;
        }
        at += 1;
    }
    sql.len()
}

fn block_comment(sql: &str) -> Option<usize> {
    let bytes = sql.as_bytes();
    let mut depth = 1usize;
    let mut i = 2;
    while i + 1 < bytes.len() {
        match &bytes[i..i + 2] {
            b"/*" => depth += 1,
            b"*/" => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 2);
                }
            }
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
    }
    None
}

/// The lexer keeps unfinished tokens intact while the user types. Execution
/// needs to distinguish a real closing delimiter from an escaped one at EOF.
pub fn quote_closed(token: &str) -> bool {
    let raw = token.strip_prefix(['n', 'N']).unwrap_or(token);
    let closing = match raw.as_bytes().first() {
        Some(b'[') => b']',
        Some(q @ (b'\'' | b'"')) => *q,
        _ => return false,
    };
    raw[1..].bytes().rev().take_while(|c| *c == closing).count() % 2 == 1
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '#' | '@')
}

fn space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

fn number(sql: &str) -> usize {
    let b = sql.as_bytes();
    if b[0] == b'0' && matches!(b.get(1), Some(b'x' | b'X')) {
        return 2 + b[2..].iter().take_while(|b| b.is_ascii_hexdigit()).count();
    }
    let digits = |i| b[i..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut end = digits(0);
    if b.get(end) == Some(&b'.') {
        end += 1 + digits(end + 1);
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let start = end + 1 + usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        let n = digits(start);
        if n > 0 {
            end = start + n;
        }
    }
    end
}

pub fn tokens(mut sql: &str) -> impl Iterator<Item = (Kind, &str)> {
    use Kind::*;
    std::iter::from_fn(move || {
        let first = sql.chars().next()?;
        let count = |test: fn(char) -> bool| sql.find(|c| !test(c)).unwrap_or(sql.len());
        let (kind, size) = match first {
            '-' if sql.starts_with("--") => (Comment, sql.find(['\r', '\n']).unwrap_or(sql.len())),
            '/' if sql.starts_with("/*") => (Comment, block_comment(sql).unwrap_or(sql.len())),
            '[' => (Identifier, quoted(sql, ']')),
            '"' => (Identifier, quoted(sql, '"')),
            '\'' => (Literal, quoted(sql, '\'')),
            'N' | 'n' if sql[1..].starts_with('\'') => (Literal, 1 + quoted(&sql[1..], '\'')),
            '?' => (Parameter, 1),
            ':' if sql.starts_with("::") => (Symbol, 2),
            ':' if sql[1..].starts_with(|c: char| c == '_' || c.is_alphanumeric()) => (
                Parameter,
                sql[1..].find(|c| !word(c)).map_or(sql.len(), |i| i + 1),
            ),
            '0'..='9' => (Number, number(sql)),
            '.' if sql.as_bytes().get(1).is_some_and(u8::is_ascii_digit) => (Number, number(sql)),
            c if space(c) => (Space, count(space)),
            c if word(c) => (Word, count(word)),
            c => (Symbol, c.len_utf8()),
        };
        let (text, rest) = sql.split_at(size);
        sql = rest;
        Some((kind, text))
    })
}

fn code(sql: &str) -> impl Iterator<Item = (Kind, &str)> {
    tokens(sql).filter(|(k, _)| !matches!(k, Kind::Space | Kind::Comment))
}

pub fn verb(sql: &str) -> &str {
    code(sql).find(|(_, t)| *t != ";").map_or("", |(_, t)| t)
}

/// GO may share its line with comments and one positive repetition count.
/// Bound repeated work before executing any batch, including a very large one.
fn separator(rest: &str) -> Result<Option<(usize, usize)>, String> {
    let mut n = None;
    let mut len = 0;
    for (k, t) in tokens(rest) {
        match k {
            Kind::Space if t.contains(['\n', '\r']) => break,
            Kind::Parameter => {
                return Err("A contagem de GO deve ser um inteiro fixo, sem parâmetros.".into());
            }
            Kind::Comment if t.starts_with("/*") && block_comment(t).is_none() => {
                return Err("Feche o comentário do separador GO com */.".into());
            }
            Kind::Space | Kind::Comment => {}
            Kind::Number if n.is_none() => {
                n = Some(
                    t.parse::<usize>()
                        .ok()
                        .filter(|x| (1..=5000).contains(x))
                        .ok_or("Use GO com uma repetição entre 1 e 5.000.")?,
                );
            }
            _ if matches!(t, ";" | "-" | "+") || n.is_some() => {
                return Err("Use GO em uma linha separada, sem ponto e vírgula, com uma contagem positiva opcional.".into());
            }
            _ => return Ok(None),
        }
        len += t.len();
    }
    Ok(Some((len, n.unwrap_or(1))))
}

fn scan(
    sql: &str,
    mut visit: impl FnMut(Range<usize>, usize, usize) -> bool,
) -> Result<(), String> {
    let mut start = 0;
    let mut at = 0;
    let mut seen = false;
    let mut line_start = true;
    for (k, t) in tokens(sql) {
        let pos = at;
        at += t.len();
        if pos < start {
            continue;
        }
        if at == sql.len() {
            match k {
                Kind::Comment if t.starts_with("/*") && block_comment(t).is_none() => {
                    return Err("Feche o comentário T-SQL com */ antes de executar.".into());
                }
                Kind::Identifier | Kind::Literal if !quote_closed(t) => {
                    return Err(
                        "Feche as aspas ou os colchetes do lote T-SQL antes de executar.".into(),
                    );
                }
                _ => {}
            }
        }
        if matches!(k, Kind::Space | Kind::Comment) {
            line_start |= t.contains(['\r', '\n']);
            continue;
        }
        if line_start
            && t.eq_ignore_ascii_case("go")
            && let Some((extra, count)) = separator(&sql[at..])?
        {
            let after = at + extra;
            if !visit(start..pos, after, if seen { count } else { 0 }) {
                return Ok(());
            }
            start = after;
            seen = false;
        } else {
            seen |= t != ";";
        }
        line_start = false;
    }
    visit(start..sql.len(), sql.len(), usize::from(seen));
    Ok(())
}

pub fn checked_statements(sql: &str) -> Result<Vec<&str>, String> {
    let mut batches = Vec::new();
    let mut repeats = 0usize;
    let mut bytes = 0usize;
    let mut exceeded = false;
    scan(sql, |r, _, count| {
        let batch = sql[r].trim_matches(space);
        let extra = count.saturating_sub(1);
        repeats += extra;
        bytes = bytes.saturating_add(batch.len().saturating_mul(extra));
        if repeats >= 5000 || bytes > 64 * 1024 * 1024 {
            exceeded = true;
            return false;
        }
        batches.extend(std::iter::repeat_n(batch, count));
        true
    })?;
    if exceeded {
        return Err("Reduza as repetições de GO ou divida o script em partes menores.".into());
    }
    Ok(batches)
}

pub fn statements(sql: &str) -> Vec<&str> {
    checked_statements(sql).unwrap_or_else(|_| vec![sql])
}

/// A formatter can preserve the token stream but still put the alias "go"
/// on a line by itself. Compare batch boundaries by token count, not bytes.
pub fn preserves_batches(before: &str, after: &str) -> bool {
    fn layout(sql: &str) -> Option<Vec<(usize, usize)>> {
        let mut spans = Vec::new();
        scan(sql, |r, after, repetitions| {
            if r.end < after {
                spans.push((code(&sql[r]).count(), repetitions));
            }
            true
        })
        .ok()?;
        Some(spans)
    }
    layout(before).is_some_and(|initial| layout(after).as_ref() == Some(&initial))
}

pub fn command_range(sql: &str, cursor: usize) -> Range<usize> {
    let mut start = 0;
    let mut result = None;
    let _ = scan(sql, |r, after, _| {
        if cursor <= after {
            // GO is a client directive, never a request to replay a write
            // when the caret rests on it or on an empty line after it.
            let separator =
                r.end < after && sql[..r.end].rfind(['\r', '\n']).is_none_or(|i| cursor > i);
            result = Some(if separator { cursor..cursor } else { r });
            return false;
        }
        start = after;
        true
    });
    result.unwrap_or(start..sql.len())
}

/// Candidate for grid metadata. Do not redirect writes into the current
/// database for a cross-database name or treat table variables as base tables.
pub fn single_table(sql: &str) -> Option<(Option<String>, String)> {
    let mut it = code(sql).peekable();
    if !it.next()?.1.eq_ignore_ascii_case("SELECT") {
        return None;
    }
    let name = |(kind, t): (Kind, &str)| match kind {
        Kind::Word if !t.starts_with(['@', '#']) => Some(t.to_owned()),
        Kind::Identifier if t.starts_with('[') => {
            Some(t[1..].strip_suffix(']')?.replace("]]", "]"))
        }
        Kind::Identifier => Some(t[1..].strip_suffix('"')?.replace("\"\"", "\"")),
        _ => None,
    };
    let mut target = None;
    let mut in_from = false;
    let mut depth = 0usize;
    while let Some((k, t)) = it.next() {
        match t {
            "(" => depth += 1,
            ")" => depth = depth.checked_sub(1)?,
            ";" if it.peek().is_some() => return None,
            "," if depth == 0 && in_from => return None,
            _ if k == Kind::Word && t.eq_ignore_ascii_case("select") => return None,
            _ if depth == 0 && k == Kind::Word => match t.to_ascii_uppercase().as_str() {
                "FROM" if target.is_none() => {
                    let first = name(it.next()?)?;
                    let source = if it.next_if(|(_, t)| *t == ".").is_some() {
                        (Some(first), name(it.next()?)?)
                    } else {
                        (None, first)
                    };
                    if source.1.starts_with(['#', '@'])
                        || it.peek().is_some_and(|(_, s)| matches!(*s, "." | "("))
                    {
                        return None;
                    }
                    target = Some(source);
                    in_from = true;
                }
                "FROM" | "DISTINCT" | "JOIN" | "APPLY" | "UNION" | "INTERSECT" | "EXCEPT"
                | "GROUP" | "HAVING" | "INTO" | "PIVOT" | "UNPIVOT" | "FOR" | "GO" | "INSERT"
                | "UPDATE" | "DELETE" | "MERGE" | "EXEC" | "EXECUTE" | "SET" | "USE" | "ALTER"
                | "DROP" | "CREATE" | "TRUNCATE" | "DECLARE" | "BEGIN" | "END" => return None,
                "WHERE" | "ORDER" => in_from = false,
                _ => {}
            },
            _ => {}
        }
    }
    target.filter(|_| depth == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mssql_editable_cells_do_not_silently_truncate_or_round() {
        for (ty, good, bad) in [
            (
                "uniqueidentifier",
                "00112233-4455-6677-8899-AABBCCDDEEFF",
                "00112233-4455-6677-8899-AABBCCDDEEFFsuffix",
            ),
            (
                "uniqueidentifier",
                "00112233-4455-6677-8899-aabbccddeeff",
                "001122334455-6677-8899-aabbccddeeff",
            ),
            ("tinyint", "255", "-1"),
            ("smallint", "-32768", "32768"),
            ("int", "0", ""),
            ("bigint", "9223372036854775807", "9223372036854775808"),
            ("float(53)", "1.25e3", "NaN"),
            ("date", "2024-02-29", " "),
            ("tinyint", "0", "256"),
            ("bit", "True", "2"),
            ("bit", "false", "no"),
            ("bit", "0", ""),
            ("bit", "1", "01"),
            ("varbinary(2)", "0x00ff", "0x000102"),
            ("varbinary(max)", "0x", "0xffg0"),
            ("binary(2)", "0xABCD", "0xABC"),
            ("image", "0xAA", "AB"),
            ("nvarchar(3)", "A🐻", "AB🐻"),
            ("varchar(3)", "abc", "abcd"),
            ("decimal(5,2)", "-000123.4500", "1234.56"),
            ("decimal(5,2)", "0.10", "1.234"),
            ("numeric(3, 3)", "+0.001", "1"),
            ("numeric(10,2)", "-0.00", "1e3"),
            ("money", "-922337203685477.5808", "922337203685477.5808"),
            ("smallmoney", "214748.3647", "214748.3648"),
            ("money", "-.00010", "-.00001"),
            ("time(0)", "23:59:59.000", "23:59:59.001"),
            (
                "datetime2(3)",
                "2026-01-01 01:02:03.333",
                "2026-01-01 01:02:03.3334",
            ),
            (
                "datetimeoffset(7)",
                "2026-01-01 01:02:03.1234567 -03:00",
                "2026-01-01 01:02:03.12345678 +03:00",
            ),
        ] {
            assert_eq!(validate_cell(ty, good), Ok(()), "{ty} {good}");
            assert!(validate_cell(ty, bad).is_err(), "{ty} {bad}");
        }
    }

    #[test]
    fn mssql_lexes_unicode_text_escaped_names_and_nested_comments() {
        assert_eq!(literal("D'Ávila 🐻"), "N'D''Ávila 🐻'");
        assert_eq!(quote_ident("a]b"), "[a]]b]");
        let sql = r#"SELECT N'@x '' :no?', [a]]?:x], "?:x", @@VERSION, @v, #t, 0xEF, .75e-3,
 geography::Point(0,0,4326), :nome, ? /* ? /* :no */ ? */ -- ?"#;
        let parsed: Vec<_> = tokens(sql).collect();
        assert_eq!(parsed.iter().map(|&(_, s)| s).collect::<String>(), sql);
        for expected in [
            (Kind::Word, "@v"),
            (Kind::Word, "@@VERSION"),
            (Kind::Word, "#t"),
            (Kind::Literal, "N'@x '' :no?'"),
            (Kind::Identifier, "[a]]?:x]"),
            (Kind::Number, ".75e-3"),
            (Kind::Number, "0xEF"),
        ] {
            assert!(parsed.contains(&expected));
        }
        assert_eq!(
            parsed
                .into_iter()
                .filter(|(k, _)| *k == Kind::Parameter)
                .map(|(_, t)| t)
                .collect::<Vec<_>>(),
            [":nome", "?"]
        );
        assert_eq!(verb("/* nota */ ;WITH cte AS (...)"), "WITH");
    }

    #[test]
    fn mssql_go_only_separates_batches_outside_tokens_and_keeps_offsets() {
        let first = "DECLARE @x nvarchar(64) = N'🐻''\nGO\nfim';\nSELECT @x AS [n]]\nGO\nm];";
        let routine = "CREATE OR ALTER PROCEDURE [dbo].[go] AS\nBEGIN\n/* GO /* ok */\nGO\n*/\nSELECT 2; SELECT 3;\nEND;";
        let last = "SELECT 4 AS go;";
        let sql = format!(
            "\u{feff}{first}\r\n  gO -- break\r\n{routine}\rGO 2 /* twice */\r{last}\nGO\n-- end"
        );
        assert_eq!(
            checked_statements(&sql).unwrap(),
            [first, routine, routine, last]
        );
        for (needle, expected) in [("🐻", first), ("SELECT 3", routine), ("SELECT 4", last)] {
            assert_eq!(
                sql[command_range(&sql, sql.find(needle).unwrap())].trim_matches(space),
                expected
            );
        }
        assert_eq!(statements("GO\n-- GO\nGO\n/* test */"), Vec::<&str>::new());
        for end in ["GO 0", "GO -1", "GO 5001", "GO 2.3", "GO;", "GO 3 xyz"] {
            assert!(checked_statements(&format!("SELECT 1;\n{end}")).is_err());
        }
    }

    #[test]
    fn mssql_rejects_incomplete_tokens_and_dynamic_go_before_any_batch() {
        for tail in [
            "GO ?",
            "GO :count",
            "GO 1 /* unfinished",
            "GO\n/* nested /* ok */",
            "GO\nSELECT N'bad''",
            "GO\nSELECT \"bad\"\"",
            "GO\nSELECT [x]]",
        ] {
            let sql = format!("INSERT dbo.t VALUES (1);\n{tail}");
            assert!(checked_statements(&sql).is_err(), "{sql}");
        }
        for valid in [
            "SELECT []",
            "SELECT [x]]]",
            "SELECT N'abc'''",
            "SELECT \"a\"\"b\"",
            "SELECT 1 /* /* */ */",
        ] {
            assert_eq!(checked_statements(valid).unwrap(), [valid]);
        }
    }

    #[test]
    fn mssql_simple_source_never_guesses_a_cross_database_target() {
        assert_eq!(
            single_table("SELECT TOP (2) p.* FROM [Loja].[O]]rdem] p ORDER BY p.id, p.n;"),
            Some((Some("Loja".into()), "O]rdem".into()))
        );
        assert_eq!(
            single_table("SELECT id FROM \"Preço\""),
            Some((None, "Preço".into()))
        );
        for sql in [
            "SELECT * FROM a.b.c",
            "SELECT * FROM other..t",
            "SELECT * FROM [#t]",
            "SELECT * FROM @var",
            "SELECT * FROM t INNER JOIN b ON b.id=t.id",
            "SELECT * FROM t CROSS APPLY dbo.f(t.id) f",
            "SELECT * INTO temp FROM t",
            "SELECT * FROM a; SELECT * FROM b",
            "SELECT * FROM a\nDELETE FROM b",
            "SELECT * FROM x UNION ALL SELECT * FROM y",
            "SELECT * FROM dbo.get_items()",
            "SELECT * FROM a,b",
            "SELECT * FROM (SELECT * FROM a) t",
        ] {
            assert_eq!(single_table(sql), None, "{sql}");
        }
    }
}

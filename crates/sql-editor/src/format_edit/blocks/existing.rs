//! Look ahead only when expanding an opener. The remainder may include other
//! statements, so the first unmatched END or enclosing arm ends the search.
use crate::{
    indent::{self, Blocks},
    sql::{self, Kind},
};
use database::Engine;
use std::borrow::Cow;

pub(super) fn has_closer(engine: Engine, tail: &str, opener: &str, base: &str) -> bool {
    // Stop on a complete line. Cutting an END IF or a Unicode identifier
    // halfway would make a valid suffix look like an unrelated one.
    let truncated = tail.len() > indent::AUTO_BYTES;
    let source = if truncated {
        let prefix = &tail[..tail.floor_char_boundary(indent::AUTO_BYTES)];
        &prefix[..prefix.rfind(['\r', '\n']).unwrap_or(0)]
    } else {
        tail
    };
    let mut offset = 0;
    let mut tokens = sql::tokens(engine, source)
        .filter_map(|token @ (kind, raw)| {
            let at = offset;
            offset += raw.len();
            (!matches!(kind, Kind::Space | Kind::Comment)).then_some((at, token))
        })
        .peekable();
    // Start with an empty stack so a complete nested statement immediately
    // after the caret owns its own END, even when the new header is empty.
    let mut nested = Blocks::default();
    let mut level = 0;
    let mut parens = 0usize;
    let mut previous = Cow::Borrowed(";");
    let mut header = true;
    let oracle = engine == Engine::Oracle;
    while let Some((at, token @ (_, raw))) = tokens.next() {
        if engine == Engine::SqlServer && raw.eq_ignore_ascii_case("GO") {
            return false;
        }
        if oracle && raw == "/" && indent::isolated(source, at) {
            return false;
        }
        let next = tokens.peek().map_or("", |(_, (_, text))| *text);
        let word = indent::key(token, &previous);
        if parens == 0 && !nested.open() {
            let aligned = || {
                let line = source[..at].rsplit(['\r', '\n']).next().unwrap();
                margin(line) >= margin(base)
            };
            if word == "END" {
                if !aligned() {
                    return false;
                }
                if truncated && next.is_empty() {
                    return true;
                }
                return if next.eq_ignore_ascii_case("IF") {
                    opener == "IF"
                } else if engine == Engine::MySql && next.eq_ignore_ascii_case("WHILE") {
                    opener == "WHILE"
                } else if next.eq_ignore_ascii_case("LOOP") {
                    matches!(opener, "LOOP" | "WHILE" | "FOR" | "FOREACH")
                } else if next.eq_ignore_ascii_case("CASE") {
                    opener == "CASE"
                } else {
                    // Includes END; and END <procedure or block label>;
                    matches!(opener, "BEGIN" | "DECLARE")
                };
            }
            if opener == "DECLARE" && word == "BEGIN" {
                return aligned();
            }
            if header {
                match (opener, word.as_ref()) {
                    ("IF" | "WHILE", "BEGIN") if engine == Engine::SqlServer => return true,
                    ("IF", "THEN") => return true,
                    ("WHILE", "DO") if engine == Engine::MySql => return true,
                    ("FOR" | "FOREACH" | "WHILE", "LOOP") if previous != "END" => return true,
                    ("CASE", "WHEN") => return aligned(),
                    _ => (),
                }
            }
            if previous == ";" {
                match word.as_ref() {
                    "EXCEPTION" => return opener == "BEGIN" && aligned(),
                    "ELSIF" | "ELSEIF" => return opener == "IF" && aligned(),
                    "ELSE" => return matches!(opener, "IF" | "CASE") && aligned(),
                    "WHEN" => return opener == "CASE" && aligned(),
                    _ => (),
                }
            }
        }
        if raw == ")" {
            parens = parens.saturating_sub(1);
        }
        let layout = nested.layout(&mut level, &word, next, parens, engine);
        if raw == "(" {
            parens += 1;
        }
        // A label introduces a separate statement, including <<x>> LOOP.
        if raw == ";" || raw == ">" && layout.after {
            header = false;
        }
        previous = word;
    }
    // Never insert a second closer just because the first was out of reach.
    truncated
}

fn margin(line: &str) -> usize {
    line.bytes()
        .take_while(|&b| matches!(b, b' ' | b'\t'))
        .fold(0, |column, b| {
            if b == b'\t' {
                column + 4 - column % 4
            } else {
                column + 1
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use Engine::{Oracle, PostgreSql};

    #[test]
    fn multiline_headers_are_already_in_progress() {
        for (opener, tail) in [
            ("IF", "\n    f(case when a then b end)\n    tHeN"),
            ("WHILE", "\n    n > 0 /* condition */ LOOP"),
            ("FOR", "\n    r in select x from t for update\nLOOP"),
            ("FOREACH", "\n    item in array vals\nloop"),
            ("CASE", "\n    x\n    WHEN 1 THEN"),
            ("DECLARE", "\n    n int;\n    -- body\nbegin"),
        ] {
            assert!(has_closer(PostgreSql, tail, opener, ""), "{opener}");
        }
    }

    #[test]
    fn matches_only_the_first_unpaired_closer() {
        for (opener, tail) in [
            ("IF", "\n    IF b THEN f(); END IF;\nEND /*done*/ if;"),
            (
                "WHILE",
                "\n    <<inner>> loop exit; end loop inner;\nEND LOOP outer;",
            ),
            ("CASE", "\n    case when a then null; end case;\nend case;"),
            ("BEGIN", "\n    BEGIN null; END;\nEND \"p\";"),
        ] {
            for engine in [Oracle, PostgreSql] {
                assert!(has_closer(engine, tail, opener, ""), "{tail}");
                assert!(!has_closer(engine, tail, opener, "    "), "{tail}");
            }
        }
        assert!(!has_closer(Oracle, "\nEND;\nEND IF;", "IF", ""));
        assert!(!has_closer(Oracle, "\nEND LOOP;\nEND;", "BEGIN", ""));
        assert!(!has_closer(Oracle, "\n/\nEND IF;", "IF", ""));
        assert!(has_closer(
            Oracle,
            "\r\n\tEND\r\n LOOP label;",
            "FOR",
            "    "
        ));
    }

    #[test]
    fn ignores_protected_text_nested_expressions_and_unrelated_arms() {
        let sql = "\n    SELECT CASE WHEN ok THEN 'END IF;' END, \"END\" FROM t; -- END IF;\n";
        for engine in [Oracle, PostgreSql] {
            for opener in ["BEGIN", "IF", "LOOP", "CASE"] {
                assert!(!has_closer(engine, sql, opener, ""), "{opener}");
            }
        }
        assert!(!has_closer(
            Oracle,
            "\n    p(q'[x' END LOOP;]');",
            "LOOP",
            ""
        ));
        assert!(!has_closer(
            PostgreSql,
            "\n    execute $q$END IF;$q$;",
            "IF",
            ""
        ));
        assert!(!has_closer(
            Oracle,
            "\nELSE\n    x();\nEND IF;",
            "IF",
            "    "
        ));
        assert!(!has_closer(
            Oracle,
            "\n    x();\nWHEN 2 THEN",
            "CASE",
            "    "
        ));
        assert!(has_closer(
            Oracle,
            "\n    x();\nEXCEPTION WHEN e THEN",
            "BEGIN",
            ""
        ));
    }

    #[test]
    fn a_local_subprogram_does_not_start_the_declarations_main_body() {
        let local = "\n    PROCEDURE p;\n    PROCEDURE p IS FUNCTION f RETURN NUMBER IS
        BEGIN RETURN 1; END f;
    BEGIN x := f(); END p;";
        assert!(!has_closer(Oracle, local, "DECLARE", ""));
        assert!(has_closer(
            Oracle,
            &format!("{local}\nBEGIN"),
            "DECLARE",
            ""
        ));
    }

    #[test]
    fn a_truncated_scan_preserves_the_existing_text() {
        let long = format!("\n-- {}\nEND IF;", "á".repeat(indent::AUTO_BYTES));
        assert!(has_closer(Oracle, &long, "IF", ""));
        assert!(!has_closer(Oracle, &format!("\n/{long}"), "IF", ""));
    }
}

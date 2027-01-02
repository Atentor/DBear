use crate::sql::{AtomicBlock, Kind, tokens};
use database::Engine;

/// Literal search with Unicode case folding. Each matching line gets one
/// navigable selection in character (not byte) coordinates for the editor.
pub struct ProjectSearch(regex::Regex);

impl ProjectSearch {
    pub fn new(needle: &str, case_sensitive: bool) -> Result<Self, String> {
        if needle.trim().is_empty() || needle.len() > 1024 {
            return Err("Informe o texto de busca (até 1024 bytes).".into());
        }
        regex::RegexBuilder::new(&regex::escape(needle))
            .case_insensitive(!case_sensitive)
            .build()
            .map(Self)
            .map_err(|_| "Texto de busca muito longo.".into())
    }

    pub fn lines<'a>(
        &'a self,
        sql: &'a str,
    ) -> impl Iterator<Item = (usize, [usize; 2], String)> + 'a {
        let mut base = 0;
        sql.split_inclusive('\n')
            .enumerate()
            .filter_map(move |(index, line)| {
                let offset = base;
                base += line.chars().count();
                let hit = self.0.find(line)?;
                let start = offset + line[..hit.start()].chars().count();
                let end = start + hit.as_str().chars().count();
                let preview = line
                    .chars()
                    .skip((start - offset).saturating_sub(50))
                    .take(180)
                    .collect::<String>();
                Some((index + 1, [start, end], preview.trim().to_owned()))
            })
    }
}

/// Unlike cursor execution, whitespace alone never terminates a script step.
/// Return slices of the original buffer for exact line and column mapping.
pub fn script_parts(engine: Engine, sql: &str) -> Result<Vec<&str>, String> {
    if engine == Engine::SqlServer {
        return database::mssql_sql::checked_statements(sql);
    }
    if engine == Engine::MySql {
        return database::mysql_sql::checked_statements(sql);
    }
    if engine == Engine::Oracle {
        return database::oracle_sql::checked_statements(sql);
    }
    database::postgres_sql::check_copy(sql)?;
    let mut out = Vec::new();
    let mut block = AtomicBlock::default();
    let mut start = 0;
    let mut end = 0;
    let mut seen = false;
    for (kind, text) in tokens(engine, sql) {
        let pos = end;
        end += text.len();
        if matches!(kind, Kind::Comment | Kind::Space) {
            continue;
        }
        if text == "\\" && !seen {
            return Err("Remova os metacomandos psql antes de executar por etapas.".into());
        }
        block.consume(text);
        if text == ";" && block.depth == 0 {
            if seen {
                out.push(sql[start..pos].trim());
            }
            start = end;
            seen = false;
        } else {
            seen = true;
        }
    }
    if block.depth != 0 {
        return Err("O bloco BEGIN ATOMIC está incompleto.".into());
    }
    if seen {
        out.push(sql[start..].trim());
    }
    Ok(out)
}

/// Format only DML and queries, keeping every literal, hint, line comment,
/// quoted identifier, parameter, PL/SQL unit and routine body intact.
pub fn format_sql(engine: Engine, sql: &str) -> Result<String, String> {
    if sql.len() > 4 * 1024 * 1024 {
        return Err("A prévia de formatação aceita scripts de até 4 MiB.".into());
    }
    let mut pos = 0;
    let mut result = String::with_capacity(sql.len());
    for part in script_parts(engine, sql)? {
        let offset = part.as_ptr() as usize - sql.as_ptr() as usize;
        // GO n runs a batch n times but its source text appears once.
        if offset < pos {
            continue;
        }
        result.push_str(&sql[pos..offset]);
        pos = offset + part.len();
        let mut words =
            tokens(engine, part).filter(|(k, _)| !matches!(k, Kind::Space | Kind::Comment));
        let first = words.next().map_or("", |v| v.1);
        if !["SELECT", "WITH", "INSERT", "UPDATE", "DELETE", "MERGE"]
            .iter()
            .any(|s| first.eq_ignore_ascii_case(s))
            || engine == Engine::Oracle
                && first.eq_ignore_ascii_case("WITH")
                && words.next().is_some_and(|(_, w)| {
                    w.eq_ignore_ascii_case("FUNCTION") || w.eq_ignore_ascii_case("PROCEDURE")
                })
        {
            result.push_str(part);
            continue;
        }
        let mut pending = "";
        let mut depth = 0usize;
        let mut prev = "";
        for (kind, token) in tokens(engine, part) {
            if kind == Kind::Space {
                pending = token;
                continue;
            }
            let keyword = kind == Kind::Word && !matches!(prev, ":" | ".") && token.len() <= 16;
            let upper = if keyword {
                token.to_ascii_uppercase()
            } else {
                String::new()
            };
            let clause = matches!(
                upper.as_str(),
                "FROM"
                    | "WHERE"
                    | "GROUP"
                    | "HAVING"
                    | "ORDER"
                    | "LIMIT"
                    | "OFFSET"
                    | "FETCH"
                    | "RETURNING"
                    | "VALUES"
                    | "SET"
                    | "UNION"
                    | "INTERSECT"
                    | "EXCEPT"
                    | "INNER"
                    | "LEFT"
                    | "RIGHT"
                    | "FULL"
                    | "CROSS"
                    | "JOIN"
                    | "AND"
                    | "OR"
            ) || engine == Engine::Oracle
                && matches!(upper.as_str(), "START" | "CONNECT" | "MINUS");
            let break_line = clause
                && depth == 0
                && !pending.is_empty()
                && !pending.contains(['\n', '\r'])
                && !(upper == "JOIN"
                    && [
                        "INNER", "LEFT", "RIGHT", "FULL", "CROSS", "OUTER", "NATURAL",
                    ]
                    .iter()
                    .any(|s| prev.eq_ignore_ascii_case(s)));
            if break_line {
                result.push('\n');
                if matches!(upper.as_str(), "AND" | "OR") {
                    result.push_str("    ");
                }
            } else {
                result.push_str(pending);
            }
            pending = "";
            if clause
                || matches!(
                    upper.as_str(),
                    "SELECT"
                        | "WITH"
                        | "INSERT"
                        | "UPDATE"
                        | "DELETE"
                        | "MERGE"
                        | "BY"
                        | "INTO"
                        | "AS"
                        | "OUTER"
                        | "ON"
                        | "IS"
                        | "NOT"
                        | "NULL"
                        | "IN"
                        | "DESC"
                        | "ASC"
                        | "DISTINCT"
                        | "USING"
                        | "ALL"
                        | "CASE"
                        | "WHEN"
                        | "THEN"
                        | "END"
                        | "ELSE"
                )
            {
                result.push_str(&upper);
            } else {
                result.push_str(token);
            }
            match token {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                _ => {}
            }
            prev = token;
        }
        result.push_str(pending);
    }
    result.push_str(&sql[pos..]);
    if engine == Engine::SqlServer && !database::mssql_sql::preserves_batches(sql, &result) {
        return Ok(sql.to_owned());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_search_tracks_unicode_offsets_and_crlf() {
        let sql = "-- 🐻\r\né Ação(1);\nAcao(2)";
        let pattern = ProjectSearch::new("ação", false).unwrap();
        assert_eq!(
            pattern.lines(sql).collect::<Vec<_>>(),
            [(2, [8, 12], "é Ação(1);".into())]
        );
        assert!(
            ProjectSearch::new("ação", true)
                .unwrap()
                .lines(sql)
                .next()
                .is_none()
        );
    }

    #[test]
    fn script_keeps_internal_delimiters_and_comments() {
        let sql = "DO $$BEGIN PERFORM 1; END$$; -- x;\n select 't;';\nCREATE FUNCTION f() RETURNS int LANGUAGE SQL BEGIN ATOMIC SELECT CASE WHEN true THEN 1 END; END;";
        let parts = script_parts(Engine::PostgreSql, sql).unwrap();
        assert_eq!(parts.len(), 3);
        assert!(parts[2].ends_with("END; END"));
        assert!(script_parts(Engine::PostgreSql, "DELETE FROM t; COPY t FROM STDIN;").is_err());
        let sql = "BEGIN x(); y(); END;\n/\nselect q'[a;b]' from dual;";
        assert_eq!(
            script_parts(Engine::Oracle, sql).unwrap(),
            ["BEGIN x(); y(); END;", "select q'[a;b]' from dual"]
        );
    }

    #[test]
    fn mssql_formatter_does_not_turn_identifiers_into_batch_delimiters() {
        let db = Engine::SqlServer;
        for sql in [
            "select 1 as\ngo from dbo.t",
            "select 1 as\ngo /* alias */ from dbo.t",
        ] {
            assert_eq!(script_parts(db, sql).unwrap().len(), 1);
            for result in [
                format_sql(db, sql).unwrap(),
                crate::indent::format_sql(db, sql, "\n"),
            ] {
                assert_eq!(script_parts(db, &result).unwrap().len(), 1, "{result}");
            }
        }
    }

    #[test]
    fn mssql_format_keeps_go_and_only_edits_each_batch_once() {
        let sql =
            "SELECT @x, [a]]b] FROM [dbo].[t] WHERE k=:v;\nGO 2 -- repeat\nSELECT N'á\nGO\nx';";
        let db = Engine::SqlServer;
        for formatted in [
            format_sql(db, sql).unwrap(),
            crate::indent::format_sql(db, sql, "\n"),
        ] {
            assert!(formatted.contains("\nGO 2 -- repeat\n"), "{formatted}");
            assert_eq!(formatted.matches("@x").count(), 1);
            let batches = script_parts(db, &formatted).unwrap();
            assert_eq!(batches.len(), 3);
            assert_eq!(batches[0], batches[1]);
            assert!(batches[2].contains("N'á\nGO\nx'"));
        }
    }

    #[test]
    fn formatter_preserves_tokens_and_units() {
        let pg = "select :order, 'select where', \"from\" from foo left join bar on true where a=$1;\nDO $$BEGIN PERFORM 1; END$$;";
        let formatted = format_sql(Engine::PostgreSql, pg).unwrap();
        assert_eq!(
            formatted,
            "SELECT :order, 'select where', \"from\"\nFROM foo\nLEFT JOIN bar ON true\nWHERE a=$1;\nDO $$BEGIN PERFORM 1; END$$;"
        );
        let plsql = "begin null; end;\n/\nselect /*+ hint */ q'<from>' from dual;";
        assert_eq!(
            format_sql(Engine::Oracle, plsql).unwrap(),
            "begin null; end;\n/\nSELECT /*+ hint */ q'<from>'\nFROM dual;"
        );
    }
}

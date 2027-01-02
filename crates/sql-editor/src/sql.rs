//! Shared scanner for the editor colors and the statement under the cursor.

use database::{Engine, oracle_sql, postgres_sql::tokens as postgres_tokens};
pub use oracle_sql::Kind;

pub fn tokens(engine: Engine, sql: &str) -> impl Iterator<Item = (Kind, &str)> {
    // Only the selected lexer advances.
    let mut pg = postgres_tokens(sql);
    let mut oracle = oracle_sql::tokens(sql);
    let mut mysql = database::mysql_sql::tokens(sql);
    let mut mssql = database::mssql_sql::tokens(sql);
    std::iter::from_fn(move || match engine {
        Engine::PostgreSql => pg.next(),
        Engine::Oracle => oracle.next(),
        Engine::MySql => mysql.next(),
        Engine::SqlServer => mssql.next(),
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

#[derive(Clone, Copy, PartialEq)]
enum Statement {
    Start,
    CteName,
    With,
    Explain,
    Write,
    Other,
}

impl Statement {
    // Only consider the command verb, not e.g. FOR UPDATE or ON CONFLICT DO UPDATE.
    fn consume(&mut self, token: &str) {
        if *self == Self::CteName {
            // A CTE may itself be named update, delete or values.
            if !token.eq_ignore_ascii_case("recursive") {
                *self = Self::With;
            }
            return;
        }
        if !matches!(self, Self::Start | Self::With | Self::Explain) {
            return;
        }
        if token.eq_ignore_ascii_case("update") || token.eq_ignore_ascii_case("delete") {
            *self = Self::Write;
        } else if token.eq_ignore_ascii_case("with") || (*self == Self::With && token == ",") {
            *self = Self::CteName;
        } else if *self == Self::Start && token.eq_ignore_ascii_case("explain") {
            // EXPLAIN ANALYZE runs its argument. Err on the side of confirming.
            *self = Self::Explain;
        } else if *self == Self::Start
            || ["select", "insert", "merge", "values", "table"]
                .iter()
                .any(|word| token.eq_ignore_ascii_case(word))
        {
            *self = Self::Other;
        }
    }

    fn continues(self, rest: &str) -> bool {
        if matches!(self, Self::Start | Self::Other) {
            return false;
        }
        let Some((_, next)) =
            postgres_tokens(rest).find(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
        else {
            return false;
        };
        if self != Self::Write {
            return self == Self::CteName
                || next == ","
                || next.eq_ignore_ascii_case("update")
                || next.eq_ignore_ascii_case("delete")
                || next.eq_ignore_ascii_case("as");
        }
        // A predicate can continue with an operator, AND, OR, a cast, etc.
        // Only split a write when the next block starts a separate command.
        #[rustfmt::skip]
        const COMMANDS: &[&str] = &[
            "select", "with", "values", "table", "insert", "update", "delete", "merge",
            "truncate", "create", "drop", "alter", "do", "call", "explain", "begin", "start",
            "commit", "rollback", "savepoint", "release", "show", "reset", "copy", "grant",
            "revoke", "vacuum", "analyze", "reindex", "abort", "prepare", "execute", "lock",
        ];
        !COMMANDS.iter().any(|word| next.eq_ignore_ascii_case(word))
    }
}

/// Check the exact PostgreSQL selection or script to be sent. A WHERE inside
/// a subquery does not restrict the surrounding UPDATE or DELETE.
pub fn has_unfiltered_write(sql: &str) -> bool {
    unfiltered(Engine::PostgreSql, sql)
}

fn unfiltered(engine: Engine, sql: &str) -> bool {
    let mut statement = Statement::Start;
    let mut parents = Vec::new();
    let mut previous = "";
    for (kind, token) in tokens(engine, sql) {
        if matches!(kind, Kind::Space | Kind::Comment) {
            continue;
        }
        match token {
            "(" => {
                parents.push(statement);
                statement = if statement == Statement::With
                    && (previous.eq_ignore_ascii_case("as")
                        || previous.eq_ignore_ascii_case("materialized"))
                {
                    Statement::Start
                } else {
                    Statement::Other
                };
            }
            ")" | ";" => {
                if statement == Statement::Write {
                    return true;
                }
                statement = if token == ")" {
                    parents.pop().unwrap_or(Statement::Other)
                } else {
                    Statement::Start
                };
            }
            _ if statement == Statement::Write && previous != "." => {
                if token.eq_ignore_ascii_case("returning") {
                    return true;
                }
                if token.eq_ignore_ascii_case("where") {
                    statement = Statement::Other;
                }
            }
            _ => statement.consume(token),
        }
        previous = token;
    }
    statement == Statement::Write || parents.contains(&Statement::Write)
}

/// Review only the exact statement, selection or script that will be dispatched.
pub fn execution_warning(engine: Engine, sql: &str) -> Option<&'static str> {
    if engine == Engine::SqlServer {
        // T-SQL also permits adjacent statements without a semicolon. A
        // subsequent SELECT's WHERE must not suppress a write warning.
        let mut writing = false;
        let mut go = false;
        let mut depth = 0usize;
        let mut cases = 0usize;
        for (kind, text) in tokens(engine, sql) {
            match text {
                "(" => depth += 1,
                ")" => depth = depth.saturating_sub(1),
                ";" if writing && depth == 0 => return Some(UNFILTERED),
                _ if depth == 0 && kind == Kind::Word && text.len() <= 8 => {
                    match text.to_ascii_uppercase().as_str() {
                        "DROP" | "TRUNCATE" => {
                            return Some(
                                "DROP ou TRUNCATE pode excluir objetos ou todos os dados da tabela. Confira o destino e o SQL.",
                            );
                        }
                        "CASE" => cases += 1,
                        "END" if cases > 0 => cases -= 1,
                        "WHERE" => writing = false,
                        "GO" | "SELECT" | "INSERT" | "MERGE" | "UPDATE" | "DELETE" | "EXEC"
                        | "EXECUTE" | "END" | "IF" | "WHILE"
                            if writing =>
                        {
                            return Some(UNFILTERED);
                        }
                        "GO" => go = true,
                        "UPDATE" | "DELETE" => writing = true,
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        if writing {
            return Some(UNFILTERED);
        }
        if go && let Ok(batches) = database::mssql_sql::checked_statements(sql) {
            for repeated in batches.chunk_by(|a, b| a.as_ptr() == b.as_ptr()) {
                if repeated.len() > 1
                    && tokens(engine, repeated[0]).any(|(kind, text)| {
                        kind == Kind::Word
                            && text.len() <= 8
                            && matches!(
                                text.to_ascii_uppercase().as_str(),
                                "INSERT"
                                    | "UPDATE"
                                    | "DELETE"
                                    | "MERGE"
                                    | "EXEC"
                                    | "EXECUTE"
                                    | "INTO"
                                    | "CREATE"
                                    | "ALTER"
                            )
                    })
                {
                    return Some(
                        "GO vai repetir um lote com possíveis alterações. Confira a contagem e a transação antes de executar.",
                    );
                }
            }
        }
        return None;
    }
    if engine == Engine::MySql {
        for statement in database::mysql_sql::statements(sql) {
            if tokens(engine, statement).any(|(k, t)| k == Kind::Comment && t.starts_with("/*!")) {
                return Some(
                    "O SQL contém um comentário executável MySQL. Confira as instruções e o destino antes de executar.",
                );
            }
            if unfiltered(engine, statement) {
                return Some(UNFILTERED);
            }
            match database::mysql_sql::verb(statement)
                .to_ascii_uppercase()
                .as_str()
            {
                "DROP" | "TRUNCATE" => {
                    return Some(
                        "DROP ou TRUNCATE pode excluir objetos ou todos os dados da tabela e confirmar alterações pendentes. Confira o destino e o SQL.",
                    );
                }
                "CREATE" | "ALTER" | "RENAME" | "GRANT" | "REVOKE" | "LOCK" | "UNLOCK"
                | "ANALYZE" | "OPTIMIZE" | "REPAIR" | "FLUSH" | "CHECK" | "RESET" | "CACHE"
                | "INSTALL" | "UNINSTALL" => {
                    return Some(
                        "O comando MySQL pode confirmar alterações pendentes de todas as abas desta conexão, mesmo se falhar. Revise a transação antes de executar.",
                    );
                }
                _ => {}
            }
        }
        return None;
    }
    if engine == Engine::Oracle {
        for statement in database::oracle_statements(sql) {
            let verb = oracle_sql::tokens(statement)
                .find(|(k, _)| !matches!(k, Kind::Space | Kind::Comment))?
                .1;
            if [
                "create",
                "alter",
                "drop",
                "truncate",
                "rename",
                "grant",
                "revoke",
                "comment",
                "audit",
                "noaudit",
                "purge",
                "flashback",
                "analyze",
            ]
            .iter()
            .any(|key| verb.eq_ignore_ascii_case(key))
            {
                return Some(
                    "O DDL Oracle pode confirmar alterações pendentes de todas as abas desta conexão, mesmo se falhar. Revise a transação antes de executar.",
                );
            }
            if unfiltered(engine, statement) {
                return Some(UNFILTERED);
            }
        }
    } else {
        if has_unfiltered_write(sql) {
            return Some(UNFILTERED);
        }
        if postgres_tokens(sql).any(|(kind, text)| {
            kind == Kind::Word
                && (text.eq_ignore_ascii_case("drop") || text.eq_ignore_ascii_case("truncate"))
        }) {
            return Some(
                "DROP ou TRUNCATE pode excluir objetos ou todos os dados da tabela. Confira o destino e o SQL.",
            );
        }
    }
    None
}

const UNFILTERED: &str = "O SQL contém um UPDATE ou DELETE sem WHERE. Isso pode alterar ou excluir todas as linhas da tabela.";

/// SQL-standard routine bodies can contain semicolons without dollar quoting.
/// CASE ... END also occurs within these bodies.
#[derive(Default)]
pub(super) struct AtomicBlock {
    pub depth: usize,
    begin: bool,
}

impl AtomicBlock {
    pub fn consume(&mut self, token: &str) {
        if (self.begin && token.eq_ignore_ascii_case("atomic"))
            || (self.depth > 0 && token.eq_ignore_ascii_case("case"))
        {
            self.depth += 1;
        } else if token.eq_ignore_ascii_case("end") {
            self.depth = self.depth.saturating_sub(1);
        }
        self.begin = token.eq_ignore_ascii_case("begin");
    }
}

/// Untrimmed byte range of the cursor's command, shared by execution and completion.
pub fn command_range(engine: Engine, sql: &str, cursor: usize) -> std::ops::Range<usize> {
    if engine == Engine::SqlServer {
        return database::mssql_sql::command_range(sql, cursor);
    }
    if engine == Engine::MySql {
        return database::mysql_sql::command_range(sql, cursor);
    }
    if engine == Engine::Oracle {
        return oracle_sql::command_range(sql, cursor);
    }
    let mut start = 0;
    let mut end = 0;
    let mut parens = 0_usize;
    let mut block = AtomicBlock::default();
    let mut statement = Statement::Start;
    let mut continuing = false;
    for (kind, token) in postgres_tokens(sql) {
        let offset = end;
        end += token.len();
        if kind == Kind::Space
            && !continuing
            && parens == 0
            && block.depth == 0
            && let Some((before, after)) = blank_lines(token)
        {
            // Every blank line in a run of comments and whitespace sees
            // the same next token. Scan ahead only once per run.
            if statement.continues(&sql[end..]) {
                continuing = true;
                continue;
            }
            if cursor <= offset + before {
                return start..offset + before;
            }
            if cursor < offset + after {
                return cursor..cursor;
            }
            start = offset + after;
            block = AtomicBlock::default();
            statement = Statement::Start;
            continue;
        }
        if matches!(kind, Kind::Space | Kind::Comment) {
            continue;
        }
        continuing = false;
        if parens == 0 && block.depth == 0 {
            statement.consume(token);
        }
        block.consume(token);
        match token {
            "(" => parens += 1,
            ")" => parens = parens.saturating_sub(1),
            ";" if parens == 0 && block.depth == 0 => {
                let after = &sql[end..];
                if cursor < end
                    || (cursor == end && after.starts_with(char::is_whitespace))
                    || (after.trim_ascii_start().is_empty() && blank_lines(after).is_none())
                {
                    break;
                }
                start = end;
                statement = Statement::Start;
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
    statement_range(engine, sql, cursor).map_or("", |range| &sql[range])
}

/// The exact bytes executed when there is no explicit user selection.
pub(super) fn statement_range(
    engine: Engine,
    sql: &str,
    cursor: usize,
) -> Option<std::ops::Range<usize>> {
    let range = command_range(engine, sql, cursor);
    let block = &sql[range.clone()];
    if engine == Engine::SqlServer {
        if database::mssql_sql::verb(block).is_empty() {
            return None;
        }
        return Some(
            range.end - block.trim_ascii_start().len()..range.start + block.trim_ascii_end().len(),
        );
    }
    let mut first = range.start;
    for (kind, token) in tokens(engine, block) {
        if matches!(kind, Kind::Space | Kind::Comment)
            && !(engine == Engine::MySql && token.starts_with("/*!"))
        {
            first += token.len();
            continue;
        }
        if token == ";"
            || (engine == Engine::Oracle && token == "/")
            || (cursor < first && !sql[cursor..first].trim_matches([' ', '\t']).is_empty())
        {
            break;
        }
        let start = range.end - block.trim_ascii_start().len();
        let end = range.start + block.trim_ascii_end().len();
        return Some(start..end);
    }
    None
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
    fn editor_reviews_semantic_tokens_in_each_dialect() {
        let pg = Engine::PostgreSql;
        let ora = Engine::Oracle;
        assert!(execution_warning(pg, "SELECT 'DROP'; -- truncate").is_none());
        assert!(execution_warning(pg, "SELECT 1; DROP TABLE t").is_some());
        assert!(execution_warning(pg, "TRUNCATE t").is_some());
        assert!(execution_warning(ora, "SELECT q'[drop table t;]' FROM dual").is_none());
        assert!(
            execution_warning(
                ora,
                "BEGIN NULL; END;\n/\n/* risk */ ALTER TABLE t DROP COLUMN v"
            )
            .unwrap()
            .contains("Oracle")
        );
        assert!(
            execution_warning(ora, "UPDATE t SET price = 1")
                .unwrap()
                .contains("WHERE")
        );
    }

    #[test]
    fn mssql_cursor_after_go_never_replays_a_completed_write() {
        let db = Engine::SqlServer;
        for sep in ["GO", "GO 2", "GO -- batch", "  Go 2 /* repeat */"] {
            let sql = format!("INSERT dbo.t VALUES (1);\r\n{sep}\r\n  \n");
            assert_eq!(statement_for(db, &sql, sql.len()), "");
            assert_eq!(statement_for(db, &sql, sql.find(sep).unwrap() + 2), "");
            assert_eq!(statement_for(db, &sql, 3), "INSERT dbo.t VALUES (1);");
        }
    }

    #[test]
    fn mssql_warns_only_when_the_repeated_batch_can_write() {
        let db = Engine::SqlServer;
        for sql in [
            "INSERT dbo.t VALUES(1)\nGO 3",
            "UPDATE dbo.t SET n=n+1 WHERE id=3\nGO 2 -- repeat",
            "SELECT 1\nGO\nEXEC dbo.p\nGO 2",
        ] {
            assert!(execution_warning(db, sql).unwrap().contains("GO"), "{sql}");
        }
        for sql in [
            "INSERT dbo.t VALUES(1)\nGO\nSELECT N'insert'\nGO 2",
            "SELECT N'EXEC dbo.p'\nGO 2",
            "INSERT dbo.t VALUES(1)\nGO 1",
        ] {
            assert!(execution_warning(db, sql).is_none(), "{sql}");
        }
    }

    #[test]
    fn mssql_execute_current_batch_uses_go_not_semicolons_or_blank_lines() {
        let db = Engine::SqlServer;
        let batch = "DECLARE @x int = 1;\n\nSELECT @x AS [GO];";
        let sql = format!("{batch}\nGO -- split\n;WITH c AS (SELECT 2 AS x) SELECT * FROM c;");
        assert_eq!(statement_for(db, &sql, sql.find("SELECT").unwrap()), batch);
        assert!(statement_for(db, &sql, sql.len()).starts_with(";WITH"));
        assert!(
            execution_warning(
                db,
                "SELECT N'DROP'; -- DELETE\nGO\nUPDATE t SET k=1 WHERE id=3"
            )
            .is_none()
        );
        assert!(
            execution_warning(
                db,
                "DECLARE @x int=1\nUPDATE t SET x=@x\nSELECT * FROM t WHERE id=2"
            )
            .is_some()
        );
        assert!(execution_warning(db, "SELECT [DELETE], N'TRUNCATE'").is_none());
        assert!(
            execution_warning(
                db,
                "UPDATE t SET x=CASE WHEN a=1 THEN 1 ELSE 0 END WHERE id=2"
            )
            .is_none()
        );
        assert!(execution_warning(db, "SELECT 1\nGO\nDROP TABLE t").is_some());
    }

    #[test]
    fn mysql_caret_and_review_respect_routines_and_comments() {
        let mysql = Engine::MySql;
        let routine = "CREATE TRIGGER t BEFORE UPDATE ON orders FOR EACH ROW BEGIN SET NEW.n=1; SET NEW.k=2; END";
        let sql = format!("DELIMITER //\n{routine}//\nDELIMITER ;\nSELECT `k` FROM t;");
        let unit = statement_for(mysql, &sql, sql.find("NEW.k").unwrap());
        assert_eq!(unit, routine);
        assert!(execution_warning(mysql, unit).unwrap().contains("MySQL"));
        assert!(!statement_for(mysql, &sql, sql.find("SELECT").unwrap()).contains("//"));
        assert!(
            execution_warning(mysql, "UPDATE `t` SET `where` = 'WHERE' # WHERE id=1")
                .unwrap()
                .contains("WHERE")
        );
        assert!(execution_warning(mysql, "SELECT 'DROP', `delete` # TRUNCATE").is_none());
        assert!(execution_warning(mysql, "/*!50001 DROP TABLE t */").is_some());
        assert_eq!(
            statement_for(mysql, "/*!50001 SET @foo=1 */;", 4),
            "/*!50001 SET @foo=1 */"
        );
    }

    #[test]
    fn writes_keep_the_whole_predicate_across_blank_lines() {
        for block in [
            "UPDATE t SET active = false\r\n\r\nWHERE id=2;",
            "delete from t\n\n-- only one\n\nwhere enabled\n\nand id = 2\n\nor id = 3",
            "WITH ids AS (SELECT id FROM other)\n\nDELETE FROM t\n\nUSING ids\n\nWHERE t.id = ids.id",
            "update t set v = (select max(v) from u)\n\n/* filter */ where flag\n\n= false returning id",
        ] {
            let sql = format!("select 1\n\n{block}\n\nselect 2");
            let start = sql.find(block).unwrap();
            for pos in start..start + block.len() {
                assert_eq!(statement(&sql, pos), block);
            }
            assert_eq!(at(&sql, "select 2"), "select 2");
            assert!(!has_unfiltered_write(block));
        }
        let sql = "UPDATE a SET x=1\n\nDELETE FROM b WHERE k=1\n\nCOMMIT";
        assert_eq!(at(sql, "UPDATE"), "UPDATE a SET x=1");
        assert_eq!(at(sql, "DELETE"), "DELETE FROM b WHERE k=1");
        assert_eq!(at(sql, "COMMIT"), "COMMIT");
    }

    #[test]
    fn long_comment_runs_keep_the_predicate_and_stop_at_the_next_command() {
        let comments = "\r\n\r\n-- filtro\n\n/* WHERE */".repeat(4096);
        let update = format!("UPDATE t SET n=1{comments}\n\nWHERE id=2");
        let sql = format!("{update}\n\n-- separate\n\nSELECT 3;");
        for cursor in [0, update.len() / 2, update.len() - 1] {
            assert_eq!(
                command_range(Engine::PostgreSql, &sql, cursor),
                0..update.len()
            );
        }
        assert_eq!(at(&sql, "SELECT"), "SELECT 3;");
        assert_eq!(at(&sql, "-- separate"), "");
    }

    #[test]
    fn unfiltered_writes_are_checked_per_statement_and_cte() {
        for sql in [
            "/* WHERE */ UPDATE t SET x='WHERE' -- WHERE id=2",
            r#"delete from "where" returning id as "WHERE""#,
            "update t set x = (select x from u where k=1)",
            "select 1; delete from t; select 1 where true",
            "WITH x AS (SELECT 1 WHERE true) uPdAtE t SET a = 2",
            "WITH values AS (SELECT 1) DELETE FROM t",
            "EXPLAIN (ANALYZE true, VERBOSE) UPDATE t SET n=1",
            "WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x WHERE k=1",
            "with x as (select 1), y as (update t set a = 1 returning *) select * from y",
            "update t set x=other.where from other",
            "delete from t returning $$where$$",
        ] {
            assert!(has_unfiltered_write(sql), "{sql}");
        }
        for sql in [
            "/* delete from t */ SELECT 'update'; -- delete",
            r#"select "delete", "update" from t for update"#,
            "DO $$ BEGIN DELETE FROM t; END $$;",
            "INSERT INTO t VALUES (1) ON CONFLICT (k) DO UPDATE SET v = 1",
            "update t set x=1 WHERE id=42; delete from t where false",
            "WITH x AS (DELETE FROM t WHERE k=1 RETURNING *) UPDATE b SET x=2 WHERE k=1",
            "WITH x AS (SELECT 1) SELECT * FROM t FOR UPDATE",
            "WITH update AS (SELECT 1), delete AS (SELECT 2) SELECT * FROM update",
            "EXPLAIN ANALYZE SELECT * FROM t FOR UPDATE",
        ] {
            assert!(!has_unfiltered_write(sql), "{sql}");
        }
        let mut editor = crate::SqlEditor::new("DELETE FROM t WHERE id=1");
        editor.restore_selection([0, 13]);
        assert!(has_unfiltered_write(&editor.current_sql()));
        assert!(!has_unfiltered_write(&editor.text));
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

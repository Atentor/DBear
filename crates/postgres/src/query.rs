use database::{
    Command, MAX_ROWS, QueryResult, ResultSet,
    postgres_sql::{Kind, tokens},
};
use futures_util::TryStreamExt;
use sqlparser::{
    ast::{Expr, Query, Select, SetExpr, Statement, Value, Visit, Visitor},
    dialect::PostgreSqlDialect,
    parser::Parser,
    tokenizer::Tokenizer,
};
use std::{ops::ControlFlow, time::Instant};
use tokio_postgres::{Client, Error, SimpleQueryMessage};

const MAX_SETS: usize = 100;
const MAX_BYTES: usize = 16 * 1024 * 1024;

/// In manual mode, leave the user's BEGIN options intact and let ROLLBACK
/// reach the server even when an aborted transaction rejects the usual probe.
/// Never split or rewrite the script.
pub(super) fn needs_transaction(command: &Command, notices: &mut String) -> bool {
    let sql = match command {
        Command::Execute(sql) | Command::GridQuery(sql) | Command::GridScript(sql) => sql,
        Command::ApplyDdl(_) => return true,
        // Grid saves and table DDL have their own savepoint guard.
        _ => return false,
    };
    let mut tokens = tokens(sql)
        .filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
        .map(|(_, value)| value)
        .skip_while(|&value| value == ";")
        .peekable();
    let Some(first) = tokens.next() else {
        return false;
    };
    let explicit = ["BEGIN", "START", "COMMIT", "END", "ROLLBACK", "ABORT"]
        .iter()
        .any(|keyword| first.eq_ignore_ascii_case(keyword))
        || (first.eq_ignore_ascii_case("PREPARE")
            && tokens
                .peek()
                .is_some_and(|word| word.eq_ignore_ascii_case("TRANSACTION")));
    if explicit && tokens.any(|t| t == ";") && tokens.any(|t| t != ";") {
        notices.push_str("O script controla a transação. Após COMMIT ou ROLLBACK, use BEGIN para manter as próximas alterações do script pendentes.\n");
    }
    !explicit
}

pub(super) fn single_query(sql: &str) -> Option<Box<Query>> {
    match single_statement(sql)? {
        Statement::Query(query) => Some(query),
        _ => None,
    }
}

fn single_statement(sql: &str) -> Option<Statement> {
    // Bound the work on the session thread, including long left-associative
    // expressions whose resulting tree can be deeper than the parser stack.
    if sql.len() > 128 * 1024 {
        return None;
    }
    let dialect = PostgreSqlDialect {};
    let tokens = Tokenizer::new(&dialect, sql).tokenize().ok()?;
    if tokens.len() > 1024 {
        return None;
    }
    let mut statements = Parser::new(&dialect)
        .with_recursion_limit(12)
        .with_tokens(tokens)
        .parse_statements()
        .ok()?
        .into_iter();
    match (statements.next(), statements.next()) {
        (Some(statement), None) => Some(statement),
        _ => None,
    }
}

pub(super) fn is_read_query(sql: &str) -> bool {
    single_query(sql).as_deref().is_some_and(is_read_select)
}

// This is a syntactic classification only. A SELECT can invoke a function
// with side effects, so the server must still enforce READ ONLY for paging.
pub(super) fn is_read_select(query: &Query) -> bool {
    read_select(query, false)
}

pub(super) fn read_select(query: &Query, binds: bool) -> bool {
    matches!(
        query.body.as_ref(),
        SetExpr::Select(_) | SetExpr::SetOperation { .. } | SetExpr::Query(_)
    ) && query.visit(&mut ReadOnlySelect { binds }).is_continue()
}

/// The editor only sends bound parameters where the driver has a native path
/// that also preserves result delivery and the existing transaction rules.
pub fn supports_binds(sql: &str, script: bool) -> bool {
    match single_statement(sql) {
        Some(Statement::Query(query)) => !script && read_select(&query, true),
        Some(Statement::Insert(i)) => i.returning.is_none(),
        Some(Statement::Update(u)) => u.returning.is_none(),
        Some(Statement::Delete(d)) => d.returning.is_none(),
        _ => false,
    }
}

pub(super) async fn execute_bound(
    client: &Client,
    sql: &str,
    binds: &[Option<String>],
) -> Result<u64, Error> {
    let params: Vec<_> = binds
        .iter()
        .map(|v| super::grid_save::Param(v.as_deref()))
        .collect();
    let refs: Vec<_> = params
        .iter()
        .map(|v| v as &(dyn tokio_postgres::types::ToSql + Sync))
        .collect();
    client.execute(sql, &refs).await
}

struct ReadOnlySelect {
    binds: bool,
}

impl Visitor for ReadOnlySelect {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if !query.locks.is_empty() {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        if select.into.is_some() {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if !self.binds && matches!(expr, Expr::Value(v) if matches!(v.value, Value::Placeholder(_)))
        {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    // A statement below the top-level Query can be a writable CTE.
    fn pre_visit_statement(&mut self, _: &Statement) -> ControlFlow<()> {
        ControlFlow::Break(())
    }
}

#[derive(Default, PartialEq)]
pub(super) enum Mode {
    #[default]
    Limited,
    Script,
    // FETCH and the object browser set their own limits in SQL.
    Batch,
}

/// Shared across the whole script. A large cell is never silently cut in half.
#[derive(Default)]
struct Results {
    result: QueryResult,
    bytes: usize,
    rows: usize,
    mode: Mode,
}

impl Results {
    fn reserve(&mut self, bytes: usize) -> bool {
        let limit = if self.mode == Mode::Batch {
            database::ReadBudget::query_limit()
        } else {
            MAX_BYTES
        };
        if bytes > limit.saturating_sub(self.bytes) {
            self.result.truncated = true;
            return false;
        }
        self.bytes += bytes;
        true
    }

    fn columns<'a>(&mut self, names: impl Iterator<Item = &'a str>) {
        if self.result.sets.len() == MAX_SETS {
            self.result.truncated = true;
            return;
        }
        let mut set = ResultSet::default();
        for name in names {
            if !self.reserve(size_of::<String>() + name.len()) {
                return;
            }
            set.columns.push(name.to_owned());
        }
        self.result.sets.push(set);
    }

    fn row<'a>(
        &mut self,
        cells: impl ExactSizeIterator<Item = Result<Option<&'a str>, Error>>,
    ) -> Result<(), Error> {
        if self.mode == Mode::Limited && self.rows == MAX_ROWS {
            self.result.truncated = true;
            return Ok(());
        }
        if !self
            .reserve(size_of::<Vec<Option<String>>>() + cells.len() * size_of::<Option<String>>())
        {
            return Ok(());
        }
        let mut values = Vec::with_capacity(cells.len());
        for cell in cells {
            let cell = cell?;
            if !self.reserve(cell.map_or(0, str::len)) {
                return Ok(());
            }
            values.push(cell.map(str::to_owned));
        }
        if let Some(set) = self.result.sets.last_mut() {
            set.rows.push(values);
            self.rows += 1;
        }
        Ok(())
    }
}

pub(super) async fn run(client: &Client, sql: &str, mode: Mode) -> Result<QueryResult, Error> {
    let start = Instant::now();
    let stream = client.simple_query_raw(sql).await?;
    tokio::pin!(stream);
    let mut results = Results {
        mode,
        ..Default::default()
    };
    // Drain to ReadyForQuery even after the display cap. Never change the SQL,
    // lose a later error in the same script, or reissue a write to get results.
    while let Some(message) = stream.try_next().await? {
        match message {
            SimpleQueryMessage::CommandComplete(n) => {
                results.result.affected = results.result.affected.saturating_add(n);
            }
            SimpleQueryMessage::RowDescription(cols) if !results.result.truncated => {
                results.columns(cols.iter().map(|col| col.name()));
            }
            SimpleQueryMessage::Row(row) if !results.result.truncated => {
                results.row((0..row.len()).map(|i| row.try_get(i)))?;
            }
            _ => {}
        }
    }
    if results.result.truncated && results.mode == Mode::Batch {
        results
            .result
            .notices
            .push_str(database::ReadBudget::NOTICE);
    } else if results.result.truncated && results.mode == Mode::Script {
        results.result.notices.push_str("Resultado parcial. Comandos sem cursor guardam até 100 resultados e aproximadamente 16 MiB por execução. Execute o SELECT separadamente para usar a rolagem sob demanda.\n");
    }
    results.result.elapsed = start.elapsed();
    Ok(results.result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bind_paths_distinguish_scripts_locks_and_returning() {
        assert!(supports_binds(
            "SELECT * FROM t WHERE id = $1::integer",
            false
        ));
        assert!(!is_read_query("SELECT * FROM t WHERE id = $1::integer"));
        assert!(!supports_binds("SELECT $1", true));
        assert!(supports_binds("INSERT INTO t VALUES ($1)", true));
        assert!(supports_binds("UPDATE t SET id=$1 WHERE id=$2", false));
        assert!(!supports_binds(
            "DELETE FROM t WHERE id=$1 RETURNING *",
            false
        ));
        assert!(!supports_binds(
            "SELECT * FROM t WHERE id=$1 FOR UPDATE",
            false
        ));
        assert!(!supports_binds("SELECT $1; DELETE FROM t", false));
    }

    #[test]
    fn manual_mode_leaves_explicit_controls_and_utility_commands_alone() {
        let mut notices = String::new();
        for sql in [
            " ; /* leading /* nested */ comment */ bEgIn READ ONLY;",
            " -- abc\rSTART TRANSACTION ISOLATION LEVEL SERIALIZABLE",
            "END WORK",
            "ABORT",
            "PREPARE /* 2PC */ TRANSACTION 'example'",
            "COMMIT AND CHAIN; -- done",
            "ROLLBACK TO SAVEPOINT x;",
            "ROLLBACK PREPARED 'example'",
            "; ; -- empty",
        ] {
            assert!(
                !needs_transaction(&Command::GridQuery(sql.into()), &mut notices),
                "{sql}"
            );
        }
        for sql in [
            "SELECT 'COMMIT'",
            "DO $$ BEGIN NULL; END; $$",
            "SAVEPOINT x",
            "PREPARE change AS INSERT INTO t VALUES (1)",
            "UPDATE t SET n = 2; DELETE FROM t",
        ] {
            assert!(
                needs_transaction(&Command::GridScript(sql.into()), &mut notices),
                "{sql}"
            );
        }
        for command in [
            Command::TableData("SELECT 1".into()),
            Command::Ping,
            Command::CheckTransaction,
            Command::LoadCatalog,
        ] {
            assert!(!needs_transaction(&command, &mut notices));
        }
        assert!(notices.is_empty());
        let command = Command::GridScript("COMMIT; /* next */ INSERT INTO t VALUES(1)".into());
        assert!(!needs_transaction(&command, &mut notices));
        assert!(notices.contains("BEGIN"));
    }

    #[test]
    fn preserves_empty_sets_nulls_and_duplicate_column_names() {
        let mut results = Results::default();
        results.columns(["empty"].into_iter());
        results.columns(["x", "x", "ü"].into_iter());
        results
            .row([Ok(None), Ok(Some("")), Ok(Some("NULL"))].into_iter())
            .unwrap();
        assert_eq!(results.result.sets[0].columns, ["empty"]);
        assert!(results.result.sets[0].rows.is_empty());
        assert_eq!(results.result.sets[1].columns, ["x", "x", "ü"]);
        assert_eq!(
            results.result.sets[1].rows[0],
            [None, Some(String::new()), Some("NULL".into())]
        );
    }

    #[test]
    fn global_limit_retains_only_complete_rows() {
        let mut results = Results::default();
        results.columns(["n"].into_iter());
        for _ in 0..MAX_ROWS {
            results.row([Ok(Some("1"))].into_iter()).unwrap();
        }
        assert!(!results.result.truncated);
        results.columns(["m"].into_iter());
        results.row([Ok(Some("2"))].into_iter()).unwrap();
        assert!(results.result.truncated);
        assert!(results.result.sets[1].rows.is_empty());

        let mut results = Results::default();
        results.columns(["n"].into_iter());
        results.bytes = MAX_BYTES - size_of::<Option<String>>();
        results.row([Ok(Some("3"))].into_iter()).unwrap();
        assert!(results.result.truncated);
        assert!(results.result.sets[0].rows.is_empty());
    }
}

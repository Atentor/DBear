use database::{MAX_ROWS, QueryResult, ResultSet};
use futures_util::TryStreamExt;
use sqlparser::{
    ast::{Query, Statement},
    dialect::PostgreSqlDialect,
    parser::Parser,
    tokenizer::Tokenizer,
};
use std::time::Instant;
use tokio_postgres::{Client, Error, SimpleQueryMessage};

const MAX_SETS: usize = 100;
const MAX_BYTES: usize = 16 * 1024 * 1024;

pub(super) fn single_query(sql: &str) -> Option<Box<Query>> {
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
        (Some(Statement::Query(query)), None) => Some(query),
        _ => None,
    }
}

/// Shared across the whole script. A large cell is never silently cut in half.
#[derive(Default)]
struct Results {
    result: QueryResult,
    bytes: usize,
    rows: usize,
}

impl Results {
    fn reserve(&mut self, bytes: usize) -> bool {
        if bytes > MAX_BYTES - self.bytes {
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
        if self.rows == MAX_ROWS {
            self.result.truncated = true;
            return Ok(());
        }
        if !self.reserve(cells.len() * size_of::<Option<String>>()) {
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

pub(super) async fn run(client: &Client, sql: &str) -> Result<QueryResult, Error> {
    let start = Instant::now();
    let stream = client.simple_query_raw(sql).await?;
    tokio::pin!(stream);
    let mut results = Results::default();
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
    results.result.elapsed = start.elapsed();
    Ok(results.result)
}

#[cfg(test)]
mod tests {
    use super::*;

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

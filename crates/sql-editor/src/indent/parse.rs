//! Extra check for complete SQL. Keep the user's spelling, comments and
//! dialect extensions: the AST is never used to regenerate the document.
use crate::sql::{self, Kind};
use database::Engine;
use sqlparser::{
    ast::Statement,
    dialect::{Dialect, MsSqlDialect, MySqlDialect, OracleDialect, PostgreSqlDialect},
    parser::Parser,
    tokenizer::{Token, Tokenizer},
};

fn tree(dialect: &dyn Dialect, text: &str) -> Option<Vec<Statement>> {
    let tokens = Tokenizer::new(dialect, text).tokenize().ok()?;
    // Bound both parser recursion and long left-associative expression trees.
    if tokens
        .iter()
        .filter(|t| !matches!(t, Token::Whitespace(_)))
        .count()
        > 1024
    {
        return None;
    }
    Parser::new(dialect)
        .with_recursion_limit(12)
        .with_tokens(tokens)
        .parse_statements()
        .ok()
}

pub(super) fn consistent(engine: Engine, before: &str, after: &str) -> bool {
    // Larger inputs, procedural code, dialect extensions and unfinished
    // commands still go through the dialect-specific token checks.
    if before == after || before.len().max(after.len()) > 64 * 1024 {
        return true;
    }
    let Some((Kind::Word, first)) =
        sql::tokens(engine, before).find(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment))
    else {
        return true;
    };
    if ![
        "select", "with", "update", "delete", "insert", "merge", "values",
    ]
    .iter()
    .any(|s| first.eq_ignore_ascii_case(s))
    {
        return true;
    }
    let dialect: &dyn Dialect = match engine {
        Engine::PostgreSql => &PostgreSqlDialect {},
        Engine::Oracle => &OracleDialect {},
        Engine::MySql => &MySqlDialect {},
        Engine::SqlServer => &MsSqlDialect {},
    };
    let Some(original) = tree(dialect, before) else {
        return true;
    };
    tree(dialect, after).is_some_and(|formatted| original == formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_different_or_unparseable_results_for_recognized_queries() {
        let sql = "WITH x AS (SELECT id FROM t) SELECT id FROM x WHERE id > 0";
        for engine in Engine::ALL {
            assert!(consistent(engine, sql, &sql.replace(" FROM", "\n  FROM")));
            assert!(!consistent(engine, sql, &sql.replace('>', "<")));
            assert!(!consistent(engine, sql, "SELECT ("));
        }
    }
}

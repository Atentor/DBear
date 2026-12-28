use sqlparser::{
    ast::Statement,
    dialect::{Dialect, PostgreSqlDialect},
    parser::Parser,
    tokenizer::{Token, Tokenizer, Whitespace},
};

pub(super) fn ident(name: &str) -> Result<String, String> {
    if name.trim().is_empty() || name.contains('\0') {
        return Err("Informe um nome válido.".into());
    }
    if name.len() > 63 {
        return Err("O nome deve ter até 63 bytes em UTF-8.".into());
    }
    Ok(format!("\"{}\"", name.replace('"', "\"\"")))
}

pub(super) fn qualified(schema: &str, name: &str) -> Result<String, String> {
    Ok(format!("{}.{}", ident(schema)?, ident(name)?))
}

pub(super) fn literal(text: &str) -> String {
    format!("E'{}'", text.replace('\\', "\\\\").replace('\'', "''"))
}

// Structured fields never accept scripts. Keep the original spelling of
// user expressions instead of round-tripping PostgreSQL syntax through the AST.
fn tokens(dialect: &dyn Dialect, text: &str) -> Result<Vec<Token>, String> {
    if text.is_empty() || text.contains('\0') || text.len() > 65_536 {
        return Err("Informe uma expressão válida de até 64 KiB.".into());
    }
    let tokens = Tokenizer::new(dialect, text)
        .tokenize()
        .map_err(|_| "Confira as aspas e os parênteses.")?;
    if tokens.len() > 2048 {
        return Err("Expressão extensa demais para o formulário.".into());
    }
    if tokens.iter().any(|t| {
        matches!(
            t,
            Token::SemiColon
                | Token::Whitespace(
                    Whitespace::SingleLineComment { .. } | Whitespace::MultiLineComment(_)
                )
        )
    }) {
        return Err("Use uma expressão sem comentários ou comandos adicionais.".into());
    }
    Ok(tokens)
}
pub(super) fn expression(text: &str) -> Result<String, String> {
    expression_for(&PostgreSqlDialect {}, text)
}
pub(super) fn expression_for(dialect: &dyn Dialect, text: &str) -> Result<String, String> {
    let text = text.trim();
    let mut parser = Parser::new(dialect)
        .with_recursion_limit(20)
        .with_tokens(tokens(dialect, text)?);
    parser
        .parse_expr()
        .map_err(|_| "Confira a expressão SQL.")?;
    if parser.peek_token().token != Token::EOF {
        return Err("Informe uma única expressão SQL.".into());
    }
    Ok(text.to_owned())
}
pub(super) fn view_query(text: &str) -> Result<String, String> {
    view_query_for(&PostgreSqlDialect {}, text)
}
pub(super) fn view_query_for(dialect: &dyn Dialect, text: &str) -> Result<String, String> {
    let text = text.trim().strip_suffix(';').unwrap_or(text.trim()).trim();
    let statements = Parser::new(dialect)
        .with_recursion_limit(20)
        .with_tokens(tokens(dialect, text)?)
        .parse_statements()
        .map_err(|_| "Confira a consulta da view.")?;
    if !matches!(statements.as_slice(), [Statement::Query(_)]) {
        return Err("Informe uma consulta SELECT para a view.".into());
    }
    Ok(text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_names_and_user_sql_have_different_rules() {
        assert_eq!(
            qualified("a.b", "usu\"ários").unwrap(),
            r#""a.b"."usu""ários""#
        );
        assert!(ident(&"é".repeat(32)).is_err());
        assert_eq!(literal("d'água"), "E'd''água'");
        assert!(expression("     ").is_err());
        for invalid in [
            "a); DROP TABLE t; --",
            "a, b",
            "now() --",
            "1) OR (true",
            "1 FROM t",
        ] {
            assert!(expression(invalid).is_err(), "{invalid}");
        }
        assert_eq!(expression("  now()  ").unwrap(), "now()");
        assert!(expression("char_length(nome) > 1 AND ativo").is_ok());
        assert!(view_query("SELECT ';' AS texto;").is_ok());
        assert!(view_query("SELECT 1; SELECT 2").is_err());
        assert!(view_query("DELETE FROM pedidos").is_err());
    }
}

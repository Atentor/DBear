//! DDL from sys.sql_modules is a CREATE, ALTER or CREATE OR ALTER. The server
//! keeps an old header after sp_rename. Always address the current object_id
//! by its actual schema and name, never by evaluating the stored header.
use super::*;
use mssql_sql::Kind as Token;

const INVALID: &str = "O módulo mudou ou está indisponível. Reabra o objeto no Explorador.";
fn module_kind(code: &str) -> Result<&'static str, String> {
    match code.trim(){
        "V"=>Ok("VIEW"),"FN"|"TF"|"IF"=>Ok("FUNCTION"),"P"=>Ok("PROCEDURE"),"TR"=>Ok("TRIGGER"),
        _=>Err("DDL indisponível para este tipo de módulo. Confira a definição e a permissão VIEW DEFINITION.".into())
    }
}

/// SQL Server keeps the creation name in sys.sql_modules after sp_rename,
/// and stores the last ALTER verb. Emit a CREATE for the current identity
/// with the settings used to parse that module, including in a multi-row export.
pub fn module_ddl(set: &mut database::ResultSet) -> Result<(), String> {
    if set.columns
        != [
            "DDL",
            "DBEAR_SCHEMA",
            "DBEAR_NAME",
            "DBEAR_TYPE",
            "ANSI_NULLS",
            "QUOTED_IDENTIFIER",
        ]
    {
        return Ok(());
    }
    let mut output = Vec::with_capacity(set.rows.len());
    for row in &set.rows {
        let [
            Some(text),
            Some(schema),
            Some(name),
            Some(code),
            Some(ansi),
            Some(quoted),
        ] = row.as_slice()
        else {
            return Err(
                "Definição ausente ou protegida. Confira a permissão VIEW DEFINITION.".into(),
            );
        };
        let flag = |v: &str| match v {
            "1" => Ok("ON"),
            "0" => Ok("OFF"),
            _ => Err(INVALID),
        };
        let target = format!("{}.{}", quote_ident(schema), quote_ident(name));
        let (sql, _) = editable(text, module_kind(code)?, &target)?;
        output.push(vec![Some(format!(
            "SET ANSI_NULLS {}\nGO\nSET QUOTED_IDENTIFIER {}\nGO\nCREATE {}\nGO",
            flag(ansi)?,
            flag(quoted)?,
            sql.strip_prefix("ALTER ").ok_or(INVALID)?
        ))]);
    }
    *set = database::ResultSet {
        columns: vec!["DDL".into()],
        rows: output,
        ..Default::default()
    };
    Ok(())
}
fn editable(text: &str, kind: &str, target: &str) -> Result<(String, String), String> {
    let mut tokens = mssql_sql::tokens(text)
        .scan(0, |pos, (k, t)| {
            *pos += t.len();
            Some((k, t, *pos))
        })
        .filter(|(k, _, _)| !matches!(k, Token::Space | Token::Comment))
        .peekable();
    let (_, verb, _) = tokens.next().ok_or(INVALID)?;
    if verb.eq_ignore_ascii_case("CREATE") {
        if tokens
            .peek()
            .is_some_and(|(_, s, _)| s.eq_ignore_ascii_case("OR"))
        {
            tokens.next();
            if !tokens
                .next()
                .is_some_and(|(_, s, _)| s.eq_ignore_ascii_case("ALTER"))
            {
                return Err(INVALID.into());
            }
        }
    } else if !verb.eq_ignore_ascii_case("ALTER") {
        return Err(INVALID.into());
    }
    let (_, keyword, _) = tokens.next().ok_or(INVALID)?;
    if !(keyword.eq_ignore_ascii_case(kind)
        || kind == "PROCEDURE" && keyword.eq_ignore_ascii_case("PROC"))
    {
        return Err(INVALID.into());
    }
    let mut end = 0;
    for i in 0..2 {
        if i == 1 {
            if !tokens.peek().is_some_and(|(_, s, _)| *s == ".") {
                break;
            }
            tokens.next();
        }
        let (ty, _, pos) = tokens.next().ok_or(INVALID)?;
        if !matches!(ty, Token::Word | Token::Identifier) {
            return Err(INVALID.into());
        }
        end = pos;
    }
    if tokens.peek().is_none_or(|(_, s, _)| *s == ".") {
        return Err(INVALID.into());
    }
    let prefix = format!("ALTER {kind} {target}");
    // Keep comments from the stored header as part of the editable source.
    let mut body = format!("{prefix}\n");
    for (k, token) in mssql_sql::tokens(&text[..end]) {
        if k == Token::Comment {
            body.push_str(token);
            body.push('\n');
        }
    }
    body.push_str(text[end..].trim_start());
    Ok((body, prefix))
}

async fn definition(
    conn: &mut Client,
    schema: &str,
    query: &str,
) -> Result<(u32, String, String), String> {
    let oid = query
        .strip_prefix("/*dbear:edit-mssql*/ ")
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or(INVALID)?;
    let sql=format!("SELECT o.name,CONVERT(nvarchar(2),o.type),m.definition,
        CASE WHEN m.uses_quoted_identifier=SESSIONPROPERTY('QUOTED_IDENTIFIER') AND m.uses_ansi_nulls=SESSIONPROPERTY('ANSI_NULLS') THEN 1 ELSE 0 END
        FROM sys.objects o JOIN sys.sql_modules m ON m.object_id=o.object_id
        WHERE o.schema_id=SCHEMA_ID({}) AND o.object_id={oid} AND o.is_ms_shipped=0",literal(schema));
    let result = rows(conn, &sql).await?;
    let row = result.rows.first().ok_or(INVALID)?;
    let kind = module_kind(cell(row, 1))?;
    let ddl = row
        .get(2)
        .and_then(Option::as_deref)
        .ok_or("Definição protegida ou sem permissão VIEW DEFINITION.")?;
    if cell(row, 3) != "1" {
        return Err("As opções ANSI_NULLS ou QUOTED_IDENTIFIER diferem das opções gravadas no módulo. Abra o DDL no editor SQL.".into());
    }
    let target = format!("{}.{}", quote_ident(schema), quote_ident(cell(row, 0)));
    let (text, prefix) = editable(ddl, kind, &target)?;
    Ok((oid, text, prefix))
}

pub(crate) async fn edit_definition(
    conn: &mut Client,
    schema: &str,
    query: &str,
) -> Result<(u32, String), String> {
    definition(conn, schema, query)
        .await
        .map(|(id, text, _)| (id, text))
}

fn validate(sql: &str, prefix: &str) -> Result<(), String> {
    let body = sql
        .strip_prefix(prefix)
        .filter(|s| s.starts_with(char::is_whitespace))
        .ok_or("Mantenha o cabeçalho ALTER com o nome e o esquema do objeto.")?;
    let mut tokens = mssql_sql::tokens(body)
        .filter(|(k, _)| !matches!(k, Token::Space | Token::Comment))
        .peekable();
    if tokens.peek().is_none_or(|(_, s)| matches!(*s, "." | ";"))
        || sql.contains('\0')
        || mssql_sql::checked_statements(sql)? != [sql.trim()]
    {
        return Err("Aplique somente o módulo selecionado, em um lote sem GO.".into());
    }
    let mut signature = true;
    while let Some((kind, part)) = tokens.next() {
        if kind == Token::Word {
            if part.eq_ignore_ascii_case("AS") {
                signature = false;
            }
            if signature && part.eq_ignore_ascii_case("ENCRYPTION") {
                return Err("WITH ENCRYPTION impede a releitura do módulo. Revise a definição no editor SQL.".into());
            }
        }
        if prefix.starts_with("ALTER VIEW ") && part == ";" && tokens.peek().is_some() {
            return Err("Aplique somente a definição da view.".into());
        }
    }
    Ok(())
}

pub(crate) async fn replace_definition(
    conn: &mut Client,
    schema: &str,
    query: &str,
    original: &str,
    oid: u32,
    sql: &str,
) -> Result<String, String> {
    let (current, text, prefix) = definition(conn, schema, query).await?;
    if current != oid || text != original {
        return Err("A definição mudou no servidor. Recarregue o objeto antes de aplicar.".into());
    }
    validate(sql, &prefix)?;
    // ALTER VIEW drops its indexes. ALTER TRIGGER enables a disabled trigger.
    // ALTER of a signed module invalidates its signature. Those operations
    // require a deliberate script including the corresponding follow-up DDL.
    let protected = format!(
        "SELECT 1 WHERE
        EXISTS (SELECT 1 FROM sys.indexes WHERE object_id={oid} AND index_id>0)
        OR EXISTS (SELECT 1 FROM sys.triggers WHERE object_id={oid} AND is_disabled=1)
        OR EXISTS (SELECT 1 FROM sys.crypt_properties WHERE class=1 AND major_id={oid})"
    );
    if !rows(conn, &protected).await?.rows.is_empty() {
        return Err("Use o editor SQL para revisar a alteração de uma view indexada, trigger desabilitada ou módulo assinado. O ALTER pode mudar esses recursos.".into());
    }
    rows(conn, sql).await?;
    edit_definition(conn, schema, query)
        .await
        .map(|(_, text)| text)
        .map_err(|e| format!("Módulo alterado, mas não foi possível recarregá-lo. {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sql_server_recreates_the_live_module_instead_of_the_old_name() {
        let mut set = database::ResultSet {
            columns: [
                "DDL",
                "DBEAR_SCHEMA",
                "DBEAR_NAME",
                "DBEAR_TYPE",
                "ANSI_NULLS",
                "QUOTED_IDENTIFIER",
            ]
            .map(String::from)
            .to_vec(),
            rows: vec![
                [
                    "ALTER PROCEDURE old.x AS SELECT 1",
                    "d]bo",
                    "p'1",
                    "P",
                    "1",
                    "0",
                ]
                .map(|s| Some(s.into()))
                .to_vec(),
            ],
            ..Default::default()
        };
        module_ddl(&mut set).unwrap();
        assert_eq!(set.columns, ["DDL"]);
        assert_eq!(
            set.rows[0][0].as_deref(),
            Some(
                "SET ANSI_NULLS ON\nGO\nSET QUOTED_IDENTIFIER OFF\nGO\nCREATE PROCEDURE [d]]bo].[p'1]\nAS SELECT 1\nGO"
            )
        );
        for sql in [
            "ALTER PROCEDURE [p] WITH ENCRYPTION AS SELECT 1",
            "ALTER PROCEDURE [p] ;2 AS SELECT 2",
        ] {
            assert!(validate(sql, "ALTER PROCEDURE [p]").is_err());
        }
    }
    #[test]
    fn qualify_the_live_name_and_reject_retargeting_or_go() {
        let (sql, prefix) = editable(
            "/* header */ CREATE OR ALTER PROC [old].\"old\" @v int AS SELECT @v;",
            "PROCEDURE",
            "[dbo].[p]]1]",
        )
        .unwrap();
        assert_eq!(
            sql,
            "ALTER PROCEDURE [dbo].[p]]1]\n/* header */\n@v int AS SELECT @v;"
        );
        validate(&sql, &prefix).unwrap();
        for bad in [
            "ALTER PROCEDURE [dbo].[other] AS SELECT 1",
            "ALTER PROCEDURE [dbo].[p]]1] /*x*/ .[redirect] AS SELECT 1",
            "ALTER PROCEDURE [dbo].[p]]1] AS SELECT 1\nGO\nSELECT 2",
        ] {
            assert!(validate(bad, &prefix).is_err());
        }
        assert!(
            validate(
                "ALTER VIEW [s].[v] AS SELECT 1; DROP TABLE t",
                "ALTER VIEW [s].[v]"
            )
            .is_err()
        );
    }
}

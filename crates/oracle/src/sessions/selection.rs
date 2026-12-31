//! Explain one user-selected SELECT in the monitor's private PLAN_TABLE.
//! Never use this path for SQL taken from another session.
use crate::{Result, dictionary::Dictionary};
use database::{
    Event,
    oracle_sql::{Kind, checked_statements, tokens},
};

fn select_statement(input: &str) -> Result<&str> {
    const INVALID: &str = "Selecione um único SELECT Oracle sem parâmetros ou bloqueio.";
    let statements = checked_statements(input)?;
    let &[sql] = statements.as_slice() else {
        return Err(INVALID.into());
    };
    let mut parts = tokens(sql).filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment));
    if input.contains('\0')
        || !parts.next().is_some_and(|(k, w)| {
            k == Kind::Word && (w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("WITH"))
        })
    {
        return Err(INVALID.into());
    }
    for (kind, word) in parts {
        if kind == Kind::Parameter
            || word == ";"
            || (kind == Kind::Word
                && matches!(
                    word.to_ascii_uppercase().as_str(),
                    "FUNCTION"
                        | "PROCEDURE"
                        | "UPDATE"
                        | "INSERT"
                        | "MERGE"
                        | "DELETE"
                        | "INTO"
                        | "BEGIN"
                        | "EXECUTE"
                ))
        {
            return Err(INVALID.into());
        }
    }
    Ok(sql)
}

pub(crate) fn estimate(db: Dictionary<'_>, input: &str, measure: bool) -> Result<Event> {
    if measure {
        return Err(
            "Para ver estatísticas de execução Oracle, consulte um cursor existente.".into(),
        );
    }
    let sql = select_statement(input)?;
    let exec = |statement: &str| -> Result<()> {
        match db {
            Dictionary::Native(conn) => {
                conn.execute(statement, &[])?;
            }
            Dictionary::Oci(conn) => {
                conn.execute(statement, &[])?;
            }
        }
        Ok(())
    };
    let id: String = db
        .query(
            "SELECT SUBSTR(RAWTOHEX(SYS_GUID()),1,28) FROM sys.dual",
            &[],
        )?
        .next()
        .ok_or("Não foi possível identificar a captura.")??
        .get(0)?;
    if id.len() != 28 || !id.bytes().all(|v| v.is_ascii_hexdigit()) {
        return Err("Identificador do plano inválido.".into());
    }
    let result = (|| {
        exec(&format!(
            "EXPLAIN PLAN SET STATEMENT_ID = '{id}' FOR\n{sql}"
        ))?;
        let rows = db.query("SELECT plan_table_output FROM TABLE(SYS.DBMS_XPLAN.DISPLAY('PLAN_TABLE',:1,'TYPICAL +PREDICATE +ALIAS'))", &[&id])?;
        rows.map(|row| Ok(row?.get::<Option<String>>(0)?.unwrap_or_default()))
            .collect::<Result<Vec<String>>>()
    })();
    exec("ROLLBACK")?;
    result.map(Event::SessionPlan)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_scripts_binds_plsql_and_writes() {
        assert!(select_statement("WITH x AS (SELECT q'[;]' a FROM dual) SELECT * FROM x;").is_ok());
        for sql in [
            "select :n from dual",
            "select 1 from dual; delete from a",
            "select * from a for update",
            "with x as (select * from a) delete from b",
            "begin null; end;",
            "update a set x=1",
        ] {
            assert!(select_statement(sql).is_err(), "{sql}");
        }
    }
}

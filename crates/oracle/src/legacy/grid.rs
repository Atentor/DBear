//! Keep OCI binds typed even when NLS_NUMERIC_CHARACTERS or NLS_DATE_FORMAT
//! differ from the user's display settings. Grid safety checks live in grid/save.
use super::{Operation, Result, values};
use crate::{
    dictionary::Dictionary,
    grid::{
        self,
        save::{CONFLICT, Writer},
    },
};
use database::{Engine, GridBatch, GridColumn, GridSaved, GridTarget, ResultSet};
use oracle::{
    Connection,
    sql_type::{OracleType, Timestamp, ToSql},
};

/// Only undo the exact pagination emitted by the explorer. Never infer
/// editability from an inner table of an arbitrary user-supplied query.
fn projection(sql: &str) -> &str {
    if let Some(rest) = sql.strip_prefix("SELECT * FROM (\n")
        && let Some((base, limit)) = rest.rsplit_once("\n) WHERE ROWNUM <= ")
        && let Ok(limit) = limit.parse()
        && Engine::Oracle.page_sql_for(base, limit, 0, true) == sql
    {
        return base;
    }
    if let Some((_, rest)) = sql.split_once(" FROM (\nSELECT d.*, ROWNUM ")
        && let Some((_, rest)) = rest.split_once(" FROM (\n")
        && let Some((base, tail)) = rest.rsplit_once("\n) d WHERE ROWNUM <= ")
        && let Some((end, tail)) = tail.split_once("\n) WHERE ")
        && let Some((_, tail)) = tail.split_once(" > ")
        && let Some((offset, _)) = tail.split_once(" ORDER BY ")
        && let (Ok(end), Ok(offset)) = (end.parse::<usize>(), offset.parse::<usize>())
        && let Some(limit) = end.checked_sub(offset)
        && Engine::Oracle.page_sql_for(base, limit, offset, true) == sql
    {
        return base;
    }
    sql
}

pub(super) fn identify(
    conn: &Connection,
    sql: &str,
    set: &mut ResultSet,
) -> std::result::Result<GridTarget, String> {
    grid::identify_in(Dictionary::Oci(conn), projection(sql), set)
}
pub(super) fn apply(conn: &Connection, batch: GridBatch, op: &Operation) -> Result<GridSaved> {
    grid::save::save_batch(conn, batch, op)
}

// OCI 0.6 validates text-bound NUMBER values through a u64 scanner. Avoid
// overflowing it or rounding through f64. Bind a normalized decimal string
// and supply the numeric characters explicitly, including in key predicates.
fn decimal(text: &str) -> Result<String> {
    const INVALID: &str = "Número Oracle inválido. Use ponto como separador decimal.";
    if text.len() > 180 || !text.is_ascii() {
        return Err(INVALID.into());
    }
    let normalized = text
        .parse::<oracledb::OracleNumber>()
        .map_err(|_| INVALID)?
        .to_string();
    let digits = normalized
        .chars()
        .filter(|ch| ch.is_ascii_digit())
        .collect::<String>();
    if digits.trim_matches('0').len() > 38 {
        return Err(INVALID.into());
    }
    Ok(normalized)
}

type Param = Box<dyn ToSql>;
fn args(params: &[Param]) -> Vec<&dyn ToSql> {
    params.iter().map(|p| p.as_ref()).collect()
}

impl Writer for Connection {
    type Bind = Param;
    fn placeholder(column: &GridColumn, index: usize) -> String {
        match column.data_type.split('(').next().unwrap() {
            "NUMBER" | "FLOAT" => {
                format!("TO_NUMBER(REPLACE(:{index},'.',SUBSTR(TO_CHAR(0.5,'FM0D0'),2,1)))")
            }
            _ => format!(":{index}"),
        }
    }
    fn dictionary(&self) -> Dictionary<'_> {
        Dictionary::Oci(self)
    }
    fn transaction_open(&self) -> Result<bool> {
        super::transaction_open(self)
    }
    fn execute_sql(&self, sql: &str) -> Result<()> {
        self.execute(sql, &[])?;
        Ok(())
    }
    fn commit_batch(&self) -> Result<()> {
        Ok(self.commit()?)
    }
    fn rollback_batch(&self) -> Result<()> {
        Ok(self.rollback()?)
    }
    fn bind(column: &GridColumn, text: Option<&str>) -> Result<Param> {
        let Some(text) = text else {
            return Ok(Box::new(None::<String>));
        };
        let kind = column.data_type.split('(').next().unwrap();
        Ok(match kind {
            "NUMBER" | "FLOAT" => Box::new(decimal(text)?),
            "DATE"
            | "TIMESTAMP"
            | "TIMESTAMP WITH TIME ZONE"
            | "TIMESTAMP WITH LOCAL TIME ZONE" => {
                if !text.is_ascii()
                    || text.len() > 48
                    || text
                        .split(|c: char| !c.is_ascii_digit())
                        .any(|n| n.len() > 9)
                {
                    return Err("Data inválida.".into());
                }
                let value = text.strip_suffix('Z').map(|s| format!("{s} +00:00"));
                Box::new(
                    value
                        .as_deref()
                        .unwrap_or(text)
                        .parse::<Timestamp>()
                        .map_err(|_| "Data inválida. Use AAAA-MM-DD ou AAAA-MM-DD HH:MM:SS.")?,
                )
            }
            "BINARY_FLOAT" => Box::new(text.parse::<f32>().map_err(|_| "Número inválido.")?),
            "BINARY_DOUBLE" => Box::new(text.parse::<f64>().map_err(|_| "Número inválido.")?),
            "RAW" | "BLOB" => {
                if !text.is_ascii() || !text.len().is_multiple_of(2) {
                    return Err("Use um valor hexadecimal.".into());
                }
                Box::new(
                    (0..text.len())
                        .step_by(2)
                        .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
                        .collect::<std::result::Result<Vec<_>, _>>()
                        .map_err(|_| "Valor hexadecimal inválido.")?,
                )
            }
            "CHAR" | "VARCHAR2" | "NCHAR" | "NVARCHAR2" | "CLOB" | "NCLOB" => {
                Box::new(text.to_owned())
            }
            _ => {
                return Err(
                    format!("A edição de {} requer um comando SQL.", column.data_type).into(),
                );
            }
        })
    }
    fn lock_row(&self, sql: &str, params: &[Param]) -> Result<(String, Vec<Option<String>>)> {
        let mut stmt = self.statement(sql).lob_locator().build()?;
        let mut rows = stmt.query(&args(params))?;
        let row = rows.next().transpose()?.ok_or(CONFLICT)?;
        let id = row.get(0)?;
        if rows.next().transpose()?.is_some() {
            return Err(CONFLICT.into());
        }
        Ok((id, values::row(&row)?))
    }
    fn delete(&self, sql: &str, rowid: &str) -> Result<bool> {
        Ok(self.execute(sql, &[&rowid])?.row_count()? == 1)
    }
    fn update(&self, sql: &str, mut params: Vec<Param>, rowid: Option<String>) -> Result<String> {
        if let Some(id) = rowid {
            params.push(Box::new(id));
        }
        params.push(Box::new(OracleType::Varchar2(128)));
        let result = self.execute(sql, &args(&params))?;
        if result.row_count()? != 1 {
            return Err(CONFLICT.into());
        }
        result
            .returned_values::<_, String>(params.len())?
            .pop()
            .ok_or_else(|| CONFLICT.into())
    }
    fn read(&self, sql: &str, rowid: &str) -> Result<Vec<Option<String>>> {
        let row = self
            .statement(sql)
            .lob_locator()
            .build()?
            .query_row(&[&rowid])?;
        values::row(&row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_values_do_not_pass_through_machine_integers() {
        assert_eq!(
            decimal("12345678901234567890.25").unwrap(),
            "12345678901234567890.25"
        );
        assert_eq!(decimal("-0.00000025").unwrap(), "-0.00000025");
        assert_eq!(decimal("0").unwrap(), "0");
        assert!(decimal("1,2").is_err());
        assert!(decimal("99999999999999999999999999999999999999999999999999").is_err());
    }
    #[test]
    fn only_exact_legacy_pages_are_transparent_to_edit_detection() {
        let base = "SELECT \"DBEAR_ROW_0\", \"A\nFROM B\"\nFROM \"OWNER\".\"ITEM\"\nORDER BY \"DBEAR_ROW_0\"";
        for offset in [0, 100, 999] {
            let page = Engine::Oracle.page_sql_for(base, 100, offset, true);
            assert_eq!(projection(&page), base);
            assert!(!page.contains("FETCH NEXT"));
            if offset > 0 {
                assert!(page.contains("ROWNUM DBEAR_ROW_1"));
                assert!(page.starts_with("SELECT \"DBEAR_ROW_0\", \"A\nFROM B\" FROM ("));
            }
            let bad = page.replacen("SELECT ", "SELECT 1, ", 1);
            assert_eq!(projection(&bad), bad);
        }
    }
}

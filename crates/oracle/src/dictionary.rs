//! Dictionary queries use the same strongly typed row decoding for both transports.
//! No conversion of keys, numeric IDs or timestamps via session NLS settings.
use crate::Result;
use oracle::sql_type::{FromSql, OracleType, ToSql};
use oracledb::{FromDbValue, ToDbValue};

#[derive(Clone, Copy)]
pub(crate) enum Dictionary<'a> {
    Native(&'a oracledb::Connection),
    Oci(&'a oracle::Connection),
}

pub(crate) enum Row {
    Native(oracledb::Row),
    Oci(oracle::Row),
}

impl Row {
    pub(crate) fn get<'a, T: FromDbValue<'a> + FromSql>(&'a self, index: usize) -> Result<T> {
        match self {
            Self::Native(row) => Ok(row.get(index)?),
            Self::Oci(row) => Ok(row.get(index)?),
        }
    }
}

impl Dictionary<'_> {
    pub(crate) fn unit_text(self, owner: &str, name: &str, kind: &str) -> Result<String> {
        let key = &[owner, name, kind];
        let title = format!("{owner}.{name}");
        let mut text = String::new();
        let rows = self.query(
            "SELECT line,text FROM sys.all_source WHERE owner=:1 AND name=:2 AND type=:3 ORDER BY line",
            key,
        )?;
        for (i, row) in rows.enumerate() {
            let row = row?;
            let number = row.get::<u32>(0)? as usize;
            let line = row.get::<Option<String>>(1)?.unwrap_or_default();
            let line = line.trim_end_matches(['\r', '\n']);
            if number != i + 1 || line.contains('\n') {
                return Err(format!(
                    "Numeração inconsistente em ALL_SOURCE para {title}, linha {number}."
                )
                .into());
            }
            text.push_str(line);
            text.push('\n');
            if text.len() > 8 * 1024 * 1024 {
                return Err("O código da rotina excede 8 MiB.".into());
            }
        }
        if text.is_empty()
            || text
                .lines()
                .next()
                .is_some_and(|line| line.trim_end().to_ascii_lowercase().ends_with(" wrapped"))
        {
            return Err(format!("Código de {title} protegido ou indisponível.").into());
        }
        Ok(text)
    }

    pub(crate) fn major(self) -> Result<i32> {
        match self {
            Self::Native(conn) => Ok(conn.version()?.0 as i32),
            Self::Oci(conn) => Ok(conn.server_version()?.0.major()),
        }
    }
    pub(crate) fn query(
        self,
        sql: &str,
        params: &[&str],
    ) -> Result<Box<dyn Iterator<Item = Result<Row>>>> {
        self.query_rows(sql, params, None)
    }

    pub(crate) fn query_rows(
        self,
        sql: &str,
        params: &[&str],
        catalog_batch: Option<u32>,
    ) -> Result<Box<dyn Iterator<Item = Result<Row>>>> {
        match self {
            Self::Native(conn) => {
                let args = params
                    .iter()
                    .map(|p| p as &dyn ToDbValue)
                    .collect::<Vec<_>>();
                let rows = if let Some(batch) = catalog_batch {
                    conn.statement(sql)?
                        .fetch_array_size(batch)
                        .prefetch_rows(batch)
                        .build()?
                        .query(&args)?
                } else {
                    conn.query(sql, &args)?
                };
                Ok(Box::new(rows.map(|r| Ok(Row::Native(r?)))))
            }
            Self::Oci(conn) => {
                let rows = if let Some(batch) = catalog_batch {
                    // rust-oracle defaults to NVARCHAR2. Matching the dictionary's
                    // VARCHAR2 columns avoids charset conversions on indexed names.
                    let varchar = OracleType::Varchar2(if params.iter().any(|p| p.len() > 128) {
                        4000
                    } else {
                        128
                    });
                    let values = params.iter().map(|p| (p, &varchar)).collect::<Vec<_>>();
                    let args = values.iter().map(|v| v as &dyn ToSql).collect::<Vec<_>>();
                    conn.statement(sql)
                        .fetch_array_size(batch)
                        .prefetch_rows(batch)
                        .build()?
                        .into_result_set(&args)?
                } else {
                    let args = params.iter().map(|p| p as &dyn ToSql).collect::<Vec<_>>();
                    conn.query(sql, &args)?
                };
                Ok(Box::new(rows.map(|r| Ok(Row::Oci(r?)))))
            }
        }
    }
}

// There are no identity columns before 12c or virtual columns in 10g.
// Keep these fragments identical for catalog display and save-time verification.
pub(crate) fn columns_sql(template: &str, major: i32) -> String {
    scoped_columns_sql(template, major, false)
}

pub(crate) fn scoped_columns_sql(template: &str, major: i32, own: bool) -> String {
    let virtual_col = if major >= 11 {
        "c.virtual_column"
    } else {
        "'NO'"
    };
    let (identity, join) = if major >= 12 && own {
        (
            "i.generation_type",
            "LEFT JOIN sys.user_tab_identity_cols i ON i.table_name = c.table_name AND i.column_name = c.column_name",
        )
    } else if major >= 12 {
        (
            "i.generation_type",
            "LEFT JOIN sys.all_tab_identity_cols i ON i.owner = c.owner AND i.table_name = c.table_name AND i.column_name = c.column_name",
        )
    } else {
        ("CAST(NULL AS VARCHAR2(30))", "")
    };
    template
        .replace("{virtual}", virtual_col)
        .replace("{identity}", identity)
        .replace("{identity_join}", join)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_and_virtual_columns_follow_the_server_version() {
        let sql = "SELECT {virtual}, {identity} FROM sys.all_tab_cols c {identity_join}";
        let old = columns_sql(sql, 10);
        assert!(!old.contains("virtual_column") && !old.contains("identity"));
        let eleven = columns_sql(sql, 11);
        assert!(eleven.contains("virtual_column") && !eleven.contains("identity"));
        assert!(columns_sql(sql, 12).contains("all_tab_identity_cols"));
    }
}

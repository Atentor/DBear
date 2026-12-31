use crate::{ClientConfig, Result, dictionary::Dictionary, legacy};
use database::Profile;
use oracle::sql_type::{FromSql, OracleType, ToSql};
use oracledb::{DB_TYPE_NUMBER, DB_TYPE_VARCHAR, FromDbValue, ToDbValue};
use std::{sync::Arc, time::Duration};

// Protocol blocks order input binds before their outputs on both drivers.
pub(super) enum Db {
    Native(oracledb::Connection),
    Oci(Arc<oracle::Connection>),
}

impl Db {
    pub fn login(profile: &Profile, password: &str) -> Result<Self> {
        let conn = if profile.oracle_legacy {
            let c = legacy::connect(profile, password, false)?;
            c.set_module("DBear - Depuracao")?;
            Self::Oci(Arc::new(c))
        } else {
            let c = ClientConfig::new(profile, password)?.login(false)?;
            c.set_module("DBear - Depuracao")?;
            Self::Native(c)
        };
        conn.timeout(15)?;
        Ok(conn)
    }
    pub fn timeout(&self, seconds: u64) -> Result<()> {
        let limit = Some(Duration::from_secs(seconds));
        match self {
            Self::Native(c) => c.set_call_timeout(limit)?,
            Self::Oci(c) if oracle::Version::client()?.major() >= 18 => {
                c.set_call_timeout(limit)?
            }
            Self::Oci(_) => {}
        }
        Ok(())
    }
    pub fn dictionary(&self) -> Dictionary<'_> {
        match self {
            Self::Native(c) => Dictionary::Native(c),
            Self::Oci(c) => Dictionary::Oci(c),
        }
    }

    pub fn instance(&self) -> Result<String> {
        self.dictionary()
            .query(
                "SELECT SYS_CONTEXT('USERENV','DB_UNIQUE_NAME') || '/' ||
             SYS_CONTEXT('USERENV','INSTANCE') FROM sys.dual",
                &[],
            )?
            .next()
            .ok_or("O Oracle não identificou a instância.")??
            .get(0)
    }

    pub fn call(
        &self,
        sql: &str,
        params: &[Option<&str>],
        out: usize,
    ) -> Result<Vec<Option<String>>> {
        // ODPI sizes VARCHAR2 in characters. On a multibyte client a
        // 32767-character bind exceeds its 32767-byte limit and becomes a CLOB.
        self.execute(
            sql,
            params,
            out,
            &DB_TYPE_VARCHAR,
            &OracleType::Varchar2(4000),
        )
    }

    pub fn call_numbers(
        &self,
        sql: &str,
        params: &[Option<&str>],
        out: usize,
    ) -> Result<Vec<Option<i32>>> {
        self.execute(
            sql,
            params,
            out,
            &DB_TYPE_NUMBER,
            &OracleType::Number(10, 0),
        )
    }

    // The native driver's default OUT VARCHAR2 buffer is 4000 bytes.
    // Only allocate a PL/SQL-sized buffer for invocation and output data.
    pub fn call_text(
        &self,
        sql: &str,
        params: &[Option<&str>],
        out: usize,
    ) -> Result<Vec<Option<String>>> {
        self.execute(
            sql,
            params,
            out,
            &" ".repeat(32767),
            &OracleType::Varchar2(32767),
        )
    }

    fn execute<T>(
        &self,
        sql: &str,
        params: &[Option<&str>],
        out: usize,
        output: &dyn ToDbValue,
        oci_output: &OracleType,
    ) -> Result<Vec<T>>
    where
        T: for<'a> FromDbValue<'a> + FromSql,
    {
        match self {
            Self::Native(c) => {
                let mut args = params
                    .iter()
                    .map(|p| p as &dyn ToDbValue)
                    .collect::<Vec<_>>();
                args.resize(params.len() + out, output);
                let data = c.execute(sql, &args)?.out_bind_data();
                (0..out).map(|i| Ok(data.get(i)?)).collect()
            }
            Self::Oci(c) => {
                let mut args = params.iter().map(|p| p as &dyn ToSql).collect::<Vec<_>>();
                args.resize(params.len() + out, oci_output);
                let data = c.execute(sql, &args)?;
                (1..=out)
                    .map(|i| Ok(data.bind_value(params.len() + i)?))
                    .collect()
            }
        }
    }

    pub fn call_invocation(
        &self,
        sql: &str,
        binds: &[super::invocation::Bind],
        out: usize,
    ) -> Result<Vec<Option<String>>> {
        use super::invocation::Bind;
        match self {
            Self::Native(c) => {
                let mut args: Vec<&dyn ToDbValue> = binds
                    .iter()
                    .map(|b| -> &dyn ToDbValue {
                        match b {
                            Bind::Integer(n) => n,
                            Bind::Float(n) => n,
                            Bind::Double(n) => n,
                            Bind::Timestamp(t) => t,
                            Bind::Text(s) => s,
                        }
                    })
                    .collect();
                let buffer = " ".repeat(32767);
                args.resize(binds.len() + out, &buffer);
                let data = c.execute(sql, &args)?.out_bind_data();
                (0..out).map(|i| Ok(data.get(i)?)).collect()
            }
            Self::Oci(c) => {
                let mut params = Vec::<Box<dyn ToSql + '_>>::with_capacity(binds.len());
                for bind in binds {
                    let param: Box<dyn ToSql + '_> = match bind {
                        Bind::Integer(n) => Box::new(*n),
                        Bind::Float(n) => Box::new((n, &OracleType::BinaryFloat)),
                        Bind::Double(n) => Box::new((n, &OracleType::BinaryDouble)),
                        Bind::Text(s) => Box::new(s.as_str()),
                        Bind::Timestamp(t) => Box::new(oracle::sql_type::Timestamp::new(
                            t.year().into(),
                            t.month().into(),
                            t.day().into(),
                            t.hour().into(),
                            t.minute().into(),
                            t.second().into(),
                            t.nanoseconds(),
                        )?),
                    };
                    params.push(param);
                }
                let mut args: Vec<_> = params.iter().map(|p| p.as_ref()).collect();
                args.resize(binds.len() + out, &OracleType::Varchar2(32767));
                let stmt = c.execute(sql, &args)?;
                (1..=out)
                    .map(|i| Ok(stmt.bind_value(binds.len() + i)?))
                    .collect()
            }
        }
    }

    pub fn rollback(&self) -> Result<()> {
        match self {
            Self::Native(c) => c.rollback()?,
            Self::Oci(c) => c.rollback()?,
        }
        Ok(())
    }

    pub fn cursor_preview(&self, sql: &str) -> Result<database::debug::Output> {
        // Fetch on the target connection after DEBUG_OFF and before rollback.
        // A cursor must never be sent to the controller or fetched by the GUI.
        let mut result = database::debug::Output::default();
        let mut remaining = 1024 * 1024usize;
        let mut append = |row: Vec<Option<String>>| {
            let bytes = row.len() * size_of::<Option<String>>()
                + row.iter().flatten().map(String::len).sum::<usize>();
            if result.rows.len() == 100 || bytes > remaining {
                result.summary="Prévia parcial de SYS_REFCURSOR limitada a 100 linhas e 1 MiB. Rollback da transação pendente.".into();
                false
            } else {
                remaining -= bytes;
                result.rows.push(row);
                true
            }
        };
        match self {
            Self::Native(c) => {
                let mut data = c
                    .execute(sql, &[&oracledb::DB_TYPE_CURSOR])?
                    .out_bind_data();
                self.timeout(15)?;
                if let Some(rows) = data.take::<Option<oracledb::Cursor>>(0)? {
                    result.columns = rows.columns().iter().map(|c| c.name().to_owned()).collect();
                    for row in rows {
                        if !append(crate::values::row(row?)?) {
                            break;
                        }
                    }
                }
            }
            Self::Oci(c) => {
                let stmt = c.execute(sql, &[&None::<oracle::sql_type::RefCursor>])?;
                self.timeout(15)?;
                if let Some(mut cursor) =
                    stmt.bind_value::<_, Option<oracle::sql_type::RefCursor>>(1)?
                {
                    let rows = cursor.query()?;
                    result.columns = rows
                        .column_info()
                        .iter()
                        .map(|c| c.name().to_owned())
                        .collect();
                    for row in rows {
                        if !append(legacy::values::row(&row?)?) {
                            break;
                        }
                    }
                }
            }
        }
        if result.summary.is_empty() {
            result.summary = format!(
                "SYS_REFCURSOR · {} linhas. Rollback da transação pendente.",
                result.rows.len()
            );
        }
        Ok(result)
    }
}

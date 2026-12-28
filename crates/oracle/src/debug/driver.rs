use crate::{ClientConfig, Result, dictionary::Dictionary, legacy};
use database::Profile;
use oracle::sql_type::{OracleType, ToSql};
use oracledb::{DB_TYPE_VARCHAR, ToDbValue};
use std::{sync::Arc, time::Duration};

// All PL/SQL blocks use their input binds first and their OUT VARCHAR2s last.
// User names, watches, parameter values and debugger ids never become SQL.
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
        self.execute(sql, params, out, &DB_TYPE_VARCHAR)
    }

    // The native driver's default OUT VARCHAR2 buffer is 4000 bytes.
    // Only allocate a PL/SQL-sized buffer for invocation and output data.
    pub fn call_text(
        &self,
        sql: &str,
        params: &[Option<&str>],
        out: usize,
    ) -> Result<Vec<Option<String>>> {
        self.execute(sql, params, out, &" ".repeat(32767))
    }

    fn execute(
        &self,
        sql: &str,
        params: &[Option<&str>],
        out: usize,
        output: &dyn ToDbValue,
    ) -> Result<Vec<Option<String>>> {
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
                args.resize(params.len() + out, &OracleType::Varchar2(32767));
                let data = c.execute(sql, &args)?;
                (1..=out)
                    .map(|i| Ok(data.bind_value(params.len() + i)?))
                    .collect()
            }
        }
    }

    pub fn finish(&self, rollback: bool) -> Result<()> {
        match self {
            Self::Native(c) if rollback => c.rollback()?,
            Self::Native(c) => c.commit()?,
            Self::Oci(c) if rollback => c.rollback()?,
            Self::Oci(c) => c.commit()?,
        }
        Ok(())
    }
}

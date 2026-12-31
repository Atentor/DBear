//! Carry only server-reported identifiers across sessions. Never replay an
//! editor statement, a role password, or transaction control on the reader.
use crate::{
    Operation, Result,
    catalog::trace::{CatalogReader, catalog_log},
    dictionary::Dictionary,
};
use database::{
    CatalogChange, OracleContext,
    oracle_sql::{Kind, tokens},
};
use std::sync::OnceLock;

#[derive(Default)]
pub(super) struct Changes {
    ddl: OnceLock<()>,
    inspect: OnceLock<()>,
    context: OnceLock<std::result::Result<OracleContext, String>>,
}

impl Changes {
    pub fn request_probe(&self) {
        self.inspect.get_or_init(|| ());
    }

    pub fn executed(&self, sql: &str, ddl: bool, plsql: bool) {
        let mut words = tokens(sql)
            .filter(|(k, _)| !matches!(k, Kind::Space | Kind::Comment))
            .map(|(_, word)| word);
        let head = words.next().unwrap_or_default().to_ascii_uppercase();
        let session = match head.as_str() {
            "SET" => words.next().is_some_and(|v| v.eq_ignore_ascii_case("role")),
            "ALTER" => words
                .next()
                .is_some_and(|v| v.eq_ignore_ascii_case("session")),
            _ => false,
        };
        if session || plsql {
            self.request_probe();
        }
        if ddl
            || session
            || matches!(
                head.as_str(),
                "CREATE"
                    | "ALTER"
                    | "DROP"
                    | "TRUNCATE"
                    | "RENAME"
                    | "COMMENT"
                    | "GRANT"
                    | "REVOKE"
                    | "PURGE"
            )
            || plsql && words.any(|word| word.eq_ignore_ascii_case("immediate"))
        {
            self.ddl.get_or_init(|| ());
        }
    }

    pub fn capture(&self, conn: Dictionary<'_>, op: &Operation) {
        if self.inspect.get().is_some() {
            self.context
                .get_or_init(|| read_context(conn, op).map_err(|e| op.auxiliary_error(e)));
        }
    }

    pub fn result(&self) -> CatalogChange {
        CatalogChange {
            ddl: self.ddl.get().is_some(),
            context: self.context.get().cloned(),
        }
    }
}

pub(super) fn read_context(conn: Dictionary<'_>, op: &Operation) -> Result<OracleContext> {
    // CON_NAME was introduced with multitenant databases in 12c.
    let container = container_expr(conn)?;
    let sql = format!(
        "SELECT SYS_CONTEXT('USERENV','CURRENT_SCHEMA'), {container}, r.role
        FROM sys.dual d LEFT JOIN sys.session_roles r ON 1=1"
    );
    let log = catalog_log();
    let reader = CatalogReader {
        conn,
        op,
        user: "",
        log: log.as_ref(),
    };
    let mut context = None;
    for row in reader.query("SESSION_ROLES / CURRENT_SCHEMA", &sql, &[])? {
        let row = row?;
        if context.is_none() {
            context = Some(OracleContext {
                schema: row.get(0)?,
                container: row.get(1)?,
                roles: Vec::new(),
            });
        }
        if let Some(role) = row.get::<Option<String>>(2)? {
            context.as_mut().unwrap().roles.push(role);
        }
    }
    let mut context = context.ok_or("Não foi possível conferir o contexto Oracle.")?;
    context.roles.sort_unstable();
    Ok(context)
}

fn container_expr(conn: Dictionary<'_>) -> Result<&'static str> {
    Ok(if conn.major()? >= 12 {
        "SYS_CONTEXT('USERENV','CON_NAME')"
    } else {
        "CAST(NULL AS VARCHAR2(128))"
    })
}

fn identity(conn: Dictionary<'_>) -> Result<(String, String, Option<String>)> {
    let container = container_expr(conn)?;
    let sql = format!(
        "SELECT SYS_CONTEXT('USERENV','SESSION_USER'), SYS_CONTEXT('USERENV','CURRENT_SCHEMA'), {container} FROM sys.dual"
    );
    let row = conn
        .query(&sql, &[])?
        .next()
        .ok_or("Contexto Oracle indisponível.")??;
    Ok((row.get(0)?, row.get(1)?, row.get(2)?))
}

/// Resolve the authenticated owner on the server, including quoted users and proxy logins.
pub(super) fn workspace(
    conn: Dictionary<'_>,
    profile: &database::Profile,
) -> Result<database::WorkspaceContext> {
    let (user, current, container) = identity(conn)?;
    let schema = if profile.schema.is_empty() {
        user.clone()
    } else {
        profile.schema.clone()
    };
    if current != schema {
        let statement = format!("ALTER SESSION SET CURRENT_SCHEMA = {}", quoted(&schema));
        match conn {
            Dictionary::Native(c) => {
                c.execute(&statement, &[])?;
            }
            Dictionary::Oci(c) => {
                c.execute(&statement, &[])?;
            }
        }
    }
    let mut workspace =
        database::WorkspaceContext::from_login(profile, profile.database.clone(), user, schema);
    workspace.container = container;
    profile.verify_workspace(&workspace)?;
    Ok(workspace)
}

pub(super) fn check_write(
    conn: Dictionary<'_>,
    workspace: &database::WorkspaceContext,
) -> Result<()> {
    let (user, schema, container) = identity(conn)?;
    if user != workspace.user {
        return Err("O usuário autenticado difere do workspace.".into());
    }
    if container != workspace.container {
        return Err("A sessão está em outro contêiner Oracle.".into());
    }
    workspace.check_owner(&schema)?;
    Ok(())
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Operation {
    pub(super) fn configure_catalog(
        &self,
        conn: Dictionary<'_>,
        configured: &mut bool,
    ) -> Result<()> {
        let Some(expected) = &self.context else {
            return Ok(());
        };
        if *configured {
            return Ok(());
        }
        let current = read_context(conn, self)?;
        if current.container != expected.container {
            return Err("Contêiner Oracle diferente do editor. Conecte-se ao serviço do contêiner desejado.".into());
        }
        let execute = |sql: String| -> Result<()> {
            self.check()?;
            match conn {
                Dictionary::Native(c) => {
                    c.execute(&sql, &[])?;
                }
                Dictionary::Oci(c) => {
                    c.execute(&sql, &[])?;
                }
            }
            Ok(())
        };
        if current.roles != expected.roles {
            let roles = if expected.roles.is_empty() {
                "NONE".to_owned()
            } else {
                expected
                    .roles
                    .iter()
                    .map(|r| quoted(r))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            execute(format!("SET ROLE {roles}"))?;
        }
        if current.schema != expected.schema {
            execute(format!(
                "ALTER SESSION SET CURRENT_SCHEMA = {}",
                quoted(&expected.schema)
            ))?;
        }
        if current != *expected && read_context(conn, self)? != *expected {
            return Err(
                "Não foi possível reproduzir o esquema e os papéis do editor Oracle.".into(),
            );
        }
        *configured = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observe_committed_ddl_and_context_but_ignore_comments_and_dml() {
        let c = Changes::default();
        c.executed("/* ALTER SESSION */ UPDATE t SET x='DROP'", false, false);
        assert!(!c.result().ddl && c.inspect.get().is_none());
        c.executed("-- comment\n set /*a*/ role none", false, false);
        assert!(c.result().ddl && c.inspect.get().is_some());
        let c = Changes::default();
        c.executed("CREATE TABLE t (id NUMBER)", true, false);
        c.executed("INSERT INTO t VALUES (1)", false, false);
        assert!(c.result().ddl && c.inspect.get().is_none());
        assert_eq!(quoted("a\"b"), "\"a\"\"b\"");
    }
}

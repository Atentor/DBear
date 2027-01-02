//! Maintenance commands are prepared for review in the SQL editor.
//! Never interpret a server-supplied account or variable value as SQL.
use super::{Actions, Report, Row, Target, Task, cell, valid_name};
use database::mysql_sql::{literal, quote_ident as ident};

pub(super) const RIGHTS: &[&str] = &[
    "SELECT",
    "INSERT",
    "UPDATE",
    "DELETE",
    "REFERENCES",
    "INDEX",
    "ALTER",
    "SHOW VIEW",
    "TRIGGER",
];

pub(super) fn account(user: &str, host: &str) -> Option<String> {
    (valid_name(user)
        && valid_name(host)
        && user.chars().count() <= 32
        && host.chars().count() <= 255)
        .then(|| format!("{}@{}", ident(user), ident(host)))
}

/// Only infer the form fields for unambiguous information_schema GRANTEE
/// values. An unusual quoted name can still be entered using the two fields.
pub(super) fn grantee(raw: &str) -> Option<(&str, &str)> {
    let (user, host) = raw
        .strip_prefix('\'')?
        .strip_suffix('\'')?
        .split_once("'@'")?;
    if user.contains(['\'', '\\']) || host.contains(['\'', '\\']) {
        return None;
    }
    account(user, host).map(|_| (user, host))
}

pub(super) fn setting_sql(key: &str, scope: usize, raw: &str, reset: bool) -> Option<String> {
    let mode = ["SESSION", "GLOBAL", "PERSIST", "PERSIST_ONLY"].get(scope)?;
    let name = ident(key);
    if reset && scope >= 2 {
        return Some(format!("RESET PERSIST IF EXISTS {name};"));
    }
    let value = if reset {
        "DEFAULT".to_owned()
    } else if raw.parse::<i64>().is_ok() || raw.parse::<u64>().is_ok() {
        raw.to_owned()
    } else {
        literal(raw)
    };
    Some(format!("SET {mode} {name} = {value};"))
}

pub(super) fn access_query(row: &Row, report: Report, memberships: bool) -> String {
    if report == Report::Access {
        let schema = literal(cell(row, 0));
        let name = literal(cell(row, 1));
        return format!(
            "SELECT GRANTEE, PRIVILEGE_TYPE, IS_GRANTABLE\nFROM information_schema.table_privileges\nWHERE TABLE_SCHEMA={schema} AND TABLE_NAME={name}\nORDER BY 1,2;"
        );
    }
    let i = if report == Report::Roles { 1 } else { 3 };
    let user = cell(row, i);
    let host = cell(row, i + 1);
    if memberships {
        format!(
            "SELECT FROM_USER, FROM_HOST, WITH_ADMIN_OPTION\nFROM mysql.role_edges\nWHERE TO_USER={} AND TO_HOST={}\nORDER BY 1,2;",
            literal(user),
            literal(host)
        )
    } else {
        // Source fields were checked in Target::accepts before rendering the actions.
        account(user, host).map_or_else(String::new, |who| format!("SHOW GRANTS FOR {who};"))
    }
}

pub(super) fn permission_sql(form: &Actions, report: Report, row: &Row) -> Option<String> {
    let grant = |what: String, who: String, revoke: bool| {
        if revoke {
            format!("REVOKE {what} FROM {who};")
        } else {
            format!("GRANT {what} TO {who};")
        }
    };
    let from_form = || account(&form.role, &form.host);
    match report {
        Report::Roles => {
            let member = account(cell(row, 1), cell(row, 2))?;
            let role = from_form()?;
            if member == role {
                return None;
            }
            Some(grant(role, member, form.revoke))
        }
        Report::Grants => Some(grant(
            account(cell(row, 5), cell(row, 6))?,
            account(cell(row, 3), cell(row, 4))?,
            true,
        )),
        Report::Access => {
            let right = RIGHTS.get(form.privilege)?;
            let what = format!("{right} ON {}.{}", ident(cell(row, 0)), ident(cell(row, 1)));
            Some(grant(what, from_form()?, form.revoke))
        }
        _ => None,
    }
}

pub(super) fn tasks(target: &Target<'_>, report: Report, row: &Row) -> Vec<Task> {
    let mut items = vec![];
    let mut add = |name, detail, sql| items.push(Task { name, detail, sql });
    let writable = !target.read_only;
    let schema = &target.context.schema;
    let name = match report {
        Report::Structure | Report::Constraints => cell(row, 0),
        Report::Indexes if valid_name(cell(row, 2)) => cell(row, 2),
        Report::Tables | Report::Partitions => cell(row, 1),
        _ => return items,
    };
    let table = format!("{}.{}", ident(schema), ident(name));
    let detail = "Pode confirmar a transação atual e bloquear acessos à tabela. Revise o impacto antes de executar.";
    let count = "Pode percorrer todos os registros.";
    match report {
        Report::Tables => {
            add(
                "Contar linhas",
                count,
                format!("SELECT COUNT(*) FROM {table};"),
            );
            add("Definição", "", format!("SHOW CREATE TABLE {table};"));
            if writable {
                for (label, cmd) in [
                    ("Atualizar estatísticas", "ANALYZE"),
                    ("Verificar tabela", "CHECK"),
                    ("Otimizar tabela", "OPTIMIZE"),
                ] {
                    add(label, detail, format!("{cmd} TABLE {table};"));
                }
            }
        }
        Report::Structure => {
            let col = ident(cell(row, 1));
            add(
                "Distribuição",
                count,
                format!(
                    "SELECT {col}, COUNT(*) AS total\nFROM {table}\nGROUP BY {col} ORDER BY total DESC LIMIT 100;"
                ),
            );
            add(
                "Histograma",
                "",
                format!(
                    "SELECT HISTOGRAM FROM information_schema.column_statistics\nWHERE SCHEMA_NAME={} AND TABLE_NAME={} AND COLUMN_NAME={};",
                    literal(schema),
                    literal(name),
                    literal(cell(row, 1))
                ),
            );
            if writable {
                add(
                    "Atualizar histograma",
                    detail,
                    format!("ANALYZE TABLE {table} UPDATE HISTOGRAM ON {col} WITH 100 BUCKETS;"),
                );
            }
        }
        Report::Indexes => {
            let idx = cell(row, 1);
            add(
                "Definição",
                "",
                format!("SHOW INDEX FROM {table} WHERE Key_name = {};", literal(idx)),
            );
            add(
                "Uso do índice",
                "Contadores desde a última reinicialização da instrumentação.",
                format!(
                    "SELECT COUNT_READ, COUNT_WRITE, SUM_TIMER_WAIT/1e9 AS tempo_ms\nFROM performance_schema.table_io_waits_summary_by_index_usage\nWHERE OBJECT_SCHEMA={} AND OBJECT_NAME={} AND INDEX_NAME={};",
                    literal(schema),
                    literal(name),
                    literal(idx)
                ),
            );
            if writable {
                add(
                    "Atualizar estatísticas",
                    detail,
                    format!("ANALYZE TABLE {table};"),
                );
                if idx != "PRIMARY" && matches!(cell(row, 5), "YES" | "NO") {
                    let mode = if cell(row, 5) == "YES" {
                        "INVISIBLE"
                    } else {
                        "VISIBLE"
                    };
                    add(
                        "Alternar visibilidade",
                        detail,
                        format!("ALTER TABLE {table} ALTER INDEX {} {mode};", ident(idx)),
                    );
                }
            }
        }
        Report::Partitions => {
            let part = ident(cell(row, 2));
            add(
                "Contar linhas",
                count,
                format!("SELECT COUNT(*) FROM {table} PARTITION ({part});"),
            );
            if writable {
                add(
                    "Atualizar estatísticas",
                    detail,
                    format!("ALTER TABLE {table} ANALYZE PARTITION {part};"),
                );
                add(
                    "Verificar partição",
                    detail,
                    format!("ALTER TABLE {table} CHECK PARTITION {part};"),
                );
            }
        }
        Report::Constraints => {
            add("Definição", "", format!("SHOW CREATE TABLE {table};"));
            add(
                "Colunas e referências",
                "",
                format!(
                    "SELECT COLUMN_NAME, REFERENCED_TABLE_SCHEMA, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME\nFROM information_schema.key_column_usage\nWHERE TABLE_SCHEMA={} AND TABLE_NAME={} AND CONSTRAINT_NAME={}\nORDER BY ORDINAL_POSITION;",
                    literal(schema),
                    literal(name),
                    literal(cell(row, 1))
                ),
            );
            if writable && cell(row, 2) == "CHECK" && cell(row, 3) == "NO" {
                add(
                    "Ativar CHECK",
                    detail,
                    format!(
                        "ALTER TABLE {table} ALTER CHECK {} ENFORCED;",
                        ident(cell(row, 1))
                    ),
                );
            }
        }
        _ => {}
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{Engine, WorkspaceContext};
    fn row(c: &[&str]) -> Row {
        c.iter().map(|s| Some(s.to_string())).collect()
    }

    #[test]
    fn explicit_accounts_review_and_safe_maintenance() {
        let context = WorkspaceContext {
            engine: Engine::MySql,
            schema: "d`b".into(),
            ..Default::default()
        }
        .into();
        let mut t = Target {
            context: &context,
            version: 80400,
            role_bytes: 32,
            read_only: false,
        };
        let mut a = Actions::default();
        let access = row(&["d`b", "t", "'joao'@'localhost'", "UPDATE"]);
        a.select(Report::Access, &access, &t);
        assert_eq!(
            a.permission_sql(&t, Report::Access, &access).unwrap(),
            "GRANT UPDATE ON `d``b`.`t` TO `joao`@`localhost`;"
        );
        assert!(grantee("'un''safe'@'%'").is_none());
        let grants = row(&["member", "role", "N", "a`b", "localhost", "leitura", "%"]);
        assert_eq!(
            a.permission_sql(&t, Report::Grants, &grants).unwrap(),
            "REVOKE `leitura`@`%` FROM `a``b`@`localhost`;"
        );
        let settings = row(&["sql_mode", "current", "mode"]);
        a.scope = 2;
        a.entry = "abc'; DROP TABLE t; -- ".into();
        let sql = a.setting_sql(&t, &settings, false).unwrap();
        assert_eq!(database::mysql_sql::statements(&sql).len(), 1);
        assert_eq!(
            a.setting_sql(&t, &settings, true).unwrap(),
            "RESET PERSIST IF EXISTS `sql_mode`;"
        );
        let index = row(&["d`b", "idx", "t", "", "", "YES"]);
        assert!(
            super::super::tasks(&t, Report::Indexes, &index)
                .iter()
                .any(|task| task.sql.ends_with("`idx` INVISIBLE;"))
        );
        assert!(super::super::tasks(&t, Report::Tables, &row(&["other", "t"])).is_empty());
        t.read_only = true;
        assert!(a.permission_sql(&t, Report::Access, &access).is_none());
        assert!(a.setting_sql(&t, &settings, false).is_none());
        assert!(
            super::super::tasks(&t, Report::Indexes, &index)
                .iter()
                .all(|task| task.sql.starts_with("SHOW") || task.sql.starts_with("SELECT"))
        );
    }
}

//! T-SQL templates only. Every write goes to the editor for review.
use super::{Actions, Report, Row, Target, Task, cell, valid_name};
use database::mssql_sql::{literal, quote_ident as q};

pub(super) fn rights(row: &Row) -> &'static [&'static str] {
    // A column name may be hidden by metadata visibility. Check minor_id
    // independently. Never turn a DENY or a delegation into an ordinary GRANT.
    if cell(row, 4) != "GRANT" || !cell(row, 6).is_empty() || cell(row, 8) != "0" {
        return &[];
    }
    let supported: &[&str] = match cell(row, 7) {
        "USER_TABLE" | "VIEW" => &[
            "SELECT",
            "INSERT",
            "UPDATE",
            "DELETE",
            "REFERENCES",
            "VIEW DEFINITION",
        ],
        "SQL_STORED_PROCEDURE" | "SQL_SCALAR_FUNCTION" => &["EXECUTE", "VIEW DEFINITION"],
        "SQL_INLINE_TABLE_VALUED_FUNCTION" | "SQL_TABLE_VALUED_FUNCTION" => {
            &["SELECT", "VIEW DEFINITION"]
        }
        _ => &[],
    };
    if supported.contains(&cell(row, 3)) {
        supported
    } else {
        &[]
    }
}

pub(super) fn editable(target: &Target<'_>, report: Report, row: &Row) -> bool {
    let principal = |i| target.role_valid(cell(row, i));
    match report {
        Report::Access => !rights(row).is_empty(),
        Report::Roles => principal(0),
        Report::Grants => principal(0) && principal(1) && cell(row, 0) != cell(row, 1),
        _ => false,
    }
}

pub(super) fn permission_sql(
    form: &Actions,
    target: &Target<'_>,
    report: Report,
    row: &Row,
) -> Option<String> {
    if target.read_only || !target.accepts(report, row) || !editable(target, report, row) {
        return None;
    }
    let a = cell(row, 0);
    let b = cell(row, 1);
    let role = &form.role;
    match report {
        Report::Roles if target.role_valid(role) && !role.eq_ignore_ascii_case(a) => {
            let op = if form.revoke { "DROP" } else { "ADD" };
            Some(format!("ALTER ROLE {} {op} MEMBER {};", q(role), q(a)))
        }
        Report::Grants => Some(format!("ALTER ROLE {} DROP MEMBER {};", q(b), q(a))),
        Report::Access if target.role_valid(role) => {
            let (op, to) = if form.revoke {
                ("REVOKE", "FROM")
            } else {
                ("GRANT", "TO")
            };
            let privilege = rights(row).get(form.privilege)?;
            Some(format!(
                "{op} {privilege} ON OBJECT::{}.{} {to} {};",
                q(a),
                q(b),
                q(role)
            ))
        }
        _ => None,
    }
}

pub(super) fn access_query(
    target: &Target<'_>,
    row: &Row,
    report: Report,
    memberships: bool,
) -> String {
    let key = literal(cell(row, 0));
    if memberships {
        return format!(
            "SELECT USER_NAME(role_principal_id) AS papel,USER_NAME(member_principal_id) AS membro\nFROM sys.database_role_members\nWHERE member_principal_id=DATABASE_PRINCIPAL_ID({key}) OR role_principal_id=DATABASE_PRINCIPAL_ID({key});"
        );
    }
    let filter = if report == Report::Access {
        format!("o.name={}", literal(cell(row, 1)))
    } else {
        format!("p.grantee_principal_id=DATABASE_PRINCIPAL_ID({key})")
    };
    format!(
        "SELECT o.name AS objeto,COL_NAME(p.major_id,p.minor_id) AS coluna,USER_NAME(p.grantee_principal_id) AS beneficiario, p.state_desc AS efeito,p.permission_name AS permissao\nFROM sys.database_permissions p JOIN sys.objects o ON p.major_id=o.object_id\nWHERE p.class=1 AND o.schema_id=SCHEMA_ID({}) AND {filter}\nORDER BY o.name,p.permission_name;",
        literal(&target.context.schema)
    )
}

pub(super) fn setting(row: &Row, input: &str) -> Option<String> {
    let n = input.trim().parse::<i32>().ok()?;
    let id = cell(row, 1).parse::<i32>().ok()?;
    let active = cell(row, 2).parse::<i32>().ok()?;
    let configured = cell(row, 3).parse::<i32>().ok()?;
    let lo = cell(row, 4).parse::<i32>().ok()?;
    let hi = cell(row, 5).parse::<i32>().ok()?;
    if !(lo..=hi).contains(&n) {
        return None;
    }
    let key = literal(cell(row, 0));
    // SQL Server represents the default memory limits differently in value
    // and value_in_use. Only those documented pairs are exempt from the check.
    Some(format!(
        r#"IF @@TRANCOUNT <> 0 THROW 51002, N'Finalize a transação e habilite o AutoCommit antes de reconfigurar.', 1;
IF NOT EXISTS (SELECT 1 FROM sys.configurations
    WHERE configuration_id={id} AND name={key} AND [value]={configured} AND value_in_use={active})
    THROW 51003, N'O parâmetro mudou. Atualize a coleta.', 1;
IF EXISTS (SELECT 1 FROM sys.configurations
    WHERE configuration_id<>{id} AND [value]<>value_in_use
    AND NOT ([value]=0 AND (
        (name=N'min server memory (MB)' AND value_in_use IN (8,16))
        OR (name=N'max server memory (MB)' AND value_in_use=2147483647))))
    THROW 51004, N'Confira as outras configurações pendentes.', 1;
EXEC sys.sp_configure @configname={key}, @configvalue={n};
RECONFIGURE;"#
    ))
}

pub(super) fn tasks(target: &Target<'_>, report: Report, row: &Row) -> Vec<Task> {
    let mut items = vec![];
    let mut add = |name, detail, sql| items.push(Task { name, detail, sql });
    let name = match report {
        Report::Structure | Report::Constraints => cell(row, 0),
        Report::Indexes if valid_name(cell(row, 2)) => cell(row, 2),
        Report::Tables | Report::Partitions => cell(row, 1),
        _ => return items,
    };
    let schema = &target.context.schema;
    let table = format!("{}.{}", q(schema), q(name));
    let id = format!("OBJECT_ID({}, N'U')", literal(&table));
    let write = !target.read_only;
    let maintenance =
        "Pode adquirir bloqueios e consumir CPU, log e espaço. Revise a janela de manutenção.";
    let scan = "Pode percorrer a tabela inteira.";
    let key = cell(row, 1);
    match report {
        Report::Tables => {
            add(
                "Contar linhas",
                scan,
                format!("SELECT COUNT_BIG(*) AS linhas FROM {table};"),
            );
            add(
                "Estatísticas",
                "Contadores desde a última coleta.",
                format!(
                    "SELECT s.name,p.last_updated,p.rows,p.rows_sampled,p.modification_counter\nFROM sys.stats s OUTER APPLY sys.dm_db_stats_properties(s.object_id,s.stats_id) p\nWHERE s.object_id={id} ORDER BY s.name;"
                ),
            );
            if write {
                add(
                    "Atualizar estatísticas",
                    maintenance,
                    format!("UPDATE STATISTICS {table};"),
                );
                add(
                    "Verificar integridade",
                    maintenance,
                    format!(
                        "DBCC CHECKTABLE ({}) WITH NO_INFOMSGS, ALL_ERRORMSGS;",
                        literal(&table)
                    ),
                );
            }
        }
        Report::Structure => {
            let column = q(key);
            add(
                "Distribuição",
                scan,
                format!(
                    "SELECT TOP (100) {column},COUNT_BIG(*) AS total\nFROM {table}\nGROUP BY {column} ORDER BY COUNT_BIG(*) DESC;"
                ),
            );
            add(
                "Estatísticas da coluna",
                "",
                format!(
                    "SELECT s.name,sc.stats_column_id, STATS_DATE(s.object_id,s.stats_id) AS atualizado\nFROM sys.stats s JOIN sys.stats_columns sc ON sc.object_id=s.object_id AND sc.stats_id=s.stats_id\nWHERE s.object_id={id} AND COL_NAME(sc.object_id,sc.column_id)={};",
                    literal(key)
                ),
            );
        }
        Report::Indexes => {
            add(
                "Fragmentação",
                "Leitura física em modo LIMITED. Confira o impacto na réplica.",
                format!(
                    "SELECT i.name,p.partition_number,p.page_count,p.avg_fragmentation_in_percent\nFROM sys.indexes i CROSS APPLY sys.dm_db_index_physical_stats(DB_ID(),i.object_id,i.index_id,NULL,'LIMITED') p\nWHERE i.object_id={id} AND i.name={};",
                    literal(key)
                ),
            );
            add(
                "Colunas",
                "",
                format!(
                    "SELECT c.name,k.key_ordinal,k.is_included_column,k.is_descending_key\nFROM sys.indexes i JOIN sys.index_columns k ON k.object_id=i.object_id AND k.index_id=i.index_id\nJOIN sys.columns c ON c.object_id=k.object_id AND c.column_id=k.column_id\nWHERE i.object_id={id} AND i.name={} ORDER BY k.index_column_id;",
                    literal(key)
                ),
            );
            if write
                && matches!(cell(row, 3), "CLUSTERED" | "NONCLUSTERED")
                && matches!(cell(row, 6), "0" | "false")
            {
                if matches!(cell(row, 18), "1" | "true") {
                    add(
                        "Reorganizar",
                        maintenance,
                        format!("ALTER INDEX {} ON {table} REORGANIZE;", q(key)),
                    );
                }
                add(
                    "Reconstruir",
                    maintenance,
                    format!("ALTER INDEX {} ON {table} REBUILD;", q(key)),
                );
            }
        }
        Report::Partitions => {
            if let Ok(part) = cell(row, 2).parse::<u32>() {
                add(
                    "Ocupação da partição",
                    "",
                    format!(
                        "SELECT i.name,p.partition_number,p.row_count,p.used_page_count*8192 AS bytes\nFROM sys.dm_db_partition_stats p JOIN sys.indexes i ON p.object_id=i.object_id AND p.index_id=i.index_id\nWHERE p.object_id={id} AND p.partition_number={part};"
                    ),
                );
            }
        }
        Report::Constraints => {
            add(
                "Definição",
                "",
                format!(
                    "SELECT o.name,o.type_desc,OBJECT_DEFINITION(o.object_id) AS definicao, OBJECT_NAME(f.referenced_object_id) AS referencia\nFROM sys.objects o LEFT JOIN sys.foreign_keys f ON o.object_id=f.object_id\nWHERE o.parent_object_id={id} AND o.name={};",
                    literal(key)
                ),
            );
            if write && matches!(cell(row, 2), "FOREIGN KEY" | "CHECK") {
                add(
                    "Habilitar e validar",
                    maintenance,
                    format!(
                        "ALTER TABLE {table} WITH CHECK CHECK CONSTRAINT {};",
                        q(key)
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
    fn row(values: &[&str]) -> Row {
        values.iter().map(|s| Some(s.to_string())).collect()
    }
    #[test]
    fn mssql_actions_preserve_object_and_permission_scope() {
        let context = WorkspaceContext {
            engine: Engine::SqlServer,
            schema: "d]b".into(),
            ..Default::default()
        }
        .into();
        let mut target = Target {
            context: &context,
            version: 160000,
            read_only: false,
            role_bytes: 128,
        };
        let mut form = Actions::default();
        let mut access = row(&[
            "d]b",
            "a]t",
            "usuário]",
            "UPDATE",
            "GRANT",
            "dbo",
            "",
            "USER_TABLE",
            "0",
        ]);
        form.select(Report::Access, &access, &target);
        assert_eq!(
            form.permission_sql(&target, Report::Access, &access)
                .unwrap(),
            "GRANT UPDATE ON OBJECT::[d]]b].[a]]t] TO [usuário]]];"
        );
        access[6] = Some("coluna".into());
        assert!(
            form.permission_sql(&target, Report::Access, &access)
                .is_none()
        );
        access[6] = None;
        for (column, value) in [
            (8, "1"),
            (4, "DENY"),
            (4, "GRANT_WITH_GRANT_OPTION"),
            (4, "REVOKE"),
            (3, "CONTROL"),
        ] {
            let mut unsafe_row = access.clone();
            unsafe_row[column] = Some(value.into());
            form.select(Report::Access, &unsafe_row, &target);
            assert!(!editable(&target, Report::Access, &unsafe_row));
            assert!(
                form.permission_sql(&target, Report::Access, &unsafe_row)
                    .is_none()
            );
        }
        let grant = row(&["frodo", "leitor"]);
        assert_eq!(
            form.permission_sql(&target, Report::Grants, &grant)
                .unwrap(),
            "ALTER ROLE [leitor] DROP MEMBER [frodo];"
        );
        let index = row(&["d]b", "k]", "t]", "NONCLUSTERED", "0", "0", "0"]);
        let actions = super::super::tasks(&target, Report::Indexes, &index);
        assert!(
            actions
                .iter()
                .any(|a| a.sql == "ALTER INDEX [k]]] ON [d]]b].[t]]] REBUILD;")
        );
        assert!(super::super::tasks(&target, Report::Tables, &row(&["other", "t"])).is_empty());
        let config = row(&["max degree of parallelism", "1539", "0", "0", "0", "64"]);
        form.entry = "1;EXEC p".into();
        assert!(form.setting_sql(&target, &config, false).is_none());
        form.entry = "4".into();
        assert!(
            form.setting_sql(&target, &config, false)
                .unwrap()
                .contains("sp_configure")
        );
        target.read_only = true;
        assert!(
            super::super::tasks(&target, Report::Indexes, &index)
                .iter()
                .all(|a| a.sql.starts_with("SELECT "))
        );
        assert!(
            form.permission_sql(&target, Report::Grants, &grant)
                .is_none()
        );
        assert!(form.setting_sql(&target, &config, false).is_none());
    }
}

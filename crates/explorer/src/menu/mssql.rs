//! T-SQL actions always quote catalog names separately. sp_rename takes
//! a multipart source but expects the new name as a single string value.
use super::*;
use database::mssql_sql::{literal, quote_ident as ident};
mod inspect_sql;
#[cfg(test)]
mod tests;
pub(super) use inspect_sql::populate;

pub(super) const MODULE_FIELDS:&str="m.definition AS DDL,SCHEMA_NAME(o.schema_id) AS DBEAR_SCHEMA,o.name AS DBEAR_NAME,
    CONVERT(nvarchar(2),o.type) AS DBEAR_TYPE,CONVERT(int,m.uses_ansi_nulls) AS ANSI_NULLS,CONVERT(int,m.uses_quoted_identifier) AS QUOTED_IDENTIFIER";

const OBJECTS: &[&str] = &[
    "TABLE",
    "VIEW",
    "PROCEDURE",
    "FUNCTION",
    "TRIGGER",
    "SEQUENCE",
    "TYPE",
    "SYNONYM",
];
const COMPONENTS: &[&str] = &["COLUMN", "INDEX", "CONSTRAINT", "FOREIGN KEY", "TRIGGER"];

fn full(schema: &str, name: &str) -> String {
    format!("{}.{}", ident(schema), ident(name))
}
pub(super) fn child(page: &str, table: bool) -> Option<&'static str> {
    let kind = match page {
        "Tabelas" => "TABLE",
        "Views" => "VIEW",
        "Funções" => "FUNCTION",
        "Procedures" => "PROCEDURE",
        "Triggers" => "TRIGGER",
        "Sequências" => "SEQUENCE",
        "Tipos de dados" => "TYPE",
        "Sinônimos" => "SYNONYM",
        "Colunas" => "COLUMN",
        "Índices" => "INDEX",
        "Restrições" => "CONSTRAINT",
        "Chaves estrangeiras" => "FOREIGN KEY",
        _ => return None,
    };
    (if table { COMPONENTS } else { OBJECTS })
        .contains(&kind)
        .then_some(kind)
}
fn rename(q: &str, kind: &str) -> String {
    format!(
        "EXEC sys.sp_rename @objname={}, @objtype=N'{kind}', @newname=",
        literal(q)
    )
}

fn invocation(obj: &DbObject, q: &str) -> String {
    let args = obj.sections.get("Parâmetros").map_or(0, Vec::len);
    let values = (1..=args)
        .map(|i| format!(":valor{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    if obj.kind == Kind::Procedure {
        format!("EXEC {q} {values};")
    } else if obj.return_type.as_deref() == Some("TABLE") {
        format!("SELECT * FROM {q}({values});")
    } else {
        format!("SELECT {q}({values}) AS Resultado;")
    }
}

pub(super) fn build(target: Target<'_>, dialect: Dialect) -> Menu {
    let mut menu = Menu::default();
    menu.script(Icon::SquareTerminal, "Nova consulta SQL", "", false);
    inspector_actions(&mut menu, target, dialect);
    match target {
        Target::Database(name) | Target::Schema(name) => {
            menu.add(
                Icon::FolderOpen,
                "Abrir arquivo SQL…",
                Shortcut::Bound(Binding::OpenFile),
                Action::OpenFile,
            );
            if matches!(target, Target::Schema(_)) {
                menu.create(Group::schema("", name), OBJECTS);
            } else {
                menu.create(Group::new(""), &["DATABASE", "SCHEMA"]);
            }
            let mut tools = Menu::default();
            tools.add(
                Icon::ChartColumn,
                "Central DBA…",
                Shortcut::None,
                Action::Admin,
            );
            tools.add(
                Icon::Users,
                "Gerenciador de sessões",
                Shortcut::None,
                Action::Sessions(None),
            );
            tools.add(
                Icon::DatabaseBackup,
                "Gerar backup…",
                Shortcut::None,
                Action::Backup,
            );
            tools.add(
                Icon::ArchiveRestore,
                "Restaurar backup…",
                Shortcut::None,
                Action::Restore,
            );
            tools.query(Icon::Info, "Versão", "SELECT @@VERSION AS Versão");
            tools.query(
                Icon::Settings,
                "Configurações",
                "SELECT name,value_in_use,description FROM sys.configurations ORDER BY name",
            );
            menu.sub(Icon::Wrench, "Ferramentas", tools);
            menu.common(name, Some(&ident(name)), None);
        }
        Target::Object(schema, obj) => {
            let name = &obj.name;
            let q = full(schema, name);
            let kind = object_kind(obj);
            if readable(obj.kind) {
                menu.query(
                    Icon::Hash,
                    "Contar linhas",
                    format!("SELECT COUNT_BIG(*) AS Total FROM {q}"),
                );
                dml_scripts(&mut menu, obj, &q, ident);
            }
            match obj.kind {
                Kind::Table => {
                    menu.create(Group::table("", schema, obj), COMPONENTS);
                    menu.add(
                        Icon::Pencil,
                        "Editar tabela…",
                        Shortcut::None,
                        Action::Design(Box::new(Design::new(
                            "EDIT TABLE",
                            Some(schema),
                            Some(obj),
                        ))),
                    );
                    let mut tools = Menu::default();
                    tools.script(
                        Icon::Info,
                        "Verificar tabela",
                        format!("DBCC CHECKTABLE ({}) WITH NO_INFOMSGS", literal(&q)),
                        true,
                    );
                    tools.script(
                        Icon::Wrench,
                        "Atualizar estatísticas",
                        format!("UPDATE STATISTICS {q}"),
                        true,
                    );
                    tools.script(
                        Icon::Wrench,
                        "Reorganizar índices",
                        format!("ALTER INDEX ALL ON {q} REORGANIZE"),
                        true,
                    );
                    tools.script(
                        Icon::Wrench,
                        "Reconstruir índices",
                        format!("ALTER INDEX ALL ON {q} REBUILD"),
                        true,
                    );
                    tools.script(
                        Icon::Trash2,
                        "Esvaziar tabela",
                        format!("TRUNCATE TABLE {q}"),
                        true,
                    );
                    menu.sub(Icon::Wrench, "Manutenção", tools);
                }
                Kind::Function | Kind::Procedure => menu.script(
                    Icon::SquareTerminal,
                    "Gerar chamada",
                    invocation(obj, &q),
                    false,
                ),
                _ => {}
            }
            menu.common(name, Some(&q), Some(format!("{kind} {q}")));
            // Tables already go through ApplyTableDdl. For other objects,
            // a concurrent drop/create must not retarget the selected name.
            let guard = match obj.kind {
                Kind::Table => String::new(),
                Kind::DataType => format!(
                    "IF NOT EXISTS (SELECT 1 FROM sys.types WHERE user_type_id={} AND schema_id=SCHEMA_ID({}) AND name={}) THROW 50000,N'O tipo mudou. Atualize o catálogo.',1;\n",
                    obj.oid,
                    literal(schema),
                    literal(name)
                ),
                _ => format!(
                    "IF ISNULL(OBJECT_ID({}),-1)<>{} THROW 50000,N'O objeto mudou. Atualize o catálogo.',1;\n",
                    literal(&q),
                    obj.oid
                ),
            };
            let rename = matches!(obj.kind, Kind::Table | Kind::Sequence)
                .then(|| format!("{guard}{}", rename(&q, "OBJECT")));
            menu.change_for(
                dialect,
                name,
                &q,
                rename,
                format!("{guard}DROP {kind} {q}"),
                false,
            );
        }
        Target::Column(schema, obj, col) => {
            let t = full(schema, &obj.name);
            let name = ident(&col.name);
            let q = format!("{t}.{name}");
            if obj.kind == Kind::Table {
                let mut d = Design::new("EDIT COLUMN", Some(schema), Some(obj));
                d.column = Some(col.clone());
                menu.add(
                    Icon::Pencil,
                    "Editar coluna…",
                    Shortcut::None,
                    Action::Design(Box::new(d)),
                );
                menu.change_for(
                    dialect,
                    &col.name,
                    &q,
                    Some(rename(&q, "COLUMN")),
                    format!("ALTER TABLE {t} DROP COLUMN {name}"),
                    false,
                );
            }
            menu.common(
                &col.name,
                Some(&q),
                Some(format!("{name} {}", col.data_type)),
            );
        }
        Target::Item(group, name) => {
            menu.common(name, None, None);
            if let (Some(schema), Some(obj)) = (group.schema, group.parent) {
                let table = full(schema, &obj.name);
                let n = ident(name);
                let q = format!("{table}.{n}");
                let mut rename_sql = None;
                let drop_sql = match group.label {
                    "Índices" => {
                        menu.script(
                            Icon::Wrench,
                            "Reconstruir índice",
                            format!("ALTER INDEX {n} ON {table} REBUILD"),
                            true,
                        );
                        if obj
                            .sections
                            .get("Restrições")
                            .is_some_and(|items| items.iter().any(|s| s == name))
                        {
                            None
                        } else {
                            rename_sql = Some(rename(&q, "INDEX"));
                            Some(format!("DROP INDEX {n} ON {table}"))
                        }
                    }
                    "Restrições" | "Chaves estrangeiras" => {
                        Some(format!("ALTER TABLE {table} DROP CONSTRAINT {n}"))
                    }
                    "Triggers" => {
                        let trigger = full(schema, name);
                        menu.script(
                            Icon::Clock,
                            "Habilitar trigger",
                            format!("ENABLE TRIGGER {trigger} ON {table}"),
                            true,
                        );
                        menu.script(
                            Icon::Clock,
                            "Desabilitar trigger",
                            format!("DISABLE TRIGGER {trigger} ON {table}"),
                            true,
                        );
                        Some(format!("DROP TRIGGER {trigger}"))
                    }
                    _ => None,
                };
                if let Some(sql) = drop_sql {
                    menu.change_for(dialect, name, &q, rename_sql, sql, false);
                }
            }
        }
        Target::Folder(group) => {
            if let Some(kind) = child(group.label, group.parent.is_some()) {
                menu.create(group, &[kind]);
            } else if group.label == "Bancos de dados" {
                menu.create(group, &["DATABASE"]);
            } else if group.label == "Esquemas" {
                menu.create(group, &["SCHEMA"]);
            }
            menu.common(group.label, None, None);
        }
    }
    menu.divider();
    menu.add(
        Icon::RefreshCw,
        "Atualizar",
        Shortcut::Bound(Binding::Refresh),
        Action::Refresh,
    );
    menu
}

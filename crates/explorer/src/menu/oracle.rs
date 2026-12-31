//! Actions use the inspected object's Oracle identity, including quoted names.
//! Only read-only dictionary queries run when opening an inspector.
use super::*;

mod grid;
mod properties;
pub(super) use grid::{object_grants_ddl, relation_grid_ddl};
pub use grid::{oracle_has_object_ddl, oracle_objects_ddl};
#[cfg(test)]
mod tests;
pub(super) use properties::populate;

const SCHEMA: &[&str] = &[
    "TABLE",
    "VIEW",
    "MATERIALIZED VIEW",
    "INDEX",
    "SEQUENCE",
    "FUNCTION",
    "PROCEDURE",
    "PACKAGE",
    "PACKAGE BODY",
    "TYPE",
    "SYNONYM",
    "TRIGGER",
];
const TABLE: &[&str] = &["COLUMN", "CONSTRAINT", "FOREIGN KEY", "INDEX", "TRIGGER"];

fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn children(parent: Option<&DbObject>) -> &'static [&'static str] {
    match parent.map(|p| p.kind) {
        None => SCHEMA,
        Some(Kind::Table) => TABLE,
        Some(Kind::MaterializedView) => &["INDEX"],
        _ => &[],
    }
}

pub(super) fn child_kind(page: &str, parent: Option<&DbObject>) -> Option<&'static str> {
    let kind = match page {
        "Tabelas" => "TABLE",
        "Views" => "VIEW",
        "Views materializadas" => "MATERIALIZED VIEW",
        "Índices" => "INDEX",
        "Sequências" => "SEQUENCE",
        "Funções" => "FUNCTION",
        "Procedures" => "PROCEDURE",
        "Packages" => "PACKAGE",
        "Corpos de packages" => "PACKAGE BODY",
        "Tipos de dados" => "TYPE",
        "Sinônimos" => "SYNONYM",
        "Triggers" => "TRIGGER",
        "Colunas" => "COLUMN",
        "Restrições" => "CONSTRAINT",
        "Chaves estrangeiras" => "FOREIGN KEY",
        _ => return None,
    };
    children(parent).contains(&kind).then_some(kind)
}

fn inspect(
    dialect: Dialect,
    menu: &mut Menu,
    target: Target<'_>,
    page: &'static str,
    title: &'static str,
    icon: Icon,
) {
    if let Some(action) = target.inspect_for(dialect, Some(page)) {
        menu.add(
            icon,
            title,
            if page == "Geral" {
                Shortcut::Bound(Binding::ExplorerProperties)
            } else {
                Shortcut::None
            },
            action,
        );
    }
}

fn database_tools(menu: &mut Menu, dialect: Dialect) {
    let caps = Engine::Oracle.capabilities();
    if caps.sessions {
        menu.add(
            Icon::ChartColumn,
            "Central DBA…",
            Shortcut::None,
            Action::Admin,
        );
        menu.add(
            Icon::Users,
            "Gerenciador de sessões",
            Shortcut::None,
            Action::Sessions(None),
        );
        menu.query(Icon::KeyRound, "Bloqueios", "SELECT sid, serial#, username, blocking_instance, blocking_session, event, seconds_in_wait FROM v$session WHERE blocking_session IS NOT NULL ORDER BY blocking_session, sid");
    }
    menu.query(
        Icon::ChartColumn,
        "Tamanho dos segmentos",
        properties::sizes(dialect.delegated_schema),
    );
    menu.query(
        Icon::Settings,
        "Parâmetros da sessão",
        "SELECT parameter, value FROM nls_session_parameters ORDER BY parameter",
    );
    menu.add(
        Icon::List,
        "Objetos inválidos",
        Shortcut::None,
        Action::InvalidObjects,
    );
    menu.query(Icon::FileText, "Último plano de execução", properties::PLAN);
    if caps.data_pump {
        menu.divider();
        menu.add(
            Icon::DatabaseBackup,
            "Exportar schema com Data Pump…",
            Shortcut::None,
            Action::Backup,
        );
        menu.add(
            Icon::ArchiveRestore,
            "Importar schema com Data Pump…",
            Shortcut::None,
            Action::Restore,
        );
        menu.query(Icon::List, "Operações do Data Pump", "SELECT job_name, operation, job_mode, state, degree, attached_sessions FROM user_datapump_jobs ORDER BY job_name");
    }
}

// Repeat the visible projection outside legacy ROWNUM paging. This keeps
// the helper column out of the grid and out of generated SQL exports.
fn data_select(schema: &str, obj: &DbObject, legacy: bool) -> String {
    let projection = if legacy && !obj.columns.is_empty() {
        obj.columns
            .iter()
            .map(|c| quote(&c.name))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        "*".into()
    };
    inspect::select_relation(schema, obj, &projection)
}

fn relation_scripts(dialect: Dialect, menu: &mut Menu, schema: &str, obj: &DbObject) {
    let table = qualified(schema, &obj.name);
    let sql = data_select(schema, obj, dialect.oracle_legacy);
    let mut scripts = Menu::default();
    scripts.script(
        Icon::Code,
        "SELECT",
        dialect
            .engine
            .page_sql_for(&sql, 200, 0, dialect.oracle_legacy),
        false,
    );
    scripts.script(
        Icon::ChartColumn,
        "Plano de execução",
        format!("EXPLAIN PLAN FOR\n{sql};\n\n{}", properties::PLAN),
        false,
    );
    if obj.kind == Kind::Table {
        let writable: Vec<_> = obj
            .columns
            .iter()
            .filter(|c| c.details.generated.is_empty() && c.details.identity.is_empty())
            .collect();
        let names: Vec<_> = writable.iter().map(|c| quote(&c.name)).collect();
        if !names.is_empty() {
            scripts.script(
                Icon::Code,
                "INSERT",
                format!(
                    "INSERT INTO {table} ({})\nVALUES ({})",
                    names.join(", "),
                    vec!["DEFAULT"; names.len()].join(", ")
                ),
                false,
            );
        }
        // Leave templates inert until the user supplies a row predicate.
        let assignments: Vec<_> = writable
            .iter()
            .filter(|c| !c.primary_key)
            .map(|c| format!("{} = {}", quote(&c.name), quote(&c.name)))
            .collect();
        if !assignments.is_empty() {
            scripts.script(
                Icon::Code,
                "UPDATE",
                format!(
                    "UPDATE {table}\nSET {}\nWHERE 1 = 0",
                    assignments.join(",\n    ")
                ),
                false,
            );
        }
        scripts.script(
            Icon::Code,
            "DELETE",
            format!("DELETE FROM {table}\nWHERE 1 = 0"),
            false,
        );
    }
    menu.sub(Icon::Code, "Gerar SQL", scripts);
}

fn object(dialect: Dialect, menu: &mut Menu, schema: &str, obj: &DbObject) {
    let q = qualified(schema, &obj.name);
    let target = Target::Object(schema, obj);
    let kind = object_kind(obj);
    let mut tools = Menu::default();
    if matches!(
        obj.kind,
        Kind::Function | Kind::Procedure | Kind::PackageBody | Kind::Trigger
    ) {
        debug_action(menu, schema, obj);
        let compile = if obj.kind == Kind::PackageBody {
            format!("ALTER PACKAGE {q} COMPILE DEBUG BODY")
        } else {
            format!("ALTER {kind} {q} COMPILE DEBUG")
        };
        tools.add(
            Icon::Bug,
            "Preparar compilação com DEBUG",
            Shortcut::None,
            Action::Editor {
                title: format!("Compilar · {}", obj.name),
                sql: format!(
                    "{compile} PLSQL_CODE_TYPE=INTERPRETED PLSQL_OPTIMIZE_LEVEL=1 REUSE SETTINGS"
                ),
                ddl: true,
            },
        );
    }
    if readable(obj.kind) {
        inspect(
            dialect,
            menu,
            target,
            "Dados",
            "Visualizar 200 linhas",
            Icon::Rows3,
        );
        inspect(
            dialect,
            menu,
            target,
            "Colunas",
            "Ver colunas",
            Icon::Columns2,
        );
        menu.query(
            Icon::Hash,
            "Contar linhas",
            format!(r#"SELECT COUNT(*) AS "Total" FROM {q}"#),
        );
        menu.create(Group::table("", schema, obj), children(Some(obj)));
        relation_scripts(dialect, menu, schema, obj);
        if obj.kind == Kind::Table {
            menu.add(
                Icon::Pencil,
                "Editar tabela…",
                Shortcut::None,
                Action::Design(Box::new(Design::new("EDIT TABLE", Some(schema), Some(obj)))),
            );
            tools.script(Icon::Wrench, "Coletar estatísticas", format!("BEGIN\n  DBMS_STATS.GATHER_TABLE_STATS(ownname => {}, tabname => {}, cascade => TRUE);\nEND;", literal(&quote(schema)), literal(&quote(&obj.name))), true);
            tools.script(
                Icon::Trash2,
                "Esvaziar tabela",
                format!("TRUNCATE TABLE {q}"),
                true,
            );
        }
    }
    match obj.kind {
        Kind::MaterializedView => {
            tools.script(
                Icon::RefreshCw,
                "Atualizar dados",
                format!("BEGIN\n  DBMS_MVIEW.REFRESH({});\nEND;", literal(&q)),
                true,
            );
        }
        Kind::Index => {
            tools.script(
                Icon::RefreshCw,
                "Reconstruir índice",
                format!("ALTER INDEX {q} REBUILD"),
                true,
            );
            tools.script(
                Icon::Wrench,
                "Consolidar blocos",
                format!("ALTER INDEX {q} COALESCE"),
                true,
            );
        }
        Kind::Sequence => {
            menu.script(
                Icon::Hash,
                "Consultar próximo valor no editor",
                format!("SELECT {q}.NEXTVAL FROM dual"),
                false,
            );
            menu.script(
                Icon::Code,
                "Alterar incremento no editor",
                format!("ALTER SEQUENCE {q} INCREMENT BY 1"),
                false,
            );
        }
        Kind::Function
        | Kind::Procedure
        | Kind::Package
        | Kind::PackageBody
        | Kind::Trigger
        | Kind::DataType
        | Kind::View => {
            let sql = match obj.kind {
                Kind::PackageBody => format!("ALTER PACKAGE {q} COMPILE BODY"),
                Kind::DataType => format!("ALTER TYPE {q} COMPILE SPECIFICATION"),
                _ => format!("ALTER {kind} {q} COMPILE"),
            };
            tools.script(Icon::Wrench, "Recompilar", sql, true);
            if obj.kind == Kind::Trigger {
                tools.script(
                    Icon::DatabaseZap,
                    "Ativar trigger",
                    format!("ALTER TRIGGER {q} ENABLE"),
                    true,
                );
                tools.script(
                    Icon::DatabaseZap,
                    "Desativar trigger",
                    format!("ALTER TRIGGER {q} DISABLE"),
                    true,
                );
            }
            if obj.kind == Kind::Procedure {
                menu.script(
                    Icon::Code,
                    "Preparar chamada",
                    format!("BEGIN\n  {q}();\nEND;"),
                    false,
                );
            } else if obj.kind == Kind::Function {
                menu.script(
                    Icon::Code,
                    "Preparar chamada",
                    format!("SELECT {q}() FROM dual"),
                    false,
                );
            }
            inspect(
                dialect,
                menu,
                target,
                "Erros",
                "Erros de compilação",
                Icon::FileText,
            );
        }
        _ => {}
    }
    inspect(
        dialect,
        menu,
        target,
        "DDL",
        "Ver definição",
        Icon::FileCode,
    );
    menu.sub(Icon::Wrench, "Ferramentas", tools);
    menu.common(&obj.name, Some(&q), Some(format!("{kind} {q}")));
    if schema != "PUBLIC" {
        let rename = matches!(obj.kind, Kind::Table | Kind::Index | Kind::Trigger)
            .then(|| format!("ALTER {kind} {q} RENAME TO "));
        menu.change_for(
            dialect,
            &obj.name,
            &q,
            rename,
            format!("DROP {kind} {q}"),
            false,
        );
    }
}

fn column(dialect: Dialect, menu: &mut Menu, schema: &str, obj: &DbObject, col: &Column) {
    let q = qualified(schema, &obj.name);
    let name = quote(&col.name);
    let full = format!("{q}.{name}");
    let target = Target::Column(schema, obj, col);
    inspect(
        dialect,
        menu,
        target,
        "Dados",
        "Visualizar valores",
        Icon::Rows3,
    );
    inspect(
        dialect,
        menu,
        target,
        "DDL",
        "Ver definição da tabela",
        Icon::FileCode,
    );
    if !matches!(
        col.data_type.as_str(),
        "CLOB" | "NCLOB" | "BLOB" | "LONG" | "LONG RAW"
    ) {
        menu.query(
            Icon::List,
            "Valores distintos",
            dialect.engine.page_sql_for(
                &format!("SELECT DISTINCT {name} FROM {q} ORDER BY 1"),
                200,
                0,
                dialect.oracle_legacy,
            ),
        );
    }
    if obj.kind == Kind::Table {
        for (kind, label) in [
            ("EDIT COLUMN", "Editar coluna…"),
            ("INDEX", "Criar índice…"),
            ("CONSTRAINT", "Criar restrição…"),
            ("FOREIGN KEY", "Criar chave estrangeira…"),
        ] {
            let mut design = Design::new(kind, Some(schema), Some(obj));
            design.column = Some(col.clone());
            menu.add(
                design.icon,
                label,
                Shortcut::None,
                Action::Design(Box::new(design)),
            );
        }
        if !col.primary_key && col.details.identity.is_empty() {
            let mode = if col.nullable { "NOT NULL" } else { "NULL" };
            menu.script(
                Icon::Wrench,
                if col.nullable {
                    "Definir NOT NULL"
                } else {
                    "Permitir NULL"
                },
                format!("ALTER TABLE {q} MODIFY ({name} {mode})"),
                true,
            );
        }
    }
    menu.common(
        &col.name,
        Some(&full),
        Some(format!("{full} · {}", col.data_type)),
    );
    if obj.kind == Kind::Table {
        menu.change_for(
            dialect,
            &col.name,
            &full,
            Some(format!("ALTER TABLE {q} RENAME COLUMN {name} TO ")),
            format!("ALTER TABLE {q} DROP COLUMN {name}"),
            false,
        );
    }
}

fn item(dialect: Dialect, menu: &mut Menu, group: Group<'_>, name: &str) {
    if matches!(group.label, "Sessões" | "Bloqueios") {
        menu.add(
            Icon::Users,
            "Gerenciador de sessões",
            Shortcut::None,
            session_item(name),
        );
        return;
    }
    menu.common(name, None, None);
    let (Some(schema), Some(parent)) = (group.schema, group.parent) else {
        return;
    };
    let table = qualified(schema, &parent.name);
    if group.label == "Procedimentos" {
        menu.script(
            Icon::Code,
            "Preparar chamada",
            format!("BEGIN\n  {table}.{}();\nEND;", quote(name)),
            false,
        );
        return;
    }
    let q = qualified(schema, name);
    let id = quote(name);
    let (rename, drop) = match group.label {
        "Restrições" | "Chaves estrangeiras" => {
            menu.script(
                Icon::Wrench,
                "Ativar e validar",
                format!("ALTER TABLE {table} ENABLE VALIDATE CONSTRAINT {id}"),
                true,
            );
            menu.script(
                Icon::Wrench,
                "Desativar restrição",
                format!("ALTER TABLE {table} DISABLE CONSTRAINT {id}"),
                true,
            );
            (
                format!("ALTER TABLE {table} RENAME CONSTRAINT {id} TO "),
                format!("ALTER TABLE {table} DROP CONSTRAINT {id}"),
            )
        }
        "Índices" => {
            menu.script(
                Icon::RefreshCw,
                "Reconstruir índice",
                format!("ALTER INDEX {q} REBUILD"),
                true,
            );
            (
                format!("ALTER INDEX {q} RENAME TO "),
                format!("DROP INDEX {q}"),
            )
        }
        "Triggers" => {
            menu.script(
                Icon::DatabaseZap,
                "Ativar trigger",
                format!("ALTER TRIGGER {q} ENABLE"),
                true,
            );
            menu.script(
                Icon::DatabaseZap,
                "Desativar trigger",
                format!("ALTER TRIGGER {q} DISABLE"),
                true,
            );
            (
                format!("ALTER TRIGGER {q} RENAME TO "),
                format!("DROP TRIGGER {q}"),
            )
        }
        _ => return,
    };
    inspect(
        dialect,
        menu,
        Target::Item(group, name),
        "DDL",
        "Ver definição",
        Icon::FileCode,
    );
    menu.change_for(
        dialect,
        name,
        &format!("{table} · {id}"),
        Some(rename),
        drop,
        false,
    );
}

pub(super) fn build(target: Target<'_>, dialect: Dialect) -> Menu {
    let mut menu = Menu::default();
    menu.script(Icon::SquareTerminal, "Nova consulta SQL", "", false);
    if !matches!(target, Target::Folder(_))
        && let Some(action) = target.inspect_for(dialect, Some("Geral"))
    {
        let has_script = matches!(&action, Action::Inspect { spec, .. } if spec.has_script());
        menu.add(
            Icon::Info,
            "Propriedades",
            Shortcut::Bound(Binding::ExplorerProperties),
            action,
        );
        if has_script {
            menu.open_script();
        }
    }
    match target {
        Target::Database(name) => {
            menu.add(
                Icon::FolderOpen,
                "Abrir arquivo SQL…",
                Shortcut::Bound(Binding::OpenFile),
                Action::OpenFile,
            );
            let mut tools = Menu::default();
            database_tools(&mut tools, dialect);
            menu.sub(Icon::Wrench, "Ferramentas", tools);
            menu.common(name, None, None);
            menu.add(
                Icon::FileText,
                "Copiar informações",
                Shortcut::Bound(Binding::ExplorerCopySql),
                Action::CopyProfile,
            );
        }
        Target::Schema(schema) => {
            if schema != "PUBLIC" {
                menu.create(Group::schema("", schema), SCHEMA);
                menu.script(
                    Icon::Wrench,
                    "Coletar estatísticas",
                    format!(
                        "BEGIN\n  DBMS_STATS.GATHER_SCHEMA_STATS(ownname => {});\nEND;",
                        literal(&quote(schema))
                    ),
                    true,
                );
            }
            inspect(
                dialect,
                &mut menu,
                target,
                "Objetos",
                "Listar objetos",
                Icon::ListTree,
            );
            menu.common(schema, Some(&quote(schema)), None);
        }
        Target::Object(schema, obj) => object(dialect, &mut menu, schema, obj),
        Target::Column(schema, obj, col) => column(dialect, &mut menu, schema, obj, col),
        Target::Item(group, name) => item(dialect, &mut menu, group, name),
        Target::Folder(group) => {
            if matches!(group.label, "Administrar" | "Serviços e instâncias") {
                database_tools(&mut menu, dialect);
            } else if group.label == "Sessões" {
                menu.add(
                    Icon::Users,
                    "Gerenciador de sessões",
                    Shortcut::None,
                    Action::Sessions(None),
                );
            } else if let Some(schema) = group.schema
                && schema != "PUBLIC"
                && let Some(kind) = child_kind(group.label, group.parent)
            {
                let design = Design::new(kind, Some(schema), group.parent);
                menu.add(
                    Icon::Plus,
                    "Criar…",
                    Shortcut::None,
                    Action::Design(Box::new(design)),
                );
            }
            if group.parent.is_some() {
                inspect(
                    dialect,
                    &mut menu,
                    target,
                    "Geral",
                    "Listar detalhes",
                    Icon::List,
                );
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

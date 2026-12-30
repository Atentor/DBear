//! A definition is one catalog query returning one SQL script. Compose the
//! same fragments for the relation, its child items and the schema tree.
mod global;
pub(crate) mod grid;

use crate::{Target, menu::literal};
use database::{DbObject, ObjectKind as Kind};

const ACL: &str = include_str!("acl.sql");
const RELATIONS: &str = include_str!("relations.sql");
const COLUMNS: &str = include_str!("columns.sql");
const ATTRIBUTES: &str = include_str!("attributes.sql");
const TABLE: &str = include_str!("table.sql");
const VIEW: &str = include_str!("view.sql");
const EXTRAS: &str = include_str!("extras.sql");
const SCRIPT: &str = include_str!("script.sql");
// A table includes its partitions. Individual items need only their declaring
// relation, even if it happens to have thousands of partitions.
const PARTITIONS: &str = "tree(oid, depth) AS (
    SELECT $oid, 0
    UNION ALL
    SELECT i.inhrelid, t.depth + 1 FROM tree t
    JOIN pg_catalog.pg_inherits i ON i.inhparent = t.oid
    JOIN pg_catalog.pg_class child ON child.oid = i.inhrelid AND child.relispartition AND child.relnamespace = ctx.namespace
)";
const SINGLE: &str = "tree(oid, depth) AS (SELECT $oid, 0)";

fn with_acl(ctes: &str) -> String {
    format!(
        r#"WITH {ctes}, {ACL}
SELECT pg_catalog.concat_ws(E'\n', o.ddl, p.ddl) AS "DDL"
FROM objects o LEFT JOIN privileges p USING (kind, identity)"#
    )
}

// Bind object names after expanding every template. A name may itself
// contain a placeholder, quotes, backslashes or a statement delimiter.
fn scoped(schema: &str, target: &str, sql: &str, name: Option<&str>) -> String {
    scoped_for(schema, target, sql, name.map(literal).as_deref())
}

fn scoped_for(schema: &str, target: &str, sql: &str, name: Option<&str>) -> String {
    scoped_in(&literal(schema), target, sql, name)
}

fn scoped_in(schema_expr: &str, target: &str, sql: &str, name: Option<&str>) -> String {
    let (prefix, body) = include_str!("scoped.sql").split_once("$schema").unwrap();
    let mut query = body
        .replace("$body", &sql.replace("$oid", "ctx.object_oid"))
        .replacen("$target", target, 1);
    if let Some(name) = name {
        query = query.replace("$name", name);
    }
    format!("{prefix}{schema_expr}{query}")
}

fn sequences(filter: &str) -> String {
    include_str!("sequence.sql").replace("$sequence_filter", filter)
}

fn indexes(roots: &str) -> String {
    include_str!("index.sql").replace("$index_roots", roots)
}

const SEQUENCE_ACL: &str = r#"'SEQUENCE' AS kind, qname AS identity, relowner AS owner_id,
    relacl AS acl, 's'::pg_catalog."char" AS acl_type, relnamespace AS namespace_id"#;

fn sequence() -> String {
    let seq = sequences("s.oid = $oid");
    with_acl(&format!(
        r#"{seq}, objects AS (
        SELECT pg_catalog.concat_ws(E'\n', creation, nullif(metadata, '')) AS ddl, {SEQUENCE_ACL}
        FROM sequence_defs
    )"#
    ))
}

// Child indexes are emitted by traversing their parent. This also skips the
// indexes PostgreSQL creates automatically for a single selected partition.
const INDEX_ROOTS: &str = "SELECT i.indexrelid AS oid FROM relations c
    JOIN pg_catalog.pg_index i ON i.indrelid = c.oid
    WHERE NOT EXISTS (SELECT FROM pg_catalog.pg_inherits h WHERE h.inhrelid = i.indexrelid)";

fn index(roots: &str) -> String {
    let indexes = indexes(roots);
    format!(
        r#"WITH RECURSIVE {indexes}
SELECT pg_catalog.concat_ws(E'\n',
    pg_catalog.string_agg(ddl, E'\n' ORDER BY depth, qname),
    pg_catalog.string_agg(attach, E'\n' ORDER BY depth DESC, qname),
    pg_catalog.string_agg(nullif(settings, ''), E'\n' ORDER BY depth, qname)) AS "DDL"
FROM index_defs HAVING pg_catalog.count(*) > 0"#
    )
}

fn relation_script(kind: Kind, column: bool) -> String {
    relation_script_for(kind, column, !column)
}

fn relation_script_for(kind: Kind, column: bool, include_partitions: bool) -> String {
    let seq = sequences("d.refobjid IN (SELECT oid FROM relations)");
    let tree = if include_partitions {
        PARTITIONS
    } else {
        SINGLE
    };
    let definitions = match kind {
        Kind::View | Kind::MaterializedView => VIEW,
        _ => TABLE,
    };
    let indexes = indexes(INDEX_ROOTS);
    // Typed tables, like views, derive their column list from another
    // definition and cannot execute an independent ADD COLUMN.
    let script = if column {
        let sql = include_str!("column.sql");
        format!(
            r#"SELECT CASE WHEN EXISTS (SELECT FROM relations WHERE reloftype <> 0)
            THEN (WITH {SCRIPT}) ELSE ({sql}) END AS "DDL""#
        )
    } else {
        format!("WITH {SCRIPT}")
    };
    format!(
        r#"WITH RECURSIVE {tree}, {RELATIONS}, {seq}, {COLUMNS}, {ATTRIBUTES}, {EXTRAS}, {definitions},
{indexes}, objects AS (
    SELECT {SEQUENCE_ACL} FROM sequence_defs
    UNION ALL SELECT 'TABLE', qname, relowner, relacl, 'r', relnamespace FROM relations
), {ACL}
SELECT * FROM ({script}) script"#
    )
}

pub(super) fn relation(schema: &str, obj: &DbObject) -> String {
    scoped(schema, &oid(obj), &relation_script(obj.kind, false), None)
}

pub(super) fn replacement(schema: &str, kind: Kind, object: u32) -> String {
    let view;
    let (catalog, namespace, filter, sql) = match kind {
        Kind::View => {
            view = format!(
                r#"WITH {SINGLE}, {RELATIONS}
SELECT pg_catalog.concat(
    'CREATE OR REPLACE ', CASE WHEN c.relpersistence = 't' THEN 'TEMPORARY ' END,
    'VIEW ', c.qname, c.options_sql, E' AS\n',
    pg_catalog.rtrim(pg_catalog.pg_get_viewdef(c.oid, false), E'; \n\r\t'), ';'
) AS "DDL" FROM relations c"#
            );
            ("pg_class", "relnamespace", "relkind = 'v'", view.as_str())
        }
        Kind::Function | Kind::Procedure => (
            "pg_proc",
            "pronamespace",
            if kind == Kind::Function {
                "prokind IN ('f','w')"
            } else {
                "prokind = 'p'"
            },
            r#"SELECT pg_catalog.rtrim(pg_catalog.pg_get_functiondef($oid), E' \r\n\t') || ';' AS "DDL""#,
        ),
        _ => unreachable!("only replaceable objects have an editable query"),
    };
    scoped(
        schema,
        &format!(
            "(SELECT oid FROM pg_catalog.{catalog} WHERE oid = {object}::pg_catalog.oid AND {namespace} = original.namespace AND {filter})"
        ),
        sql,
        None,
    )
}

fn oid(obj: &DbObject) -> String {
    oid_in_namespace(obj.kind, obj.oid, "original.namespace")
}

pub(super) fn scoped_oid(schema: &str, obj: &DbObject) -> String {
    oid_in_namespace(
        obj.kind,
        obj.oid,
        &format!(
            "(SELECT oid FROM pg_catalog.pg_namespace WHERE nspname = {})",
            literal(schema)
        ),
    )
}

fn oid_in_namespace(kind: Kind, oid: u32, namespace: &str) -> String {
    let (catalog, column) = match kind {
        Kind::Function | Kind::Procedure | Kind::Aggregate => ("pg_proc", "pronamespace"),
        Kind::DataType => ("pg_type", "typnamespace"),
        _ => ("pg_class", "relnamespace"),
    };
    format!(
        "(SELECT oid FROM pg_catalog.{catalog} WHERE oid = {oid}::pg_catalog.oid AND {column} = {namespace})"
    )
}

fn child(schema: &str, obj: &DbObject, label: &str, name: &str) -> Option<String> {
    let (target, sql) = child_script(obj.kind, oid(obj), label)?;
    Some(scoped(schema, &target, &sql, Some(name)))
}

fn child_script(kind: Kind, mut target: String, label: &str) -> Option<(String, String)> {
    let sql = match label {
        "Colunas" if matches!(kind, Kind::Table | Kind::ForeignTable) => {
            target = format!("(WITH RECURSIVE ancestors(oid, depth) AS (
                SELECT {target}, 0 UNION ALL SELECT h.inhparent, a.depth + 1 FROM ancestors a
                JOIN pg_catalog.pg_inherits h ON h.inhrelid = a.oid)
                SELECT a.oid FROM ancestors a JOIN pg_catalog.pg_attribute c ON c.attrelid = a.oid
                JOIN pg_catalog.pg_class rel ON rel.oid = a.oid AND rel.relnamespace = original.namespace WHERE c.attname = $name AND c.attislocal AND NOT c.attisdropped ORDER BY depth, a.oid LIMIT 1)");
            relation_script(kind, true)
        }
        "Colunas" => relation_script(kind, false),
        "Índices" => index("SELECT i.indexrelid AS oid FROM pg_catalog.pg_index i
            JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid WHERE i.indrelid = $oid AND c.relname = $name"),
        "Restrições" | "Chaves estrangeiras" | "Referências" => {
            let filter = if label == "Referências" {
                // Resolve the tree's regclass spelling before scoping search_path.
                format!("k.contype = 'f' AND k.confrelid = {target} AND
                    k.conrelid::pg_catalog.regclass::text || ' · ' || k.conname = $name")
            } else {
                format!("k.conrelid = {target} AND k.conname = $name")
            };
            target = format!("({})", include_str!("constraint.sql").replace("$constraint_filter", &filter));
            let indexes = index("SELECT conindid AS oid FROM pg_catalog.pg_constraint
                WHERE oid = $oid AND contype IN ('p','u','x')");
            format!(r#"WITH tree(oid, depth) AS (SELECT conrelid, 0 FROM pg_catalog.pg_constraint WHERE oid = $oid),
                {RELATIONS}, {EXTRAS}
                SELECT e.ddl AS "DDL" FROM extras e JOIN pg_catalog.pg_constraint k
                    ON k.oid = $oid AND k.conrelid = e.relid AND k.conname = e.name
                WHERE e.kind = CASE WHEN k.contype = 't' THEN 'TRIGGER' ELSE 'CONSTRAINT' END
                UNION ALL SELECT * FROM ({indexes}) backing"#)
        }
        "Triggers" | "Regras" | "Políticas" => {
            let kind = match label {
                "Triggers" => {
                    target = format!("(WITH RECURSIVE triggers AS (
                        SELECT tgrelid, tgparentid FROM pg_catalog.pg_trigger WHERE tgrelid = {target} AND tgname = $name
                        UNION ALL SELECT t.tgrelid, t.tgparentid FROM triggers s
                        JOIN pg_catalog.pg_trigger t ON t.oid = s.tgparentid)
                        SELECT tgrelid FROM triggers JOIN pg_catalog.pg_class rel ON rel.oid = tgrelid WHERE tgparentid = 0 AND rel.relnamespace = original.namespace)");
                    "TRIGGER"
                }
                "Regras" => "RULE",
                _ => "POLICY",
            };
            format!(r#"WITH {SINGLE}, {RELATIONS}, {EXTRAS}
                SELECT ddl AS "DDL" FROM extras WHERE relid = $oid AND kind = '{kind}' AND name = $name"#)
        }
        _ => return None,
    };
    Some((target, sql))
}

pub(super) fn query(target: Target<'_>) -> Option<String> {
    let sql = match target {
        Target::Object(schema, obj) => {
            let sql = object_script(obj.kind);
            return Some(scoped(schema, &oid(obj), &sql, None));
        }
        Target::Column(schema, obj, col) => return child(schema, obj, "Colunas", &col.name),
        Target::Item(group, name) => match group.parent {
            Some(obj) => return child(group.schema?, obj, group.label, name),
            None => global::query(group.label, name)?,
        },
        Target::Schema(name) => global::query("SCHEMA", name)?,
        Target::Database(name) => global::query("DATABASE", name)?,
        Target::Folder(_) => return None,
    };
    Some(format!(
        "SELECT * FROM ({}) definition;",
        sql.trim().trim_end_matches(';')
    ))
}

fn object_script(kind: Kind) -> String {
    match kind {
        Kind::Function | Kind::Procedure | Kind::Aggregate => with_acl(include_str!("routine.sql")),
        Kind::DataType => with_acl(include_str!("type.sql")),
        Kind::Sequence => sequence(),
        Kind::Index => index("SELECT $oid AS oid"),
        _ => relation_script(kind, false),
    }
}

//! Resolve grid identities against the same catalogs as the ordinary object scripts.
use super::*;
use database::ResultSet;
use std::collections::BTreeMap;

pub(crate) type Row<'a> = (usize, &'a [Option<String>]);

pub(crate) fn field<'a>(
    set: &ResultSet,
    row: &'a [Option<String>],
    column: &str,
) -> Option<&'a str> {
    row.get(
        set.columns
            .iter()
            .position(|name| name.eq_ignore_ascii_case(column))?,
    )?
    .as_deref()
}

fn first(row: &[Option<String>]) -> Option<&str> {
    row.first()?.as_deref()
}

type Selection<'a> = (
    usize,
    &'a str,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
);

fn inner_sql(query: &str) -> &str {
    query.trim().trim_end_matches(';')
}

fn batch<'a>(rows: impl Iterator<Item = Selection<'a>>, definition: &str) -> Option<String> {
    let nullable = |value: Option<&str>| value.map_or_else(|| "NULL".into(), literal);
    let values = rows
        .map(|(pos, name, detail, extra, source)| {
            format!(
                "({pos}, {}, {}, {}, {})",
                literal(name),
                nullable(detail),
                nullable(extra),
                nullable(source)
            )
        })
        .collect::<Vec<_>>()
        .join(",\n");
    (!values.is_empty()).then(|| {
        format!(
            "SELECT selection.pos, nullif(definition.\"DDL\", '') AS \"DDL\"
FROM (VALUES {values}) selection(pos, name, detail, extra, source)
LEFT JOIN LATERAL ({}) definition ON true",
            inner_sql(definition)
        )
    })
}

fn ordered(branches: impl IntoIterator<Item = String>) -> Option<String> {
    let branches = branches
        .into_iter()
        .collect::<Vec<_>>()
        .join("\nUNION ALL\n");
    if branches.is_empty() {
        return None;
    }
    // References to different columns can identify the same foreign key, and
    // a view column resolves to the definition of its containing view.
    Some(format!(
        r#"SELECT "DDL" FROM (
    SELECT DISTINCT ON ("DDL") pos, "DDL" FROM ({branches}) definitions ORDER BY "DDL", pos
) scripts ORDER BY pos;"#
    ))
}

pub(crate) fn schemas(rows: &[Row<'_>]) -> Option<String> {
    let definition = global::schema("selection.name");
    ordered(batch(names(rows), &definition))
}

pub(crate) fn tables(page: &str, set: &ResultSet, rows: &[Row<'_>]) -> Option<String> {
    let (owner, name) = if page == "Tamanho das tabelas" {
        ("schemaname", "relname")
    } else {
        ("esquema", "tabela")
    };
    let selection = rows.iter().filter_map(|&(pos, row)| {
        Some((
            pos,
            field(set, row, name)?,
            Some(field(set, row, owner)?),
            field(set, row, "OID"),
            None,
        ))
    });
    let definition = scoped_in(
        "selection.detail",
        "(SELECT c.oid FROM pg_catalog.pg_class c WHERE c.relnamespace = original.namespace
            AND c.relname = selection.name AND c.relkind IN ('r','p','f')
            AND (selection.extra IS NULL OR c.oid = selection.extra::pg_catalog.oid))",
        &object_script(Kind::Table),
        None,
    );
    ordered(batch(selection, &definition))
}

fn names<'a>(rows: &[Row<'a>]) -> impl Iterator<Item = Selection<'a>> {
    rows.iter()
        .filter_map(|&(pos, row)| Some((pos, first(row)?, None, None, None)))
}

pub(crate) fn schema_objects(
    schema: &str,
    page: &str,
    set: &ResultSet,
    rows: &[Row<'_>],
) -> Option<String> {
    let mut by_kind = BTreeMap::<_, Vec<_>>::new();
    for &(pos, row) in rows {
        let Some(name) = first(row) else { continue };
        let (kind, relkind) = match (page, field(set, row, "Tipo")) {
            ("Tabelas", _) => (Kind::Table, "'r','p','f'"),
            ("Views", _) => (Kind::View, "'v','m'"),
            ("Índices", _) => (Kind::Index, "'i','I'"),
            ("Sequências", _) => (Kind::Sequence, "'S'"),
            ("Rotinas", _) => (Kind::Function, ""),
            ("Objetos", Some("Tabela")) => (Kind::Table, "'r'"),
            ("Objetos", Some("Tabela particionada")) => (Kind::Table, "'p'"),
            ("Objetos", Some("Tabela estrangeira")) => (Kind::ForeignTable, "'f'"),
            ("Objetos", Some("View")) => (Kind::View, "'v'"),
            ("Objetos", Some("View materializada")) => (Kind::MaterializedView, "'m'"),
            ("Objetos", Some("Índice")) => (Kind::Index, "'i','I'"),
            ("Objetos", Some("Sequência")) => (Kind::Sequence, "'S'"),
            ("Objetos", Some("Tipo composto")) => (Kind::DataType, "'c'"),
            _ => continue,
        };
        let oid = field(set, row, "OID");
        by_kind
            .entry((kind, relkind))
            .or_default()
            .push((pos, name, oid, None, None));
    }
    ordered(by_kind.into_iter().filter_map(|((kind, relkind), rows)| {
        let target = if kind == Kind::Function {
            "(SELECT oid FROM pg_catalog.pg_proc WHERE oid = selection.detail::pg_catalog.oid
                AND pronamespace = original.namespace AND proname = selection.name)".into()
        } else if kind == Kind::DataType {
            "(SELECT t.oid FROM pg_catalog.pg_type t JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
                WHERE t.typnamespace = original.namespace AND t.typname = selection.name AND c.relkind = 'c')".into()
        } else {
            format!("(SELECT oid FROM pg_catalog.pg_class WHERE relnamespace = original.namespace
                AND relname = selection.name AND relkind IN ({relkind})
                AND (selection.detail IS NULL OR oid = selection.detail::pg_catalog.oid))")
        };
        let definition = scoped_for(schema, &target, &object_script(kind), None);
        batch(rows.into_iter(), &definition)
    }))
}

pub(crate) fn relation_rows(
    schema: &str,
    kind: Kind,
    oid: u32,
    page: &str,
    set: &ResultSet,
    rows: &[Row<'_>],
) -> Option<String> {
    let target = oid_in_namespace(kind, oid, "original.namespace");
    let branch = match page {
        "Permissões" => {
            let definition = scoped_for(schema, &target, PRIVILEGE, None);
            batch(
                rows.iter().filter_map(|&(pos, row)| {
                    Some((
                        pos,
                        first(row)?,
                        field(set, row, "Permissão"),
                        field(set, row, "Coluna"),
                        field(set, row, "Concedida por"),
                    ))
                }),
                &definition,
            )
        }
        "Partições" => {
            let target = format!(
                "(SELECT c.oid FROM pg_catalog.pg_inherits i
                JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
                WHERE c.relispartition AND (i.inhparent = {target} OR i.inhrelid = {target})
                    AND c.oid::pg_catalog.regclass::text = selection.name)"
            );
            let creation = scoped_for(
                schema,
                &target,
                &relation_script_for(Kind::Table, false, false),
                None,
            );
            let attachment = scoped_for(schema, &target, PARTITION, None);
            let definition = format!(
                "SELECT coalesce(({}), ({})) AS \"DDL\"",
                inner_sql(&creation),
                inner_sql(&attachment),
            );
            batch(
                rows.iter().filter_map(|&(pos, row)| {
                    Some((pos, field(set, row, "Partição")?, None, None, None))
                }),
                &definition,
            )
        }
        "Referências" | "Dependências" => {
            return dependency_rows(schema, kind, oid, page, set, rows);
        }
        _ => {
            let (target, sql) = child_script(kind, target, page)?;
            let definition = scoped_for(schema, &target, &sql, Some("selection.name"));
            batch(names(rows), &definition)
        }
    };
    ordered(branch)
}

pub(crate) fn dependency_rows(
    schema: &str,
    kind: Kind,
    oid: u32,
    page: &str,
    set: &ResultSet,
    rows: &[Row<'_>],
) -> Option<String> {
    let target = oid_in_namespace(
        kind,
        oid,
        &format!(
            "(SELECT oid FROM pg_catalog.pg_namespace WHERE nspname = {})",
            literal(schema)
        ),
    );
    let class = match kind {
        Kind::Function | Kind::Procedure | Kind::Aggregate => "pg_proc",
        Kind::DataType => "pg_type",
        _ => "pg_class",
    };
    let (selection, candidates) = if page == "Referências" {
        let selection = rows
            .iter()
            .filter_map(|&(pos, row)| {
                Some((
                    pos,
                    first(row)?,
                    field(set, row, "Coluna referenciada"),
                    None,
                    None,
                ))
            })
            .collect::<Vec<_>>();
        (selection, REFERRING.replace("$root", &target))
    } else {
        let selection = rows
            .iter()
            .filter_map(|&(pos, row)| {
                Some((pos, first(row)?, field(set, row, "Origem"), None, None))
            })
            .collect::<Vec<_>>();
        let details = if matches!(
            kind,
            Kind::Table | Kind::View | Kind::MaterializedView | Kind::ForeignTable
        ) {
            RELATION_DEPENDENCIES
        } else {
            ""
        };
        (
            selection,
            DEPENDING
                .replace("$details", details)
                .replace("$class", class)
                .replace("$root", &target),
        )
    };
    let mut definitions = Vec::new();
    for (kind, object_table, namespace_col, condition) in [
        (
            Kind::Table,
            "pg_class",
            "relnamespace",
            "child.relkind IN ('r','p','f')",
        ),
        (
            Kind::View,
            "pg_class",
            "relnamespace",
            "child.relkind IN ('v','m')",
        ),
        (
            Kind::Index,
            "pg_class",
            "relnamespace",
            "child.relkind IN ('i','I')",
        ),
        (
            Kind::Sequence,
            "pg_class",
            "relnamespace",
            "child.relkind = 'S'",
        ),
        (Kind::Function, "pg_proc", "pronamespace", "true"),
        (
            Kind::DataType,
            "pg_type",
            "typnamespace",
            "child.typtype IN ('b','c','d','e','r','m') AND child.typelem = 0",
        ),
    ] {
        let script = scoped_in("n.nspname", "child.oid", &object_script(kind), None);
        definitions.push(format!(r#"SELECT script."DDL" FROM candidates x
JOIN pg_catalog.{object_table} child ON x.classid = 'pg_catalog.{object_table}'::pg_catalog.regclass AND child.oid = x.oid
JOIN pg_catalog.pg_namespace n ON n.oid = child.{namespace_col}
CROSS JOIN LATERAL ({}) script
WHERE {condition} AND n.nspname NOT IN ('pg_catalog','information_schema')"#, inner_sql(&script)));
    }
    if page == "Referências" {
        let script = scoped_in("n.nspname", "k.oid", FOREIGN_KEY, None);
        definitions.push(format!(r#"SELECT script."DDL" FROM candidates x
JOIN pg_catalog.pg_constraint k ON k.oid = x.oid AND x.classid = 'pg_catalog.pg_constraint'::pg_catalog.regclass
JOIN pg_catalog.pg_namespace n ON n.oid = k.connamespace
CROSS JOIN LATERAL ({}) script
WHERE k.contype = 'f' AND k.conparentid = 0"#, inner_sql(&script)));
    }
    let sql = format!(
        "WITH RECURSIVE {candidates}\n{}",
        definitions.join("\nUNION ALL\n")
    );
    ordered(batch(selection.into_iter(), &sql))
}

pub(crate) fn domain_constraints(schema: &str, oid: u32, rows: &[Row<'_>]) -> Option<String> {
    let target = oid_in_namespace(Kind::DataType, oid, "original.namespace");
    let definition = scoped_for(schema, &target, DOMAIN_CONSTRAINT, None);
    ordered(batch(names(rows), &definition))
}

pub(crate) fn type_members(schema: &str, oid: u32, page: &str, rows: &[Row<'_>]) -> Option<String> {
    let target = oid_in_namespace(Kind::DataType, oid, "original.namespace");
    let sql = match page {
        "Atributos" => TYPE_ATTRIBUTE,
        "Valores" => ENUM_VALUE,
        _ => return None,
    };
    let definition = scoped_for(schema, &target, sql, None);
    ordered(batch(names(rows), &definition))
}

const DOMAIN_CONSTRAINT: &str = r#"SELECT pg_catalog.format('ALTER DOMAIN %I.%I ADD CONSTRAINT %I %s;',
    n.nspname, t.typname, c.conname, pg_catalog.pg_get_constraintdef(c.oid)) AS "DDL"
FROM pg_catalog.pg_constraint c JOIN pg_catalog.pg_type t ON t.oid = c.contypid
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
WHERE c.contypid = $oid AND c.conname = selection.name"#;

const TYPE_ATTRIBUTE: &str = r#"SELECT pg_catalog.format('ALTER TYPE %I.%I ADD ATTRIBUTE %I %s%s;',
    n.nspname, t.typname, a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod),
    CASE WHEN a.attcollation <> tp.typcollation THEN pg_catalog.format(' COLLATE %I.%I', cn.nspname, co.collname) ELSE '' END) AS "DDL"
FROM pg_catalog.pg_type t JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
JOIN pg_catalog.pg_attribute a ON a.attrelid = t.typrelid
JOIN pg_catalog.pg_type tp ON tp.oid = a.atttypid
LEFT JOIN pg_catalog.pg_collation co ON co.oid = a.attcollation
LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid = co.collnamespace
WHERE t.oid = $oid AND a.attnum > 0 AND NOT a.attisdropped AND a.attname = selection.name"#;

const ENUM_VALUE: &str = r#"SELECT pg_catalog.format('ALTER TYPE %I.%I ADD VALUE %L;',
    n.nspname, t.typname, e.enumlabel) AS "DDL"
FROM pg_catalog.pg_enum e JOIN pg_catalog.pg_type t ON t.oid = e.enumtypid
JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
WHERE e.enumtypid = $oid AND e.enumlabel = selection.name"#;

const FOREIGN_KEY: &str = r#"SELECT pg_catalog.format('ALTER TABLE %I.%I ADD CONSTRAINT %I %s;',
    n.nspname, t.relname, c.conname, pg_catalog.pg_get_constraintdef(c.oid)) AS "DDL"
FROM pg_catalog.pg_constraint c JOIN pg_catalog.pg_class t ON t.oid = c.conrelid
JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace WHERE c.oid = $oid"#;

const REFERRING: &str = r#"referrers(classid, oid) AS MATERIALIZED (
    SELECT DISTINCT CASE WHEN r.rulename = '_RETURN' THEN d.refclassid ELSE d.classid END,
           CASE WHEN r.rulename = '_RETURN' THEN r.ev_class ELSE d.objid END
    FROM pg_catalog.pg_depend d
    LEFT JOIN pg_catalog.pg_rewrite r ON d.classid = 'pg_catalog.pg_rewrite'::pg_catalog.regclass AND r.oid = d.objid
    LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
    WHERE d.refclassid = 'pg_catalog.pg_class'::pg_catalog.regclass AND d.refobjid = $root
      AND d.deptype IN ('n','P','S') AND r.ev_class IS DISTINCT FROM $root
      AND a.attname IS NOT DISTINCT FROM selection.detail
      AND CASE WHEN r.rulename = '_RETURN' THEN pg_catalog.pg_describe_object(d.refclassid, r.ev_class, 0)
               ELSE pg_catalog.pg_describe_object(d.classid, d.objid, d.objsubid) END = selection.name
), candidates(classid, oid) AS MATERIALIZED (
    SELECT classid, oid FROM referrers
    UNION
    SELECT x.classid, k.conparentid FROM candidates x
    JOIN pg_catalog.pg_constraint k ON x.classid = 'pg_catalog.pg_constraint'::pg_catalog.regclass AND k.oid = x.oid
    WHERE k.conparentid <> 0
)"#;

const DEPENDING: &str = r#"candidates(classid, oid) AS MATERIALIZED (
    SELECT DISTINCT d.refclassid, d.refobjid
    FROM pg_catalog.pg_depend d
    WHERE (d.classid = 'pg_catalog.$class'::pg_catalog.regclass AND d.objid = $root $details)
      AND pg_catalog.pg_describe_object(d.refclassid, d.refobjid, d.refobjsubid) = selection.name
      AND (selection.detail IS NULL OR pg_catalog.pg_describe_object(d.classid, d.objid, d.objsubid) = selection.detail)
)"#;

const RELATION_DEPENDENCIES: &str = r#"OR d.classid = 'pg_catalog.pg_rewrite'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_rewrite WHERE ev_class = $root)
    OR d.classid = 'pg_catalog.pg_attrdef'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_attrdef WHERE adrelid = $root)
    OR d.classid = 'pg_catalog.pg_constraint'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_constraint WHERE conrelid = $root)
    OR d.classid = 'pg_catalog.pg_trigger'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_trigger WHERE tgrelid = $root AND NOT tgisinternal)"#;

const PARTITION: &str = r#"SELECT pg_catalog.format('ALTER TABLE %I.%I ATTACH PARTITION %I.%I %s;',
    pn.nspname, p.relname, cn.nspname, c.relname, pg_catalog.pg_get_expr(c.relpartbound, c.oid)) AS "DDL"
FROM pg_catalog.pg_inherits i JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
JOIN pg_catalog.pg_namespace cn ON cn.oid = c.relnamespace
JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace
WHERE c.relispartition AND c.oid = $oid"#;

const PRIVILEGE: &str = r#"SELECT pg_catalog.format('GRANT %s%s ON TABLE %I.%I TO %s%s;',
    p.privilege_type, CASE WHEN acl.col IS NULL THEN '' ELSE pg_catalog.format(' (%I)', acl.col) END,
    n.nspname, c.relname,
    CASE WHEN p.grantee = 0 THEN 'PUBLIC' ELSE pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(p.grantee)) END,
    CASE WHEN p.is_grantable THEN ' WITH GRANT OPTION' ELSE '' END) AS "DDL"
FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
CROSS JOIN LATERAL (
    SELECT NULL::text AS col, coalesce(c.relacl, pg_catalog.acldefault('r', c.relowner)) AS grants
    UNION ALL SELECT attname, attacl FROM pg_catalog.pg_attribute
    WHERE attrelid = c.oid AND attnum > 0 AND NOT attisdropped AND attacl IS NOT NULL
) acl CROSS JOIN LATERAL pg_catalog.aclexplode(acl.grants) p
WHERE c.oid = $oid AND acl.col IS NOT DISTINCT FROM selection.extra
  AND (CASE WHEN p.grantee = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(p.grantee) END) = selection.name
  AND p.privilege_type = selection.detail AND pg_catalog.pg_get_userbyid(p.grantor) = selection.source"#;

use super::{literal, qualified};
use crate::ddl::grid::{Row, field};
use database::{ObjectKind, ResultSet};
use std::collections::HashSet;

fn metadata_kind(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "TABLE" => "TABLE",
        "VIEW" => "VIEW",
        "MATERIALIZED VIEW" => "MATERIALIZED_VIEW",
        "INDEX" => "INDEX",
        "SEQUENCE" => "SEQUENCE",
        "FUNCTION" => "FUNCTION",
        "PROCEDURE" => "PROCEDURE",
        "PACKAGE" => "PACKAGE_SPEC",
        "PACKAGE BODY" => "PACKAGE_BODY",
        "TYPE" => "TYPE_SPEC",
        "TYPE BODY" => "TYPE_BODY",
        "SYNONYM" => "SYNONYM",
        "TRIGGER" => "TRIGGER",
        "JAVA SOURCE" => "JAVA_SOURCE",
        _ => return None,
    })
}

pub fn oracle_has_object_ddl(kind: &str) -> bool {
    metadata_kind(kind).is_some()
}

/// Use the dictionary's owner, name, object type, and optional object ID.
pub fn oracle_objects_ddl<'a>(
    objects: impl IntoIterator<Item = (&'a str, &'a str, &'a str, Option<i64>)>,
) -> Option<String> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for (owner, name, kind, id) in objects {
        let metadata = metadata_kind(kind)?;
        if seen.insert((owner, name, kind, id)) {
            rows.push((owner, name, kind, metadata, id));
        }
    }
    metadata_ddl(rows.into_iter())
}

fn metadata_ddl<'a>(
    rows: impl Iterator<Item = (&'a str, &'a str, &'a str, &'static str, Option<i64>)>,
) -> Option<String> {
    let rows = rows.enumerate().map(|(pos, (owner, name, kind, metadata, id))| {
        let id = id.map_or_else(|| "CAST(NULL AS NUMBER)".into(), |id| id.to_string());
        format!("SELECT {pos} position, {} owner, {} name, {} kind, '{}' metadata, {id} object_id FROM SYS.dual",
            literal(owner), literal(name), literal(kind), metadata)
    }).collect::<Vec<_>>().join("\nUNION ALL\n");
    (!rows.is_empty()).then(|| {
        format!(
            r#"WITH selected AS ({rows}), definitions AS (
    SELECT s.position, s.metadata,
           CASE WHEN s.object_id IS NULL OR EXISTS (
               SELECT 1 FROM SYS.all_objects o WHERE o.object_id = s.object_id
                   AND o.owner = s.owner AND o.object_name = s.name AND o.object_type = s.kind
                   AND o.subobject_name IS NULL)
               THEN SYS.DBMS_METADATA.GET_DDL(s.metadata, s.name, s.owner) END AS source_sql
    FROM selected s
)
SELECT {TERMINATED} AS "DDL" FROM definitions ORDER BY position"#
        )
    })
}

// SQL and PL/SQL have different terminators in a multi-statement editor.
// Metadata can include a separate trigger state statement with no delimiter.
const TERMINATED: &str = r#"CASE
    WHEN source_sql IS NULL THEN NULL
    WHEN metadata = 'TRIGGER' AND REGEXP_LIKE(source_sql, CHR(10) || '[[:blank:]]*ALTER TRIGGER [^[:cntrl:]]+ (ENABLE|DISABLE)[;[:space:]]*$') THEN
        REGEXP_REPLACE(source_sql, '([[:space:]]*/)?' || CHR(10) || '[[:blank:]]*(ALTER TRIGGER [^[:cntrl:]]+ (ENABLE|DISABLE))[;[:space:]]*$', CHR(10) || '/' || CHR(10) || '\2;')
    WHEN metadata IN ('FUNCTION', 'PROCEDURE', 'PACKAGE_SPEC', 'PACKAGE_BODY', 'TYPE_SPEC', 'TYPE_BODY', 'TRIGGER', 'JAVA_SOURCE') THEN
        REGEXP_REPLACE(source_sql, '([[:space:]]*/)?[[:space:]]*$', '') || CHR(10) || '/'
    ELSE REGEXP_REPLACE(source_sql, '[;[:space:]]*$', '') || ';' END"#;

pub(in crate::menu) fn relation_grid_ddl(
    owner: &str,
    name: &str,
    kind: ObjectKind,
    legacy: bool,
    page: &str,
    rows: &[Row<'_>],
) -> Option<String> {
    let metadata = match page {
        "Índices" => "INDEX",
        "Triggers" => "TRIGGER",
        "Restrições" if name.is_empty() => return column_constraints_ddl(owner, rows),
        "Restrições" => "CONSTRAINT",
        "Chaves estrangeiras" => "REF_CONSTRAINT",
        "Referências" => return reference_ddl(owner, name, rows),
        "Colunas" if kind == ObjectKind::Table => return columns_ddl(owner, name, legacy, rows),
        "Colunas" | "Partições" | "Atributos" | "Procedimentos" | "Fonte" | "Comentários" => {
            let kind = match kind {
                ObjectKind::View => "VIEW",
                ObjectKind::MaterializedView => "MATERIALIZED VIEW",
                ObjectKind::Table => "TABLE",
                ObjectKind::Package => "PACKAGE",
                ObjectKind::PackageBody => "PACKAGE BODY",
                ObjectKind::DataType => "TYPE",
                ObjectKind::Index => "INDEX",
                ObjectKind::Function => "FUNCTION",
                ObjectKind::Procedure => "PROCEDURE",
                ObjectKind::Trigger => "TRIGGER",
                _ => return None,
            };
            return oracle_objects_ddl([(owner, name, kind, None)]);
        }
        _ => return None,
    };
    metadata_ddl(
        rows.iter().filter_map(|&(_, row)| {
            Some((owner, row.first()?.as_deref()?, metadata, metadata, None))
        }),
    )
}

fn row_names(rows: &[Row<'_>]) -> Option<String> {
    let rows = rows
        .iter()
        .filter_map(|&(pos, row)| {
            let name = literal(row.first()?.as_deref()?);
            Some(format!("SELECT {pos} position, {name} name FROM SYS.dual"))
        })
        .collect::<Vec<_>>()
        .join("\nUNION ALL\n");
    (!rows.is_empty()).then_some(rows)
}

fn column_constraints_ddl(owner: &str, rows: &[Row<'_>]) -> Option<String> {
    let rows = row_names(rows)?;
    let owner = literal(owner);
    Some(format!(
        r#"WITH selected AS ({rows}), definitions AS (
    SELECT s.position, 'CONSTRAINT' metadata,
           CASE WHEN c.constraint_name IS NOT NULL THEN SYS.DBMS_METADATA.GET_DDL(
               CASE c.constraint_type WHEN 'R' THEN 'REF_CONSTRAINT' ELSE 'CONSTRAINT' END,
               c.constraint_name, c.owner) END source_sql
    FROM selected s LEFT JOIN SYS.all_constraints c ON c.owner = {owner} AND c.constraint_name = s.name
) SELECT {TERMINATED} AS "DDL" FROM definitions ORDER BY position"#
    ))
}

fn reference_ddl(owner: &str, table: &str, rows: &[Row<'_>]) -> Option<String> {
    let rows = row_names(rows)?;
    let owner = literal(owner);
    let table = literal(table);
    Some(format!(
        r#"WITH selected AS ({rows}), definitions AS (
    SELECT s.position, 'REF_CONSTRAINT' metadata,
           (SELECT SYS.DBMS_METADATA.GET_DDL('REF_CONSTRAINT', c.constraint_name, c.owner)
            FROM SYS.all_constraints c JOIN SYS.all_constraints p ON p.owner = c.r_owner AND p.constraint_name = c.r_constraint_name
            WHERE p.owner = {owner} AND p.table_name = {table} AND c.constraint_type = 'R'
                AND c.owner || '.' || c.table_name || ' · ' || c.constraint_name = s.name) source_sql
    FROM selected s
) SELECT {TERMINATED} AS "DDL" FROM definitions ORDER BY position"#
    ))
}

fn columns_ddl(owner: &str, table: &str, legacy: bool, rows: &[Row<'_>]) -> Option<String> {
    let rows = row_names(rows)?;
    let qualified = literal(&qualified(owner, table));
    let owner = literal(owner);
    let table = literal(table);
    let (identity_columns, identity_join, default_on_null, identity_ddl) = if legacy {
        (
            "NULL generation_type, NULL identity_options,",
            "",
            "NULL",
            "",
        )
    } else {
        (
            "i.generation_type, i.identity_options,",
            "LEFT JOIN SYS.all_tab_identity_cols i
          ON i.owner = c.owner AND i.table_name = c.table_name AND i.column_name = c.column_name",
            "c.default_on_null",
            IDENTITY_DDL,
        )
    };
    Some(format!(
        r#"WITH selected AS ({rows}), fields AS (
    SELECT s.position, c.column_name, c.data_type, c.data_type_owner, c.char_used, c.char_length,
           c.data_length, c.data_precision, c.data_scale, c.default_length, c.nullable, c.virtual_column,
           {identity_columns} {default_on_null} default_on_null_flag, m.comments,
           CASE WHEN c.default_length BETWEEN 1 AND 4000 THEN SYS.DBMS_XMLGEN.CONVERT(
               SYS.DBMS_XMLGEN.GETXMLTYPE('SELECT data_default FROM SYS.all_tab_cols WHERE owner = '
                   || CHR(39) || REPLACE(c.owner, CHR(39), CHR(39)||CHR(39)) || CHR(39)
                   || ' AND table_name = ' || CHR(39) || REPLACE(c.table_name, CHR(39), CHR(39)||CHR(39)) || CHR(39)
                   || ' AND column_name = ' || CHR(39) || REPLACE(c.column_name, CHR(39), CHR(39)||CHR(39)) || CHR(39))
               .EXTRACT('/ROWSET/ROW/DATA_DEFAULT/text()').GETCLOBVAL(), 1) END expression
    FROM selected s LEFT JOIN SYS.all_tab_cols c ON c.owner = {owner} AND c.table_name = {table}
        AND c.column_name = s.name AND c.hidden_column = 'NO'
    LEFT JOIN SYS.all_col_comments m ON m.owner = c.owner AND m.table_name = c.table_name AND m.column_name = c.column_name
    {identity_join}
), typed AS (
    SELECT f.*,
           '"' || REPLACE(column_name, '"', '""') || '"' AS quoted_column,
           CASE WHEN data_type_owner IS NOT NULL THEN
                    '"' || REPLACE(data_type_owner, '"', '""') || '"."' || REPLACE(data_type, '"', '""') || '"'
                WHEN data_type IN ('CHAR', 'VARCHAR2') THEN data_type || '(' || char_length ||
                    CASE char_used WHEN 'C' THEN ' CHAR' ELSE ' BYTE' END || ')'
                WHEN data_type IN ('NCHAR', 'NVARCHAR2') THEN data_type || '(' || char_length || ')'
                WHEN data_type IN ('RAW', 'UROWID') THEN data_type || '(' || data_length || ')'
                WHEN data_type = 'FLOAT' AND data_precision IS NOT NULL THEN data_type || '(' || data_precision || ')'
                WHEN data_type = 'NUMBER' AND (data_precision IS NOT NULL OR data_scale IS NOT NULL) THEN
                   data_type || '(' || NVL(TO_CHAR(data_precision), '*') || NVL2(data_scale, ',' || data_scale, '') || ')'
                ELSE data_type END type_sql
    FROM fields f
)
SELECT CASE WHEN column_name IS NOT NULL
        AND (NVL(default_length, 0) <= 4000 OR generation_type IS NOT NULL)
       THEN TO_CLOB('ALTER TABLE ' || {qualified} || ' ADD (' || quoted_column || ' ' || type_sql)
       || CASE {identity_ddl}
          WHEN virtual_column = 'YES' THEN ' GENERATED ALWAYS AS (' || expression || ') VIRTUAL'
          WHEN expression IS NOT NULL THEN ' DEFAULT ' || CASE WHEN default_on_null_flag = 'YES' THEN 'ON NULL ' END || expression
       END
       || CASE WHEN nullable = 'N' AND generation_type IS NULL THEN ' NOT NULL' END || ');'
       || CASE WHEN comments IS NOT NULL THEN TO_CLOB(CHR(10) || 'COMMENT ON COLUMN ' || {qualified} || '.' || quoted_column)
             || ' IS ' || CHR(39) || REPLACE(TO_CLOB(comments), CHR(39), CHR(39) || CHR(39)) || CHR(39) || ';' END
       END AS "DDL" FROM typed ORDER BY position"#
    ))
}

const IDENTITY_DDL: &str = r#"WHEN generation_type IS NOT NULL THEN TO_CLOB(' GENERATED ' || generation_type
    || CASE WHEN generation_type = 'BY DEFAULT' AND default_on_null_flag = 'YES' THEN ' ON NULL' END
    || ' AS IDENTITY'
    || CASE WHEN identity_options IS NOT NULL THEN ' ('
        || 'START WITH ' || REGEXP_SUBSTR(identity_options, 'START WITH: *(-?[0-9]+)', 1, 1, NULL, 1)
        || ' INCREMENT BY ' || REGEXP_SUBSTR(identity_options, 'INCREMENT BY: *(-?[0-9]+)', 1, 1, NULL, 1)
        || ' MINVALUE ' || REGEXP_SUBSTR(identity_options, 'MIN_VALUE: *(-?[0-9]+)', 1, 1, NULL, 1)
        || ' MAXVALUE ' || REGEXP_SUBSTR(identity_options, 'MAX_VALUE: *(-?[0-9]+)', 1, 1, NULL, 1)
        || CASE WHEN REGEXP_LIKE(identity_options, 'CYCLE_FLAG: *Y') THEN ' CYCLE' ELSE ' NOCYCLE' END
        || CASE WHEN REGEXP_LIKE(identity_options, 'CACHE_SIZE: *[1-9]') THEN
            ' CACHE ' || REGEXP_SUBSTR(identity_options, 'CACHE_SIZE: *([0-9]+)', 1, 1, NULL, 1) ELSE ' NOCACHE' END
        || CASE WHEN REGEXP_LIKE(identity_options, 'ORDER_FLAG: *Y') THEN ' ORDER' ELSE ' NOORDER' END
        || ')' END)"#;

pub(in crate::menu) fn object_grants_ddl(
    owner: &str,
    table: &str,
    set: &ResultSet,
    rows: &[Row<'_>],
) -> Option<String> {
    let rows = rows
        .iter()
        .filter_map(|&(pos, row)| {
            Some(format!(
                "SELECT {pos} position, {} grantee, {} privilege, {} grantor FROM SYS.dual",
                literal(field(set, row, "Beneficiário")?),
                literal(field(set, row, "Privilégio")?),
                literal(field(set, row, "Concedido por")?)
            ))
        })
        .collect::<Vec<_>>()
        .join("\nUNION ALL\n");
    let qualified = literal(&qualified(owner, table));
    let owner = literal(owner);
    let table = literal(table);
    (!rows.is_empty()).then(|| format!(r#"WITH selected AS ({rows})
SELECT CASE WHEN p.privilege IS NOT NULL THEN 'GRANT ' || p.privilege || ' ON ' || {qualified} || ' TO '
          || CASE WHEN p.grantee = 'PUBLIC' THEN 'PUBLIC' ELSE '"' || REPLACE(p.grantee, '"', '""') || '"' END
          || CASE p.grantable WHEN 'YES' THEN ' WITH GRANT OPTION' END || ';' END AS "DDL"
FROM selected s LEFT JOIN SYS.all_tab_privs p ON p.table_schema = {owner} AND p.table_name = {table}
    AND p.grantee = s.grantee AND p.privilege = s.privilege AND p.grantor = s.grantor ORDER BY s.position"#))
}

#[cfg(test)]
mod tests {
    use super::oracle_objects_ddl;

    #[test]
    fn oracle_batch_preserves_identity_and_projects_clobs_after_the_union() {
        let query = oracle_objects_ddl([
            ("Owner'Schema", "A package", "PACKAGE BODY", Some(7)),
            ("OTHER", "A table", "TABLE", Some(9)),
        ])
        .unwrap();
        let (selection, definitions) = query.split_once("), definitions AS (").unwrap();
        assert!(selection.contains("'Owner''Schema' owner, 'A package' name"));
        assert!(selection.contains("'PACKAGE_BODY' metadata, 7 object_id"));
        assert!(selection.contains("'TABLE' metadata, 9 object_id"));
        assert!(!selection.contains("GET_DDL"));
        assert!(definitions.contains("o.object_id = s.object_id"));
        assert!(definitions.contains("|| CHR(10) || '/'"));
        assert!(definitions.contains("|| ';' END AS \"DDL\""));
    }

    #[test]
    fn oracle_batch_rejects_unsupported_rows() {
        assert!(
            oracle_objects_ddl([
                ("OWNER", "TABLE1", "TABLE", None),
                ("OWNER", "TABLE2", "TABLE PARTITION", None),
            ])
            .is_none()
        );
    }
}

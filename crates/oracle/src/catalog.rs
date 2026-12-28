use crate::{Operation, Result, sessions};
use database::{
    Catalog, Column, ColumnDetails, DbObject, Engine, FieldType, ObjectKind, Schema, TableOptions,
};
use oracledb::{Connection, Row};
use std::collections::BTreeMap;

const OBJECTS: &str = r#"
SELECT o.owner, o.object_name, o.object_type, o.object_id,
       t.tablespace_name, c.comments
  FROM sys.all_objects o
  LEFT JOIN sys.all_tables t ON o.object_type = 'TABLE'
        AND t.owner = o.owner AND t.table_name = o.object_name
  LEFT JOIN sys.all_tab_comments c ON o.object_type = 'TABLE'
        AND c.owner = o.owner AND c.table_name = o.object_name
 WHERE o.subobject_name IS NULL AND o.object_id IS NOT NULL
   AND o.object_name NOT LIKE 'BIN$%'
   AND o.owner IN (SELECT username FROM sys.all_users
                    WHERE oracle_maintained = 'N' OR username = SYS_CONTEXT('USERENV','CURRENT_SCHEMA'))
   AND o.object_type IN ('TABLE','MATERIALIZED VIEW','VIEW','INDEX','SEQUENCE','TYPE',
                        'FUNCTION','PROCEDURE','PACKAGE','PACKAGE BODY','TRIGGER','SYNONYM')
"#;

const COLUMNS: &str = r#"
SELECT c.owner, c.table_name, c.column_name, c.data_type, c.data_type_owner, c.data_length,
       c.char_length, c.char_used, c.data_precision, c.data_scale, c.nullable,
       c.virtual_column, i.generation_type, d.comments,
       CASE WHEN EXISTS (
          SELECT 1 FROM sys.all_cons_columns k JOIN sys.all_constraints p
            ON p.owner = k.owner AND p.constraint_name = k.constraint_name
           WHERE p.constraint_type = 'P' AND k.owner = c.owner
             AND k.table_name = c.table_name AND k.column_name = c.column_name
       ) THEN 1 ELSE 0 END AS pk, c.data_default
  FROM sys.all_tab_cols c
  LEFT JOIN sys.all_tab_identity_cols i ON i.owner = c.owner
       AND i.table_name = c.table_name AND i.column_name = c.column_name
  LEFT JOIN sys.all_col_comments d ON d.owner = c.owner
       AND d.table_name = c.table_name AND d.column_name = c.column_name
 WHERE c.hidden_column = 'NO'
   AND c.owner = :1
 ORDER BY c.owner, c.table_name, c.column_id
"#;

const CONSTRAINTS: &str = r#"
SELECT table_name, constraint_type, constraint_name, r_owner, r_constraint_name
FROM sys.all_constraints WHERE owner = :1 ORDER BY table_name, constraint_name
"#;

const SECTIONS: &[(ObjectKind, &str, &str)] = &[
    (
        ObjectKind::Index,
        "Índices",
        "SELECT table_name, index_name FROM sys.all_indexes WHERE table_owner = :1 ORDER BY index_name",
    ),
    (
        ObjectKind::Trigger,
        "Triggers",
        "SELECT table_name, trigger_name FROM sys.all_triggers WHERE table_owner = :1 AND table_name IS NOT NULL ORDER BY trigger_name",
    ),
    (
        ObjectKind::Package,
        "Procedimentos",
        "SELECT DISTINCT object_name, procedure_name FROM sys.all_procedures WHERE owner = :1 AND object_type = 'PACKAGE' AND procedure_name IS NOT NULL ORDER BY procedure_name",
    ),
];

type Objects = BTreeMap<(ObjectKind, String), DbObject>;

fn relation<'a>(objects: &'a mut Objects, name: &str) -> Option<&'a mut DbObject> {
    [
        ObjectKind::Table,
        ObjectKind::View,
        ObjectKind::MaterializedView,
    ]
    .map(|kind| (kind, name.to_owned()))
    .into_iter()
    .find(|key| objects.contains_key(key))
    .and_then(|key| objects.get_mut(&key))
}

fn kind(name: &str) -> Option<ObjectKind> {
    Some(match name {
        "TABLE" => ObjectKind::Table,
        "VIEW" => ObjectKind::View,
        "MATERIALIZED VIEW" => ObjectKind::MaterializedView,
        "INDEX" => ObjectKind::Index,
        "SEQUENCE" => ObjectKind::Sequence,
        "TYPE" => ObjectKind::DataType,
        "FUNCTION" => ObjectKind::Function,
        "PROCEDURE" => ObjectKind::Procedure,
        "PACKAGE" => ObjectKind::Package,
        "PACKAGE BODY" => ObjectKind::PackageBody,
        "TRIGGER" => ObjectKind::Trigger,
        "SYNONYM" => ObjectKind::Synonym,
        _ => return None,
    })
}

fn column_type(row: &Row, name: &str) -> Result<String> {
    let precision = row.get::<Option<u32>>(8)?;
    let scale = row.get::<Option<i32>>(9)?;
    Ok(match name {
        "VARCHAR2" | "CHAR" => {
            let (length, unit) = if row.get::<Option<&str>>(7)? == Some("C") {
                (row.get::<u32>(6)?, "CHAR")
            } else {
                (row.get::<u32>(5)?, "BYTE")
            };
            format!("{name}({length} {unit})")
        }
        "NVARCHAR2" | "NCHAR" => format!("{name}({})", row.get::<u32>(6)?),
        "RAW" => format!("RAW({})", row.get::<u32>(5)?),
        "NUMBER" => match (precision, scale) {
            (Some(p), Some(0) | None) => format!("NUMBER({p})"),
            (Some(p), Some(s)) => format!("NUMBER({p},{s})"),
            (None, Some(s)) => format!("NUMBER(*,{s})"),
            _ => name.to_owned(),
        },
        "FLOAT" => precision.map_or_else(|| name.to_owned(), |p| format!("FLOAT({p})")),
        _ => name.to_owned(),
    })
}

fn column(row: &Row) -> Result<Column> {
    let type_name: String = row.get(3)?;
    let identity = match row.get::<Option<&str>>(12)? {
        Some("ALWAYS") => "a",
        Some(_) => "d",
        None => "",
    };
    let generated = if row.get::<&str>(11)? == "YES" {
        "v"
    } else {
        ""
    };
    let default_sql = if identity.is_empty() {
        row.get::<Option<&str>>(15)?.map(|s| s.trim().to_owned())
    } else {
        None
    };
    Ok(Column {
        name: row.get(2)?,
        data_type: column_type(row, &type_name)?,
        nullable: row.get::<&str>(10)? == "Y",
        primary_key: row.get::<u32>(14)? == 1,
        details: ColumnDetails {
            type_schema: row.get::<Option<String>>(4)?.unwrap_or_default(),
            type_name,
            default_sql,
            comment: row.get::<Option<String>>(13)?.unwrap_or_default(),
            generated: generated.into(),
            identity: identity.into(),
            ..Default::default()
        },
    })
}

pub(super) fn load(conn: &Connection, op: &Operation) -> Result<Catalog> {
    let row = conn.query_row(
        "SELECT sys_context('USERENV','CURRENT_SCHEMA'), sys_context('USERENV','SESSION_USER'),
                sys_context('USERENV','CON_NAME'), sessiontimezone FROM sys.dual",
        &[],
    )?;
    let version = conn.version()?;
    let mut catalog = Catalog {
        engine: Engine::Oracle,
        default_schema: row.get(0)?,
        server_version_num: (version.0 * 10_000 + version.1 * 100 + version.2) as u32,
        ..Default::default()
    };
    catalog.sections.insert(
        "Banco".into(),
        vec![
            format!("Contêiner · {}", row.get::<String>(2)?),
            format!("Serviço · {}", conn.service_name()?),
            format!("Esquema · {}", catalog.default_schema),
        ],
    );
    catalog.sections.insert(
        "Servidor".into(),
        vec![
            format!("Oracle · {version}"),
            format!("Usuário · {}", row.get::<String>(1)?),
            format!("Fuso horário · {}", row.get::<String>(3)?),
        ],
    );
    for name in [
        "VARCHAR2",
        "NUMBER",
        "DATE",
        "TIMESTAMP",
        "CLOB",
        "BLOB",
        "CHAR",
        "NVARCHAR2",
        "NCHAR",
        "NCLOB",
        "RAW",
        "FLOAT",
        "BINARY_FLOAT",
        "BINARY_DOUBLE",
        "TIMESTAMP WITH TIME ZONE",
        "TIMESTAMP WITH LOCAL TIME ZONE",
        "INTERVAL YEAR TO MONTH",
        "INTERVAL DAY TO SECOND",
    ] {
        catalog.field_types.push(FieldType {
            name: name.into(),
            ..Default::default()
        });
    }
    if version.0 >= 23 {
        catalog.field_types.push(FieldType {
            name: "BOOLEAN".into(),
            ..Default::default()
        });
    }
    let mut schemas = BTreeMap::<String, Objects>::new();
    // A newly provisioned user can have no visible objects at all.
    schemas.entry(catalog.default_schema.clone()).or_default();
    op.check()?;
    for row in conn.query(OBJECTS, &[])? {
        op.check()?;
        let row = row?;
        let owner: String = row.get(0)?;
        let name: String = row.get(1)?;
        let Some(kind) = kind(row.get::<&str>(2)?) else {
            continue;
        };
        if kind == ObjectKind::DataType {
            catalog.field_types.push(FieldType {
                schema: owner.clone(),
                name: name.clone(),
                ..Default::default()
            });
        }
        let table_options = if kind == ObjectKind::Table {
            Some(TableOptions {
                owner: owner.clone(),
                tablespace: row.get::<Option<String>>(4)?.unwrap_or_default(),
                comment: row.get::<Option<String>>(5)?.unwrap_or_default(),
                row_security: false,
                force_security: false,
            })
        } else {
            None
        };
        schemas.entry(owner).or_default().insert(
            (kind, name.clone()),
            DbObject {
                oid: row.get(3)?,
                routine_name: matches!(kind, ObjectKind::Function | ObjectKind::Procedure)
                    .then(|| name.clone()),
                name,
                kind,
                return_type: None,
                routine_args: None,
                is_domain: false,
                ordered_set: false,
                columns: Vec::new(),
                table_options,
                size: None,
                sections: Default::default(),
            },
        );
    }
    // Keep the materialized view ID, not the backing table with the same name.
    // Bind individual visible owners to keep Oracle from doing privilege checks
    // on every column and constraint in the entire data dictionary.
    let mut keys = BTreeMap::new();
    let mut references = Vec::new();
    for (owner, objects) in &mut schemas {
        let mviews: Vec<_> = objects
            .keys()
            .filter(|(k, _)| *k == ObjectKind::MaterializedView)
            .map(|(_, name)| name.clone())
            .collect();
        for name in mviews {
            objects.remove(&(ObjectKind::Table, name));
        }
        if objects.is_empty() {
            continue;
        }
        op.check()?;
        for row in conn.query(COLUMNS, &[owner])? {
            op.check()?;
            let row = row?;
            if let Some(obj) = relation(objects, row.get(1)?) {
                obj.columns.push(column(&row)?);
            }
        }
        op.check()?;
        for row in conn.query(CONSTRAINTS, &[owner])? {
            op.check()?;
            let row = row?;
            let table: String = row.get(0)?;
            let name: String = row.get(2)?;
            let section = match row.get::<&str>(1)? {
                "P" | "U" => {
                    keys.insert((owner.clone(), name.clone()), table.clone());
                    "Restrições"
                }
                "R" => {
                    if let (Some(schema), Some(key)) =
                        (row.get::<Option<String>>(3)?, row.get::<Option<String>>(4)?)
                    {
                        references.push(((schema, key), format!("{owner}.{table} · {name}")));
                    }
                    "Chaves estrangeiras"
                }
                _ => "Restrições",
            };
            if let Some(obj) = relation(objects, &table) {
                obj.sections.entry(section.into()).or_default().push(name);
            }
        }
        for &(kind, section, sql) in SECTIONS {
            if !objects.keys().any(|(k, _)| *k == kind) {
                continue;
            }
            op.check()?;
            for row in conn.query(sql, &[owner])? {
                op.check()?;
                let row = row?;
                let obj = if kind == ObjectKind::Package {
                    objects.get_mut(&(kind, row.get(0)?))
                } else {
                    relation(objects, row.get(0)?)
                };
                if let Some(obj) = obj {
                    obj.sections
                        .entry(section.into())
                        .or_default()
                        .push(row.get(1)?);
                }
            }
        }
    }
    for (key, reference) in references {
        if let Some(table) = keys.get(&key)
            && let Some(objects) = schemas.get_mut(&key.0)
            && let Some(obj) = relation(objects, table)
        {
            obj.sections
                .entry("Referências".into())
                .or_default()
                .push(reference);
        }
    }
    catalog.schemas = schemas
        .into_iter()
        .map(|(name, objects)| Schema {
            name,
            objects: objects.into_values().collect(),
        })
        .collect();
    catalog
        .schemas
        .sort_by_key(|schema| schema.name != catalog.default_schema);
    for (section, sql) in [
        ("Papéis", "SELECT role FROM sys.session_roles ORDER BY role"),
        (
            "Espaços de tabelas",
            "SELECT tablespace_name FROM sys.user_tablespaces ORDER BY tablespace_name",
        ),
    ] {
        op.check()?;
        if let Ok(rows) = conn.query(sql, &[]) {
            for row in rows {
                catalog
                    .sections
                    .entry(section.into())
                    .or_default()
                    .push(row?.get(0)?);
            }
        }
    }
    op.check()?;
    sessions::sections(conn, &mut catalog);
    op.check()?;
    Ok(catalog)
}

use crate::dictionary::{self, Dictionary, Row};
use crate::{Operation, Result, sessions};
use database::{
    Catalog, CatalogScope, Column, ColumnDetails, DbObject, Engine, FieldType, ObjectKind, Schema,
    TableOptions,
};
use oracledb::Connection;
use std::collections::BTreeMap;

const OBJECTS: &str = r#"
SELECT o.owner, o.object_name, o.object_type, o.object_id
  FROM sys.all_objects o
 WHERE o.subobject_name IS NULL AND o.object_id IS NOT NULL
   AND o.object_name NOT LIKE 'BIN$%'
   AND o.owner IN ({owners})
   AND o.object_type IN ('TABLE','MATERIALIZED VIEW','VIEW','INDEX','SEQUENCE','TYPE',
                        'FUNCTION','PROCEDURE','PACKAGE','PACKAGE BODY','TRIGGER','SYNONYM')
"#;

const COLUMNS: &str = r#"
SELECT c.owner, c.table_name, c.column_name, c.data_type, c.data_type_owner, c.data_length,
       c.char_length, c.char_used, c.data_precision, c.data_scale, c.nullable,
       {virtual}, {identity}, d.comments,
       CASE WHEN EXISTS (
          SELECT 1 FROM sys.all_cons_columns k JOIN sys.all_constraints p
            ON p.owner = k.owner AND p.constraint_name = k.constraint_name
           WHERE p.constraint_type = 'P' AND k.owner = c.owner
             AND k.table_name = c.table_name AND k.column_name = c.column_name
       ) THEN 1 ELSE 0 END AS pk, c.data_default
  FROM sys.all_tab_cols c
  {identity_join}
  LEFT JOIN sys.all_col_comments d ON d.owner = c.owner
       AND d.table_name = c.table_name AND d.column_name = c.column_name
 WHERE c.hidden_column = 'NO'
   AND c.owner = :1
 ORDER BY c.owner, c.table_name, c.column_id
"#;

// USER_* views avoid per-row privilege checks on older servers. Bind the
// authenticated user separately: ALTER SESSION can change CURRENT_SCHEMA.
const OWN_COLUMNS: &str = r#"
SELECT USER, c.table_name, c.column_name, c.data_type, c.data_type_owner, c.data_length,
       c.char_length, c.char_used, c.data_precision, c.data_scale, c.nullable,
       {virtual}, {identity}, d.comments,
       CASE WHEN EXISTS (
          SELECT 1 FROM sys.user_cons_columns k JOIN sys.user_constraints p
            ON p.constraint_name = k.constraint_name
           WHERE p.constraint_type = 'P'
             AND k.table_name = c.table_name AND k.column_name = c.column_name
       ) THEN 1 ELSE 0 END AS pk, c.data_default
  FROM sys.user_tab_cols c
  LEFT JOIN sys.user_col_comments d ON d.table_name = c.table_name AND d.column_name = c.column_name
 WHERE c.hidden_column = 'NO' AND USER = :1
 ORDER BY c.table_name,c.column_id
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
        "SELECT DISTINCT object_name, procedure_name FROM sys.all_procedures WHERE owner = :1 AND procedure_name IS NOT NULL ORDER BY procedure_name",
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
            let (length, unit) = if row.get::<Option<String>>(7)?.as_deref() == Some("C") {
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
    let identity = match row.get::<Option<String>>(12)?.as_deref() {
        Some("ALWAYS") => "a",
        Some(_) => "d",
        None => "",
    };
    let generated = if row.get::<String>(11)? == "YES" {
        "v"
    } else {
        ""
    };
    let default_sql = if identity.is_empty() {
        row.get::<Option<String>>(15)?.map(|s| s.trim().to_owned())
    } else {
        None
    };
    Ok(Column {
        name: row.get(2)?,
        data_type: column_type(row, &type_name)?,
        nullable: row.get::<String>(10)? == "Y",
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

pub(super) fn load(conn: &Connection, op: &Operation, scope: CatalogScope) -> Result<Catalog> {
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
    populate(Dictionary::Native(conn), op, &mut catalog, &scope)?;
    if matches!(scope, CatalogScope::Full | CatalogScope::Sections) {
        sessions::sections(conn, &mut catalog);
    }
    op.check()?;
    Ok(catalog)
}

pub(super) fn oracle_type(kind: ObjectKind) -> &'static str {
    match kind {
        ObjectKind::Table => "TABLE",
        ObjectKind::View => "VIEW",
        ObjectKind::Index => "INDEX",
        ObjectKind::MaterializedView => "MATERIALIZED VIEW",
        ObjectKind::DataType => "TYPE",
        ObjectKind::Function => "FUNCTION",
        ObjectKind::Procedure => "PROCEDURE",
        ObjectKind::Sequence => "SEQUENCE",
        ObjectKind::Trigger => "TRIGGER",
        ObjectKind::Synonym => "SYNONYM",
        ObjectKind::Package => "PACKAGE",
        ObjectKind::PackageBody => "PACKAGE BODY",
        _ => "UNSUPPORTED",
    }
}

/// Scope the dictionary query before ordering (including the LONG data_default).
fn by_object<'a>(sql: &'a str, column: &str, name: Option<&str>) -> std::borrow::Cow<'a, str> {
    if name.is_none() {
        return sql.into();
    }
    let (query, order) = sql.split_at(sql.find("ORDER BY").unwrap_or(sql.len()));
    format!("{query} AND {column} = :2 {order}").into()
}

pub(crate) fn populate(
    conn: Dictionary<'_>,
    op: &Operation,
    catalog: &mut Catalog,
    scope: &CatalogScope,
) -> Result<()> {
    let major = conn.major()?;
    let app_user = if major >= 12 {
        "oracle_maintained = 'N'"
    } else {
        // Before ORACLE_MAINTAINED there is no dictionary flag for supplied schemas.
        "username NOT IN ('SYS','SYSTEM','XDB','CTXSYS','MDSYS','ORDSYS','ORDDATA','ORDPLUGINS','OLAPSYS','SYSMAN','DBSNMP','OUTLN','WMSYS','EXFSYS','DMSYS','TSMSYS','DIP','ANONYMOUS','FLOWS_FILES','APEX_PUBLIC_USER','ORACLE_OCM','SI_INFORMTN_SCHEMA','PERFSTAT') AND username NOT LIKE 'APEX\\_%' ESCAPE '\\' AND username NOT LIKE 'FLOWS\\_%' ESCAPE '\\'"
    };
    let user_sql = format!(
        "SELECT username FROM sys.all_users WHERE ({app_user}) OR username = SYS_CONTEXT('USERENV','CURRENT_SCHEMA')"
    );
    let owners = match scope {
        CatalogScope::Group(owner, _) | CatalogScope::Object(owner, ..) => vec![owner.clone()],
        CatalogScope::Sections | CatalogScope::Sizes(_) => vec![],
        _ => conn
            .query(&user_sql, &[])?
            .map(|r| r?.get::<String>(0))
            .collect::<Result<Vec<_>>>()?,
    };
    if matches!(scope, CatalogScope::Roots) {
        catalog.schemas = owners
            .into_iter()
            .map(|name| Schema {
                name,
                objects: Vec::new(),
            })
            .collect();
        catalog.schemas.sort_by(|a, b| {
            (a.name != catalog.default_schema, &a.name)
                .cmp(&(b.name != catalog.default_schema, &b.name))
        });
        return Ok(());
    }
    let single = match scope {
        CatalogScope::Object(_, _, _, name) => Some(name.as_str()),
        _ => None,
    };
    let columns_sql = dictionary::columns_sql(COLUMNS, major);
    let connected_user = if major < 12 && (single.is_some() || *scope == CatalogScope::Full) {
        Some(
            conn.query("SELECT USER FROM sys.dual", &[])?
                .next()
                .transpose()?
                .ok_or("Usuário Oracle indisponível.")?
                .get::<String>(0)?,
        )
    } else {
        None
    };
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
    if major >= 23 {
        catalog.field_types.push(FieldType {
            name: "BOOLEAN".into(),
            ..Default::default()
        });
    }
    let mut schemas = BTreeMap::<String, Objects>::new();
    // A newly provisioned user can have no visible objects at all.
    schemas.entry(catalog.default_schema.clone()).or_default();
    op.check()?;
    // Bind owners before walking ALL_OBJECTS. Older optimizer versions can
    // otherwise evaluate visibility and comment joins for the entire dictionary.
    for group in owners.chunks(32) {
        let binds = (1..=group.len())
            .map(|i| format!(":{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let mut names = group.iter().map(String::as_str).collect::<Vec<_>>();
        let mut objects_sql = OBJECTS.replace("{owners}", &binds);
        if let CatalogScope::Group(_, requested) | CatalogScope::Object(_, requested, ..) = scope {
            objects_sql.push_str(" AND o.object_type = :2");
            names.push(oracle_type(*requested));
            if *requested == ObjectKind::Table {
                objects_sql.push_str(" AND NOT EXISTS (SELECT 1 FROM sys.all_mviews m WHERE m.owner=o.owner AND m.mview_name=o.object_name)");
            }
            if let Some(name) = single {
                objects_sql.push_str(" AND o.object_name = :3");
                names.push(name);
            }
        }
        for row in conn.query(&objects_sql, &names)? {
            op.check()?;
            let row = row?;
            let owner: String = row.get(0)?;
            if let CatalogScope::Object(_, _, oid, _) = scope
                && row.get::<u32>(3)? != *oid
            {
                continue;
            }
            let name: String = row.get(1)?;
            let Some(kind) = kind(&row.get::<String>(2)?) else {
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
                    tablespace: String::new(),
                    comment: String::new(),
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
        if objects.is_empty() || matches!(scope, CatalogScope::Names | CatalogScope::Group(..)) {
            continue;
        }
        op.check()?;
        let mut args = vec![owner.as_str()];
        args.extend(single);
        let own = connected_user.as_ref() == Some(owner);
        if objects.keys().any(|(kind, _)| *kind == ObjectKind::Table) {
            for (sql, is_comment) in [
                (
                    if own {
                        "SELECT table_name,tablespace_name FROM sys.user_tables WHERE USER=:1"
                    } else {
                        "SELECT table_name,tablespace_name FROM sys.all_tables WHERE owner=:1"
                    },
                    false,
                ),
                (
                    if own {
                        "SELECT table_name,comments FROM sys.user_tab_comments WHERE USER=:1 AND comments IS NOT NULL"
                    } else {
                        "SELECT table_name,comments FROM sys.all_tab_comments WHERE owner=:1 AND comments IS NOT NULL"
                    },
                    true,
                ),
            ] {
                for row in conn.query(&by_object(sql, "table_name", single), &args)? {
                    op.check()?;
                    let row = row?;
                    if let Some(options) = objects
                        .get_mut(&(ObjectKind::Table, row.get(0)?))
                        .and_then(|o| o.table_options.as_mut())
                    {
                        let value = row.get::<Option<String>>(1)?.unwrap_or_default();
                        if is_comment {
                            options.comment = value;
                        } else {
                            options.tablespace = value;
                        }
                    }
                }
            }
        }
        let relations = objects.keys().any(|(k, _)| {
            matches!(
                k,
                ObjectKind::Table | ObjectKind::View | ObjectKind::MaterializedView
            )
        });
        if relations {
            let own_sql;
            let sql = if own {
                own_sql = dictionary::columns_sql(OWN_COLUMNS, major);
                &own_sql
            } else {
                &columns_sql
            };
            for row in conn.query(&by_object(sql, "c.table_name", single), &args)? {
                op.check()?;
                let row = row?;
                if let Some(obj) = relation(objects, &row.get::<String>(1)?) {
                    obj.columns.push(column(&row)?);
                }
            }
            op.check()?;
            let constraints = if own {
                "SELECT table_name, constraint_type, constraint_name, r_owner, r_constraint_name FROM sys.user_constraints WHERE owner = :1 ORDER BY table_name, constraint_name"
            } else {
                CONSTRAINTS
            };
            for row in conn.query(&by_object(constraints, "table_name", single), &args)? {
                op.check()?;
                let row = row?;
                let table: String = row.get(0)?;
                let name: String = row.get(2)?;
                let section = match row.get::<String>(1)?.as_str() {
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
            if let Some(name) = single {
                // The reverse edge may point into a different schema.
                for row in conn.query("SELECT c.owner, c.table_name, c.constraint_name FROM sys.all_constraints c
                JOIN sys.all_constraints p ON p.owner = c.r_owner AND p.constraint_name = c.r_constraint_name
                WHERE p.owner = :1 AND p.table_name = :2 AND c.constraint_type = 'R'
                ORDER BY c.owner, c.table_name, c.constraint_name", &args)? {
                op.check()?;
                let row = row?;
                if let Some(obj) = relation(objects, name) {
                    obj.sections.entry("Referências".into()).or_default().push(format!("{}.{} · {}", row.get::<String>(0)?, row.get::<String>(1)?, row.get::<String>(2)?));
                }
            }
                references.clear();
            }
        }
        for &(kind, section, sql) in SECTIONS {
            if !objects.keys().any(|(k, _)| *k == kind)
                && !(relations && kind != ObjectKind::Package)
            {
                continue;
            }
            op.check()?;
            let sql = if own && kind == ObjectKind::Index {
                "SELECT table_name, index_name FROM sys.user_indexes WHERE table_owner=:1 ORDER BY index_name"
            } else {
                sql
            };
            let column = if kind == ObjectKind::Package {
                "object_name"
            } else {
                "table_name"
            };
            for row in conn.query(&by_object(sql, column, single), &args)? {
                op.check()?;
                let row = row?;
                let obj = if kind == ObjectKind::Package {
                    objects.get_mut(&(kind, row.get(0)?))
                } else {
                    relation(objects, &row.get::<String>(0)?)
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
    if !matches!(scope, CatalogScope::Full | CatalogScope::Sections) {
        return Ok(());
    }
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
    Ok(())
}

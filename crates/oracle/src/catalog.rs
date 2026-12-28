use crate::dictionary::{self, Dictionary, Row};
use crate::{Failure, Operation, Result};
use database::{
    Catalog, CatalogScope, Column, ColumnDetails, DbObject, Engine, FieldType, ObjectKind, Schema,
    TableOptions,
};
use oracledb::Connection;
use std::collections::BTreeMap;
use trace::{CatalogReader, catalog_log};

mod search;
pub(crate) mod trace;

fn objects_query<'a>(
    owners: &'a [String],
    scope: &'a CatalogScope,
    user: &str,
) -> (&'static str, String, Vec<&'a str>) {
    let mut args = owners.iter().map(String::as_str).collect::<Vec<_>>();
    let (label, mut sql) = if owners.len() == 1 && owners[0] == user {
        ("USER_OBJECTS", "SELECT USER, o.object_name, o.object_type, o.object_id FROM sys.user_objects o WHERE USER = :1".into())
    } else {
        let filter = if owners.len() == 1 {
            "= :1".into()
        } else {
            let binds = (1..=owners.len())
                .map(|i| format!(":{i}"))
                .collect::<Vec<_>>()
                .join(",");
            format!("IN ({binds})")
        };
        (
            "ALL_OBJECTS",
            format!(
                "SELECT o.owner, o.object_name, o.object_type, o.object_id FROM sys.all_objects o WHERE o.owner {filter}"
            ),
        )
    };
    sql.push_str(" AND o.subobject_name IS NULL AND o.object_id IS NOT NULL AND o.object_name NOT LIKE 'BIN$%'");
    if let CatalogScope::Group(_, kind) | CatalogScope::Object(_, kind, ..) = scope {
        args.push(oracle_type(*kind));
        // Exclude backing tables in memory. A correlated ALL_MVIEWS lookup
        // for every table is costly on 11g.
        if *kind == ObjectKind::Table {
            sql.push_str(" AND o.object_type IN (:2, 'MATERIALIZED VIEW')");
        } else {
            sql.push_str(" AND o.object_type = :2");
        }
        if let CatalogScope::Object(_, _, _, name) = scope {
            sql.push_str(" AND o.object_name = :3");
            args.push(name);
        }
    } else {
        sql.push_str(
            " AND o.object_type IN ('TABLE','MATERIALIZED VIEW','VIEW','INDEX','SEQUENCE','TYPE',
                        'FUNCTION','PROCEDURE','PACKAGE','PACKAGE BODY','TRIGGER','SYNONYM')",
        );
    }
    (label, sql, args)
}

const COLUMNS: &str = r#"
SELECT c.table_name, c.column_name, c.data_type, c.data_type_owner, c.data_length,
       c.char_length, c.char_used, c.data_precision, c.data_scale, c.nullable,
       {virtual}, {identity}, d.comments, c.data_default
  FROM sys.all_tab_cols c
  {identity_join}
  LEFT JOIN sys.all_col_comments d ON d.owner = c.owner
       AND d.table_name = c.table_name AND d.column_name = c.column_name
 WHERE c.hidden_column = 'NO' AND c.owner = :1
 ORDER BY c.table_name, c.column_id
"#;

const OWN_COLUMNS: &str = r#"
SELECT c.table_name, c.column_name, c.data_type, c.data_type_owner, c.data_length,
       c.char_length, c.char_used, c.data_precision, c.data_scale, c.nullable,
       {virtual}, {identity}, d.comments, c.data_default
  FROM sys.user_tab_cols c
  {identity_join}
  LEFT JOIN sys.user_col_comments d ON d.table_name = c.table_name AND d.column_name = c.column_name
 WHERE c.hidden_column = 'NO' AND USER = :1
 ORDER BY c.table_name, c.column_id
"#;

// Collect PK columns while reading the constraints, instead of running
// a correlated EXISTS against two views once for every column.
const CONSTRAINTS: &str = r#"
SELECT p.table_name, p.constraint_type, p.constraint_name, p.r_owner, p.r_constraint_name, k.column_name
  FROM sys.{view}_constraints p
  LEFT JOIN sys.{view}_cons_columns k ON p.constraint_type = 'P'
       AND k.owner = p.owner AND k.table_name = p.table_name AND k.constraint_name = p.constraint_name
 WHERE p.owner = :1
 ORDER BY p.table_name, p.constraint_name
"#;

type Objects = BTreeMap<ObjectKind, BTreeMap<String, DbObject>>;

const RELATIONS: [ObjectKind; 3] = [
    ObjectKind::Table,
    ObjectKind::View,
    ObjectKind::MaterializedView,
];

fn relation<'a>(objects: &'a mut Objects, name: &str) -> Option<&'a mut DbObject> {
    let kind = RELATIONS
        .into_iter()
        .find(|k| objects.get(k).is_some_and(|group| group.contains_key(name)))?;
    objects.get_mut(&kind)?.get_mut(name)
}

fn remove_backing_tables(objects: &mut Objects, scope: &CatalogScope) {
    if let Some(views) = objects.remove(&ObjectKind::MaterializedView) {
        if let Some(tables) = objects.get_mut(&ObjectKind::Table) {
            for name in views.keys() {
                tables.remove(name);
            }
            if tables.is_empty() {
                objects.remove(&ObjectKind::Table);
            }
        }
        if !matches!(
            scope,
            CatalogScope::Group(_, ObjectKind::Table)
                | CatalogScope::Object(_, ObjectKind::Table, ..)
        ) {
            objects.insert(ObjectKind::MaterializedView, views);
        }
    }
}

fn identity(owner: &str, kind: ObjectKind, name: String, oid: u32) -> DbObject {
    let table_options = if kind == ObjectKind::Table {
        Some(TableOptions {
            owner: owner.into(),
            tablespace: String::new(),
            comment: String::new(),
            row_security: false,
            force_security: false,
        })
    } else {
        None
    };
    DbObject {
        oid,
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
    }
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
    let precision = row.get::<Option<u32>>(7)?;
    let scale = row.get::<Option<i32>>(8)?;
    Ok(match name {
        "VARCHAR2" | "CHAR" => {
            let (length, unit) = if row.get::<Option<String>>(6)?.as_deref() == Some("C") {
                (row.get::<u32>(5)?, "CHAR")
            } else {
                (row.get::<u32>(4)?, "BYTE")
            };
            format!("{name}({length} {unit})")
        }
        "NVARCHAR2" | "NCHAR" => format!("{name}({})", row.get::<u32>(5)?),
        "RAW" => format!("RAW({})", row.get::<u32>(4)?),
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
    let type_name: String = row.get(2)?;
    let identity = match row.get::<Option<String>>(11)?.as_deref() {
        Some("ALWAYS") => "a",
        Some(_) => "d",
        None => "",
    };
    let generated = if row.get::<String>(10)? == "YES" {
        "v"
    } else {
        ""
    };
    let default_sql = if identity.is_empty() {
        row.get::<Option<String>>(13)?.map(|s| s.trim().to_owned())
    } else {
        None
    };
    Ok(Column {
        name: row.get(1)?,
        data_type: column_type(row, &type_name)?,
        nullable: row.get::<String>(9)? == "Y",
        primary_key: false,
        details: ColumnDetails {
            type_schema: row.get::<Option<String>>(3)?.unwrap_or_default(),
            type_name,
            default_sql,
            comment: row.get::<Option<String>>(12)?.unwrap_or_default(),
            generated: generated.into(),
            identity: identity.into(),
            ..Default::default()
        },
    })
}

pub(super) fn load(conn: &Connection, op: &Operation, scope: CatalogScope) -> Result<Catalog> {
    let log = catalog_log();
    let mut reader = CatalogReader {
        conn: Dictionary::Native(conn),
        op,
        user: "",
        log: log.as_ref(),
    };
    let row = reader.context(
        "SELECT sys_context('USERENV','CURRENT_SCHEMA'), sys_context('USERENV','SESSION_USER'),
                sys_context('USERENV','CON_NAME'), sessiontimezone FROM sys.dual",
    )?;
    let user = row.get::<String>(1)?;
    reader.user = &user;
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
            format!("Usuário · {user}"),
            format!("Fuso horário · {}", row.get::<String>(3)?),
        ],
    );
    populate(reader, &mut catalog, &scope)?;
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

impl CatalogReader<'_> {
    pub(crate) fn context(self, sql: &str) -> Result<Row> {
        self.query("SYS_CONTEXT", sql, &[])?
            .collect::<Result<Vec<_>>>()?
            .pop()
            .ok_or_else(|| "Contexto Oracle indisponível.".into())
    }
}

pub(crate) fn populate(
    reader: CatalogReader<'_>,
    catalog: &mut Catalog,
    scope: &CatalogScope,
) -> Result<()> {
    if let CatalogScope::Search(needle, owners) = scope {
        return search::populate(reader, catalog, owners, needle);
    }
    let major = (catalog.server_version_num / 10_000) as i32;
    if matches!(
        scope,
        CatalogScope::Roots | CatalogScope::Names | CatalogScope::Full
    ) {
        field_types(catalog, major);
    }
    let owners = match scope {
        CatalogScope::Group(owner, _) | CatalogScope::Object(owner, ..) => vec![owner.clone()],
        CatalogScope::Sections | CatalogScope::Sizes(_) => vec![],
        _ => reader
            .query("ALL_USERS", &user_sql(major), &[])?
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
    let mut schemas = BTreeMap::<String, Objects>::new();
    // A newly provisioned user can have no visible objects at all.
    schemas.entry(catalog.default_schema.clone()).or_default();
    if matches!(scope, CatalogScope::Names) {
        for owner in &owners {
            schemas.entry(owner.clone()).or_default();
        }
    }
    // Bind owners before walking ALL_OBJECTS. Older optimizer versions can
    // otherwise evaluate visibility and comment joins for the entire dictionary.
    for group in owners.chunks(32) {
        let (label, sql, args) = objects_query(group, scope, reader.user);
        for row in reader.query(label, &sql, &args)? {
            let row = row?;
            let owner: String = row.get(0)?;
            let name: String = row.get(1)?;
            let Some(kind) = kind(&row.get::<String>(2)?) else {
                continue;
            };
            let oid = row.get::<u32>(3)?;
            if let CatalogScope::Object(_, requested, current_id, _) = scope
                && kind == *requested
                && oid != *current_id
            {
                continue;
            }
            if kind == ObjectKind::DataType {
                catalog.field_types.push(FieldType {
                    schema: owner.clone(),
                    name: name.clone(),
                    ..Default::default()
                });
            }
            let object = identity(&owner, kind, name.clone(), oid);
            schemas
                .entry(owner)
                .or_default()
                .entry(kind)
                .or_default()
                .insert(name, object);
        }
    }

    let mut keys = BTreeMap::new();
    let mut references = Vec::new();
    for (owner, objects) in &mut schemas {
        remove_backing_tables(objects, scope);
        if objects.is_empty() || matches!(scope, CatalogScope::Names | CatalogScope::Group(..)) {
            continue;
        }
        let mut args = vec![owner.as_str()];
        args.extend(single);
        let own = reader.user == owner;
        if let Some(tables) = objects.get_mut(&ObjectKind::Table) {
            let (label, sql) = if own {
                (
                    "USER_TABLES + USER_TAB_COMMENTS",
                    "SELECT t.table_name, t.tablespace_name, d.comments FROM sys.user_tables t
                  LEFT JOIN sys.user_tab_comments d ON d.table_name = t.table_name WHERE USER = :1",
                )
            } else {
                ("ALL_TABLES + ALL_TAB_COMMENTS",
                 "SELECT t.table_name, t.tablespace_name, d.comments FROM sys.all_tables t
                  LEFT JOIN sys.all_tab_comments d ON d.owner = t.owner AND d.table_name = t.table_name WHERE t.owner = :1")
            };
            for row in reader.query(label, &by_object(sql, "t.table_name", single), &args)? {
                let row = row?;
                if let Some(options) = tables
                    .get_mut(&row.get::<String>(0)?)
                    .and_then(|o| o.table_options.as_mut())
                {
                    options.tablespace = row.get::<Option<String>>(1)?.unwrap_or_default();
                    options.comment = row.get::<Option<String>>(2)?.unwrap_or_default();
                }
            }
        }
        let relations = RELATIONS.iter().any(|k| objects.contains_key(k));
        if relations {
            let (label, template) = if own {
                ("USER_TAB_COLS", OWN_COLUMNS)
            } else {
                ("ALL_TAB_COLS", COLUMNS)
            };
            let sql = dictionary::scoped_columns_sql(template, major, own);
            for row in reader.query(label, &by_object(&sql, "c.table_name", single), &args)? {
                let row = row?;
                if let Some(obj) = relation(objects, &row.get::<String>(0)?) {
                    obj.columns.push(column(&row)?);
                }
            }
            let label = if own {
                "USER_CONSTRAINTS + USER_CONS_COLUMNS"
            } else {
                "ALL_CONSTRAINTS + ALL_CONS_COLUMNS"
            };
            let constraints = CONSTRAINTS.replace("{view}", if own { "user" } else { "all" });
            for row in reader.query(
                label,
                &by_object(&constraints, "p.table_name", single),
                &args,
            )? {
                let row = row?;
                let table: String = row.get(0)?;
                let name: String = row.get(2)?;
                let Some(obj) = relation(objects, &table) else {
                    continue;
                };
                let section = match row.get::<String>(1)?.as_str() {
                    "P" | "U" => {
                        if let Some(column) = row.get::<Option<String>>(5)?
                            && let Some(col) = obj.columns.iter_mut().find(|c| c.name == column)
                        {
                            col.primary_key = true;
                        }
                        // A composite primary key still has only one explorer entry.
                        if keys.insert((owner.clone(), name.clone()), table).is_some() {
                            continue;
                        }
                        "Restrições"
                    }
                    "R" => {
                        if single.is_none()
                            && let (Some(schema), Some(key)) =
                                (row.get::<Option<String>>(3)?, row.get::<Option<String>>(4)?)
                        {
                            references.push(((schema, key), format!("{owner}.{table} · {name}")));
                        }
                        "Chaves estrangeiras"
                    }
                    _ => "Restrições",
                };
                obj.sections.entry(section.into()).or_default().push(name);
            }
            if let Some(name) = single
                && let Some(obj) = relation(objects, name)
            {
                incoming_references(reader, owner, keys.keys().map(|(_, k)| k.as_str()), obj)?;
            }
        }
        children(reader, &args, single, own, relations, objects)?;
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
            objects: objects
                .into_values()
                .flat_map(BTreeMap::into_values)
                .collect(),
        })
        .collect();
    catalog
        .schemas
        .sort_by_key(|schema| schema.name != catalog.default_schema);
    if !matches!(scope, CatalogScope::Full | CatalogScope::Sections) {
        return Ok(());
    }

    sections(reader, catalog, major)
}

fn sections(reader: CatalogReader<'_>, catalog: &mut Catalog, major: i32) -> Result<()> {
    // Monitoring and administrative grants are optional. Timeouts and broken
    // connections must fail the refresh, so the UI keeps the previous snapshot.
    let labels = |label, sql: &str| -> Result<Option<Vec<String>>> {
        let result = reader.query(label, sql, &[]).and_then(|rows| {
            rows.map(|r| r?.get::<String>(0))
                .collect::<Result<Vec<_>>>()
        });
        match result {
            Err(Failure::Oci(e)) if matches!(e.oci_code(), Some(942 | 1031)) => Ok(None),
            Err(Failure::Driver(e)) if matches!(e.db_error_code(), Some(942 | 1031)) => Ok(None),
            other => other.map(Some),
        }
    };
    for (label, section, sql) in [
        (
            "SESSION_ROLES",
            "Papéis",
            "SELECT role FROM sys.session_roles ORDER BY role",
        ),
        (
            "USER_TABLESPACES",
            "Espaços de tabelas",
            "SELECT tablespace_name FROM sys.user_tablespaces ORDER BY tablespace_name",
        ),
    ] {
        if let Some(names) = labels(label, sql)? {
            catalog.sections.insert(section.into(), names);
        }
    }
    // Catalog access must continue to work without monitoring privileges.
    let container = if major >= 12 {
        "AND con_id = TO_NUMBER(SYS_CONTEXT('USERENV','CON_ID'))"
    } else {
        ""
    };
    for (label, section, condition) in [
        ("V$SESSION · sessões", "Sessões", "1=1"),
        (
            "V$SESSION · bloqueios",
            "Bloqueios",
            "blocking_session IS NOT NULL",
        ),
    ] {
        let sql = format!(
            "SELECT label FROM (SELECT sid || ' · ' || username || ' · ' || status AS label FROM sys.v_$session
            WHERE type='USER' AND username IS NOT NULL {container} AND {condition} ORDER BY sid) WHERE ROWNUM <= 500"
        );
        let Some(names) = labels(label, &sql)? else {
            break;
        };
        catalog.sections.insert(section.into(), names);
    }
    reader.op.check()
}

fn user_sql(major: i32) -> String {
    let app_user = if major >= 12 {
        "oracle_maintained = 'N'"
    } else {
        // Before ORACLE_MAINTAINED there is no dictionary flag for supplied schemas.
        "username NOT IN ('SYS','SYSTEM','XDB','CTXSYS','MDSYS','ORDSYS','ORDDATA','ORDPLUGINS','OLAPSYS','SYSMAN','DBSNMP','OUTLN','WMSYS','EXFSYS','DMSYS','TSMSYS','DIP','ANONYMOUS','FLOWS_FILES','APEX_PUBLIC_USER','ORACLE_OCM','SI_INFORMTN_SCHEMA','PERFSTAT') AND username NOT LIKE 'APEX\\_%' ESCAPE '\\' AND username NOT LIKE 'FLOWS\\_%' ESCAPE '\\'"
    };
    format!(
        "SELECT username FROM sys.all_users WHERE ({app_user}) OR username = SYS_CONTEXT('USERENV','CURRENT_SCHEMA')"
    )
}

fn incoming_references<'a>(
    reader: CatalogReader<'_>,
    owner: &str,
    keys: impl Iterator<Item = &'a str>,
    obj: &mut DbObject,
) -> Result<()> {
    // Reverse references may be in another schema. Bind the keys we
    // already fetched instead of joining ALL_CONSTRAINTS to itself.
    let parent_keys = keys.collect::<Vec<_>>();
    for chunk in parent_keys.chunks(32) {
        let binds = (2..=chunk.len() + 1)
            .map(|i| format!(":{i}"))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!("SELECT owner, table_name, constraint_name FROM sys.all_constraints
                                      WHERE constraint_type = 'R' AND r_owner = :1 AND r_constraint_name IN ({binds})");
        let mut params = vec![owner];
        params.extend_from_slice(chunk);
        for row in reader.query("ALL_CONSTRAINTS · referências", &sql, &params)? {
            let row = row?;
            obj.sections
                .entry("Referências".into())
                .or_default()
                .push(format!(
                    "{}.{} · {}",
                    row.get::<String>(0)?,
                    row.get::<String>(1)?,
                    row.get::<String>(2)?
                ));
        }
    }
    if let Some(labels) = obj.sections.get_mut("Referências") {
        labels.sort();
    }
    Ok(())
}

fn children(
    reader: CatalogReader<'_>,
    args: &[&str],
    single: Option<&str>,
    own: bool,
    relations: bool,
    objects: &mut Objects,
) -> Result<()> {
    // Index and trigger owners can differ from the table owner. Reading
    // USER_* here would silently lose accessible cross-owner children.
    if relations {
        for (label, section, sql) in [
            (
                "ALL_INDEXES",
                "Índices",
                "SELECT table_name, index_name FROM sys.all_indexes WHERE table_owner = :1 ORDER BY index_name",
            ),
            (
                "ALL_TRIGGERS",
                "Triggers",
                "SELECT table_name, trigger_name FROM sys.all_triggers WHERE table_owner = :1 AND table_name IS NOT NULL ORDER BY trigger_name",
            ),
        ] {
            for row in reader.query(label, &by_object(sql, "table_name", single), args)? {
                let row = row?;
                if let Some(obj) = relation(objects, &row.get::<String>(0)?) {
                    obj.sections
                        .entry(section.into())
                        .or_default()
                        .push(row.get(1)?);
                }
            }
        }
    }
    if let Some(packages) = objects.get_mut(&ObjectKind::Package) {
        let (label, sql) = if own {
            (
                "USER_PROCEDURES",
                "SELECT DISTINCT object_name, procedure_name FROM sys.user_procedures WHERE USER = :1 AND procedure_name IS NOT NULL ORDER BY procedure_name",
            )
        } else {
            (
                "ALL_PROCEDURES",
                "SELECT DISTINCT object_name, procedure_name FROM sys.all_procedures WHERE owner = :1 AND procedure_name IS NOT NULL ORDER BY procedure_name",
            )
        };
        for row in reader.query(label, &by_object(sql, "object_name", single), args)? {
            let row = row?;
            if let Some(obj) = packages.get_mut(&row.get::<String>(0)?) {
                obj.sections
                    .entry("Procedimentos".into())
                    .or_default()
                    .push(row.get(1)?);
            }
        }
    }
    Ok(())
}

fn field_types(catalog: &mut Catalog, major: i32) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::ObjectKind::{MaterializedView, Table};

    #[test]
    fn own_view_is_based_on_session_user_and_keeps_identifiers_bound() {
        let owners = vec!["Current".to_owned()];
        let scope = CatalogScope::Object(owners[0].clone(), Table, 7, "A ' B".into());
        let (_, foreign, args) = objects_query(&owners, &scope, "CURRENT");
        assert!(foreign.contains("sys.all_objects") && foreign.contains("o.owner = :1"));
        assert!(foreign.contains("o.object_name = :3") && !foreign.contains("A ' B"));
        assert_eq!(args, ["Current", "TABLE", "A ' B"]);
        let (_, own, args) = objects_query(&owners, &scope, "Current");
        assert!(own.contains("sys.user_objects") && own.contains("USER = :1"));
        assert!(!own.contains("sys.all_mviews") && !own.contains("EXISTS"));
        assert_eq!(args, ["Current", "TABLE", "A ' B"]);
        let schemas = vec!["S1".into(), "S2".into()];
        let (_, multiple, args) = objects_query(&schemas, &CatalogScope::Names, "S2");
        assert!(multiple.contains("sys.all_objects") && multiple.contains("IN (:1,:2)"));
        assert_eq!(args, ["S1", "S2"]);
    }

    #[test]
    fn oracle_11g_scopes_columns_and_constraints_without_correlated_queries() {
        assert!(!user_sql(11).contains("oracle_maintained"));
        assert!(user_sql(12).contains("oracle_maintained"));
        for (own, template) in [(true, OWN_COLUMNS), (false, COLUMNS)] {
            let sql = dictionary::scoped_columns_sql(template, 11, own);
            assert!(sql.contains("virtual_column") && !sql.contains("identity_cols"));
            assert!(!sql.contains("EXISTS") && !sql.contains("_cons_columns"));
            for (sql, column) in [
                (sql.as_str(), "c.table_name"),
                (CONSTRAINTS, "p.table_name"),
            ] {
                let scoped = by_object(sql, column, Some("T"));
                assert!(
                    scoped.find(&format!("{column} = :2")).unwrap()
                        < scoped.find("ORDER BY").unwrap()
                );
                assert_eq!(by_object(sql, column, None), sql);
            }
            let newer = dictionary::scoped_columns_sql(template, 12, own);
            assert_eq!(newer.contains("sys.user_tab_identity_cols"), own);
            assert_eq!(newer.contains("sys.all_tab_identity_cols"), !own);
        }
    }

    #[test]
    fn backing_table_is_hidden_for_group_and_full_queries() {
        let mut rows = Objects::new();
        for (id, kind, name) in [(1, Table, "T"), (2, Table, "M"), (3, MaterializedView, "M")] {
            rows.entry(kind)
                .or_default()
                .insert(name.into(), identity("U", kind, name.into(), id));
        }
        let mut group = rows.clone();
        remove_backing_tables(&mut group, &CatalogScope::Group("U".into(), Table));
        assert_eq!(group.len(), 1);
        assert_eq!(group[&Table].len(), 1);
        assert_eq!(group[&Table]["T"].oid, 1);
        remove_backing_tables(&mut rows, &CatalogScope::Full);
        assert_eq!(relation(&mut rows, "M").unwrap().oid, 3);
    }
}

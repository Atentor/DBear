use database::{
    Catalog, CatalogScope, Column, ColumnDetails, DbObject, FieldType, ObjectKind, Schema,
};
use futures_util::TryStreamExt;
use tokio_postgres::{Client, Error, types::ToSql};

fn kind(code: &str) -> Option<ObjectKind> {
    Some(match code {
        "r" | "p" => ObjectKind::Table,
        "v" => ObjectKind::View,
        "m" => ObjectKind::MaterializedView,
        "f" => ObjectKind::ForeignTable,
        "S" => ObjectKind::Sequence,
        "function" => ObjectKind::Function,
        "procedure" => ObjectKind::Procedure,
        "aggregate" => ObjectKind::Aggregate,
        "i" | "I" => ObjectKind::Index,
        "type" => ObjectKind::DataType,
        _ => return None,
    })
}

pub(super) async fn databases(client: &Client) -> Result<Vec<String>, Error> {
    client
        .query(
            "SELECT datname FROM pg_catalog.pg_database
         WHERE datallowconn AND NOT datistemplate
           AND pg_catalog.has_database_privilege(oid, 'CONNECT')
         ORDER BY datname",
            &[],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect()
}

fn codes(kind: ObjectKind) -> &'static [&'static str] {
    match kind {
        ObjectKind::Table => &["r", "p"],
        ObjectKind::View => &["v"],
        ObjectKind::MaterializedView => &["m"],
        ObjectKind::ForeignTable => &["f"],
        ObjectKind::Sequence => &["S"],
        ObjectKind::Function => &["function"],
        ObjectKind::Procedure => &["procedure"],
        ObjectKind::Aggregate => &["aggregate"],
        ObjectKind::Index => &["i", "I"],
        ObjectKind::DataType => &["type"],
        _ => &[],
    }
}

pub(super) async fn load(
    client: &Client,
    active_schema: &str,
    show_all_databases: bool,
    scope: CatalogScope,
) -> Result<Catalog, Error> {
    let mut catalog = Catalog {
        default_schema: active_schema.into(),
        ..Catalog::default()
    };
    if let CatalogScope::Sizes(oids) = &scope {
        // Partitioned parents and indexes have no size of their own. As in
        // the full snapshot, omit them instead of displaying a misleading 0.
        let rows = client
            .query(
                "SELECT c.oid, pg_catalog.pg_total_relation_size(c.oid)
               FROM pg_catalog.pg_class AS c
              WHERE c.oid = ANY($1::oid[]) AND c.relkind IN ('r','m','i')
                AND c.relnamespace = (SELECT oid FROM pg_catalog.pg_namespace WHERE nspname::text = $2)
                AND pg_catalog.has_schema_privilege(c.relnamespace, 'USAGE')",
                &[oids, &active_schema],
            )
            .await?;
        for row in rows {
            if let Some(bytes) = row.try_get::<_, Option<i64>>(1)? {
                catalog.put_relation_size(row.try_get(0)?, compact_size(bytes));
            }
        }
        return Ok(catalog);
    }
    if matches!(scope, CatalogScope::Roots) {
        catalog.server_version_num = client
            .query_one("SELECT current_setting('server_version_num')::int", &[])
            .await?
            .get::<_, i32>(0) as u32;
        if !active_schema.is_empty() {
            catalog.schemas.push(Schema {
                name: active_schema.to_owned(),
                objects: Vec::new(),
            });
        }
        if show_all_databases {
            catalog.databases = databases(client).await?;
        }
        return Ok(catalog);
    }
    let (kinds, oid) = match &scope {
        CatalogScope::Group(_, kind) => (Some(codes(*kind)), None),
        CatalogScope::Object(_, kind, oid, _) => (Some(codes(*kind)), Some(*oid)),
        CatalogScope::Sections => (Some(&[][..]), None),
        _ => (None, None),
    };
    let details = matches!(scope, CatalogScope::Object(..) | CatalogScope::Full);
    let sections = matches!(scope, CatalogScope::Sections | CatalogScope::Full);
    let full = scope == CatalogScope::Full;
    let (name, unqualified) = match &scope {
        CatalogScope::Lookup { schema, name } => (Some(name.as_str()), schema.is_none()),
        _ => (None, false),
    };
    let args: [&(dyn ToSql + Sync); 8] = [
        &active_schema,
        &kinds,
        &oid,
        &details,
        &sections,
        &full,
        &name,
        &unqualified,
    ];
    let stream = client.query_raw(include_str!("catalog.sql"), args).await?;
    tokio::pin!(stream);
    while let Some(row) = stream.try_next().await? {
        let Some(schema) = row.try_get::<_, Option<&str>>(0)? else {
            let section = row.try_get::<_, &str>(1)?;
            if section == "server_version_num" {
                catalog.server_version_num = row.try_get::<_, &str>(2)?.parse().unwrap_or_default();
                continue;
            }
            if section == "field_type" {
                catalog.field_types.push(FieldType {
                    schema: row.try_get("type_schema")?,
                    name: row.try_get("type_name")?,
                    array: row.try_get("has_array")?,
                    enum_labels: row
                        .try_get::<_, Option<Vec<String>>>("enum_labels")?
                        .unwrap_or_default(),
                });
                continue;
            }
            catalog
                .sections
                .entry(section.to_owned())
                .or_default()
                .push(row.try_get(2)?);
            continue;
        };
        let schemas = &mut catalog.schemas;
        if schemas.last().is_none_or(|s| s.name != schema) {
            schemas.push(Schema {
                name: schema.into(),
                objects: Vec::new(),
            });
        }
        let Some(kind) = row.try_get::<_, Option<&str>>(1)?.and_then(kind) else {
            continue;
        };
        let oid: u32 = row.try_get("object_oid")?;
        let objects = &mut schemas.last_mut().unwrap().objects;
        if objects
            .last()
            .is_none_or(|o| o.oid != oid || o.kind != kind)
        {
            objects.push(DbObject {
                oid,
                name: row.try_get(2)?,
                kind,
                routine_name: row.try_get("routine_name")?,
                return_type: row.try_get("return_type")?,
                routine_args: row.try_get("routine_args")?,
                is_domain: row.try_get("is_domain")?,
                ordered_set: row.try_get("ordered_set")?,
                columns: Vec::new(),
                table_options: if kind == ObjectKind::Table {
                    Some(database::TableOptions {
                        owner: row.try_get("owner_name")?,
                        comment: row
                            .try_get::<_, Option<String>>("table_comment")?
                            .unwrap_or_default(),
                        tablespace: row
                            .try_get::<_, Option<String>>("table_space")?
                            .unwrap_or_default(),
                        row_security: row.try_get("relrowsecurity")?,
                        force_security: row.try_get("relforcerowsecurity")?,
                    })
                } else {
                    None
                },
                size: None,
                sections: Default::default(),
            });
        }
        let object = objects.last_mut().unwrap();
        if let Some(section) = row.try_get::<_, Option<String>>(7)? {
            object
                .sections
                .entry(section)
                .or_default()
                .push(row.try_get(3)?);
        } else if let Some(name) = row.try_get::<_, Option<String>>(3)? {
            object.columns.push(Column {
                name,
                data_type: row.try_get(4)?,
                nullable: row.try_get(5)?,
                primary_key: row.try_get(6)?,
                details: ColumnDetails {
                    attnum: row.try_get("pos")?,
                    type_schema: row.try_get("type_schema")?,
                    type_name: row.try_get("type_name")?,
                    is_array: row.try_get("is_array")?,
                    identity: row.try_get("identity_kind")?,
                    generated: row
                        .try_get::<_, Option<String>>("generated_kind")?
                        .unwrap_or_default(),
                    default_sql: row.try_get("default_sql")?,
                    comment: row
                        .try_get::<_, Option<String>>("column_comment")?
                        .unwrap_or_default(),
                },
            });
        } else {
            object.size = row.try_get::<_, Option<i64>>(8)?.map(compact_size);
        }
    }
    for schema in &mut catalog.schemas {
        schema.objects.sort_by_key(|o| o.kind);
    }
    if show_all_databases && full {
        catalog.databases = databases(client).await?;
    }
    Ok(catalog)
}

fn compact_size(bytes: i64) -> String {
    let mut value = bytes as f64;
    for unit in ["B", "KB", "MB", "GB", "TB", "PB"] {
        if value < 1024. || unit == "PB" {
            return if value.fract() == 0. || value >= 100. {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.;
    }
    unreachable!()
}

#[test]
fn sizes_fit_the_table_row() {
    assert_eq!(compact_size(0), "0 B");
    assert_eq!(compact_size(8192), "8 KB");
    assert_eq!(compact_size(1572864), "1.5 MB");
}

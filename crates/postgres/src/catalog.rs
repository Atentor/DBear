use database::{Catalog, Column, ColumnDetails, DbObject, FieldType, ObjectKind, Schema};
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

/// One ordered query preserves empty schemas/tables, column order and overloads.
pub(super) async fn load(client: &Client, show_all_databases: bool) -> Result<Catalog, Error> {
    let stream = client
        .query_raw(
            include_str!("catalog.sql"),
            std::iter::empty::<&dyn ToSql>(),
        )
        .await?;
    tokio::pin!(stream);
    let mut catalog = Catalog {
        default_schema: "public".into(),
        ..Catalog::default()
    };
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
    if show_all_databases {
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

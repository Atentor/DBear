use database::{Catalog, Column, DbObject, ObjectKind, Schema};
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
        _ => return None,
    })
}

/// One ordered query preserves empty schemas/tables, column order and overloads.
pub(super) async fn load(client: &Client) -> Result<Catalog, Error> {
    let stream = client
        .query_raw(
            include_str!("catalog.sql"),
            std::iter::empty::<&dyn ToSql>(),
        )
        .await?;
    tokio::pin!(stream);
    let mut catalog = Catalog::default();
    while let Some(row) = stream.try_next().await? {
        let schema: &str = row.try_get(0)?;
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
        let name: &str = row.try_get(2)?;
        let objects = &mut schemas.last_mut().unwrap().objects;
        if objects
            .last()
            .is_none_or(|o| o.name != name || o.kind != kind)
        {
            objects.push(DbObject {
                name: name.into(),
                kind,
                columns: Vec::new(),
            });
        }
        if let Some(name) = row.try_get::<_, Option<String>>(3)? {
            objects.last_mut().unwrap().columns.push(Column {
                name,
                data_type: row.try_get(4)?,
                nullable: row.try_get(5)?,
                primary_key: row.try_get(6)?,
            });
        }
    }
    for schema in &mut catalog.schemas {
        schema.objects.sort_by_key(|o| o.kind);
    }
    Ok(catalog)
}

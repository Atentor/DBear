use super::{describe, grid_save, query};
use database::Event;
use grid_save::{SaveError, quote};
use tokio_postgres::{Client, types::Type};

pub(super) async fn apply(
    client: &Client,
    sql: &str,
    schema: &str,
    table: &str,
    oid: u32,
    column: Option<(String, i32)>,
    autocommit: bool,
) -> Event {
    let write = async {
        let name = format!("{}.{}", quote(schema), quote(table));
        // Lock the name the DDL will actually use, then verify its identity.
        // A concurrent rename may have completed while we waited for the lock.
        client
            .batch_execute(&format!("LOCK TABLE ONLY {name} IN ACCESS EXCLUSIVE MODE"))
            .await
            .map_err(describe)?;
        let current = client
            .query_typed_one(
                "SELECT pg_catalog.to_regclass($1)::pg_catalog.oid",
                &[(&name, Type::TEXT)],
            )
            .await
            .map_err(describe)?
            .try_get::<_, Option<u32>>(0)
            .map_err(describe)?;
        if current != Some(oid) {
            return Err(format!(
                "A tabela {name} mudou. Atualize o Explorador e reabra a edição."
            ));
        }
        if let Some((column, pos)) = column {
            let exists = client
                .query_typed_opt(
                    "SELECT 1 FROM pg_catalog.pg_attribute WHERE attrelid=$1 AND attname=$2
                 AND attnum=$3 AND NOT attisdropped AND attnum>0",
                    &[(&oid, Type::OID), (&column, Type::TEXT), (&pos, Type::INT4)],
                )
                .await
                .map_err(describe)?;
            if exists.is_none() {
                return Err(format!(
                    "A coluna {} mudou. Atualize o Explorador e reabra a edição.",
                    quote(&column)
                ));
            }
        }
        query::run(client, sql, query::Mode::Limited)
            .await
            .map_err(describe)
    };
    match grid_save::transact(client, autocommit, |_| write).await {
        Ok((result, _)) => Event::Finished(result),
        Err(SaveError::Rejected(message)) => Event::Error(message),
        Err(SaveError::Uncertain(message)) => Event::Disconnected(message),
    }
}

//! One forward-only cursor per shared session. A new command releases it
//! before running, so editor commands never inherit our transaction.
use super::query::{self, Mode};
use database::{GridCursor, QUERY_BATCH_SIZE, QueryResult};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tokio_postgres::{Client, Error};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
pub(super) const IDLE: Duration = Duration::from_secs(120);

pub(super) struct Cursor {
    pub id: u64,
    pub released: oneshot::Receiver<()>,
    owned: bool,
}

// The driver does not expose the transaction status in ReadyForQuery.
// Two independent protocol Syncs share a virtual transaction ID only in
// an explicit transaction. This also works on read-only standby servers.
pub(super) async fn transaction_open(client: &Client) -> Result<bool, Error> {
    const VXID: &str = "SELECT virtualxid FROM pg_catalog.pg_locks
        WHERE pid = pg_catalog.pg_backend_pid() AND locktype = 'virtualxid'
        AND mode = 'ExclusiveLock' AND granted";
    let (first, second) = tokio::try_join!(
        client.query_typed_one(VXID, &[]),
        client.query_typed_one(VXID, &[]),
    )?;
    Ok(first.try_get::<_, &str>(0)? == second.try_get::<_, &str>(0)?)
}

impl Cursor {
    pub(super) fn owned(&self) -> bool {
        self.owned
    }

    pub async fn close(self, client: &Client) -> Result<(), Error> {
        if self.owned() {
            // READ ONLY still permits writes to temporary tables. A FETCH may
            // have evaluated only a prefix of a function's calls.
            client.batch_execute("ROLLBACK").await
        } else {
            client
                .batch_execute(&format!("CLOSE dbear_grid_{}", self.id))
                .await
        }
    }

    pub async fn open(
        client: &Client,
        sql: &str,
        active: &mut Option<Self>,
        manual: bool,
    ) -> Result<QueryResult, Error> {
        let start = Instant::now();
        // The worker has already ensured the manual transaction is open.
        let owned = !manual && !transaction_open(client).await?;
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (lease, released) = oneshot::channel();
        if owned {
            // A SELECT can call a function that writes to the database.
            client.batch_execute("BEGIN READ ONLY").await?;
        }
        *active = Some(Self {
            id,
            released,
            owned,
        });
        // Extended protocol rejects multiple statements even if the SQL
        // parser and server disagree on statement boundaries.
        let declare = format!("DECLARE dbear_grid_{id} NO SCROLL CURSOR FOR {sql}");
        // tokio-postgres sends requests in first-poll order. Drain both
        // responses, but prefer the original error if DECLARE aborted the
        // transaction and FETCH consequently failed with 25P02.
        let (declared, fetched) = tokio::join!(
            biased;
            client.execute_typed(&declare, &[]),
            Self::read_batch(client, id, QUERY_BATCH_SIZE),
        );
        declared?;
        let mut result = Self::finish_fetch(
            client,
            active,
            GridCursor { id, lease },
            QUERY_BATCH_SIZE,
            fetched?,
        )
        .await?;
        result.elapsed = start.elapsed();
        Ok(result)
    }

    pub async fn fetch(
        client: &Client,
        active: &mut Option<Self>,
        handle: GridCursor,
        batch_size: usize,
    ) -> Result<QueryResult, Error> {
        let mut result = Self::read_batch(client, handle.id, batch_size).await?;
        result.read_query = true;
        Self::finish_fetch(client, active, handle, batch_size, result).await
    }

    async fn read_batch(client: &Client, id: u64, batch_size: usize) -> Result<QueryResult, Error> {
        let sql = format!("FETCH FORWARD {batch_size} FROM dbear_grid_{id}");
        query::run(client, &sql, Mode::Batch).await
    }

    async fn finish_fetch(
        client: &Client,
        active: &mut Option<Self>,
        handle: GridCursor,
        batch_size: usize,
        mut result: QueryResult,
    ) -> Result<QueryResult, Error> {
        if result
            .sets
            .first()
            .is_some_and(|set| set.rows.len() == batch_size)
        {
            result.cursor = Some(handle);
        } else if let Some(cursor) = active.take() {
            cursor.close(client).await?;
        }
        Ok(result)
    }

    pub async fn failed(self, client: &Client) -> Result<(), Error> {
        // On a server error a user transaction must remain in its original
        // error state until the user rolls back or returns to a savepoint.
        if self.owned() {
            return self.close(client).await;
        }
        Ok(())
    }
}

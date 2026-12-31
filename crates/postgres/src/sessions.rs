use super::query::is_read_query;
use database::{Blocker, Event, SessionAction, SessionActivity, SessionDiagnostics, SessionTarget};
use tokio_postgres::{
    Client, Error, Transaction,
    types::{FromSql, Type},
};

pub(super) async fn list(client: &Client) -> Result<Vec<SessionActivity>, Error> {
    client
        .query(
            "WITH waits AS (
                 SELECT l.pid AS waiter,
                        min((pg_catalog.to_jsonb(l)->>'waitstart')::timestamptz) AS since,
                        max(CASE WHEN c.oid IS NOT NULL THEN pg_catalog.format('%I.%I', n.nspname, c.relname)
                                 WHEN l.transactionid IS NOT NULL THEN 'XID ' || l.transactionid::text
                                 WHEN l.relation IS NOT NULL THEN 'OID ' || l.relation::text
                                 ELSE l.locktype END) AS resource
                   FROM pg_catalog.pg_locks l
                   LEFT JOIN pg_catalog.pg_class c ON c.oid = l.relation AND
                         l.database = (SELECT oid FROM pg_catalog.pg_database WHERE datname = pg_catalog.current_database())
                   LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
                  WHERE NOT l.granted
                  GROUP BY l.pid
             )
             SELECT pid, pid = pg_catalog.pg_backend_pid() AS is_current,
                    (usename = current_user AND datname = pg_catalog.current_database()) IS TRUE AS same_login,
                    usename, datname, application_name, state, query, backend_type,
                    pg_catalog.host(client_addr) AS client_addr, client_hostname, client_port,
                    backend_start::text, xact_start::text, query_start::text, state_change::text,
                    wait_event_type, wait_event,
                    CASE WHEN waiter IS NOT NULL OR wait_event_type = 'Lock'
                         THEN pg_catalog.pg_blocking_pids(pid) ELSE ARRAY[]::integer[] END AS blockers,
                    (EXTRACT(epoch FROM (pg_catalog.statement_timestamp() - since))*1000)::bigint AS wait_ms,
                    (EXTRACT(epoch FROM (pg_catalog.statement_timestamp() - xact_start))*1000)::bigint AS tx_ms,
                    resource
               FROM pg_catalog.pg_stat_activity
               LEFT JOIN waits ON waiter = pid
              ORDER BY CASE WHEN pid = pg_catalog.pg_backend_pid() THEN 1
                            WHEN backend_type = 'client backend' OR
                                 (backend_type IS NULL AND usename IS NOT NULL AND datname IS NOT NULL) THEN 0
                            ELSE 2 END,
                       CASE WHEN state = 'active' THEN 0
                            WHEN state IN ('idle in transaction', 'idle in transaction (aborted)') THEN 1
                            ELSE 2 END,
                       pid",
            &[],
        )
        .await?
        .iter()
        .map(|row| {
            let mut blockers: Vec<i32> = row.try_get("blockers")?;
            blockers.sort_unstable();
            blockers.dedup();
            let state: Option<String> = row.try_get("state")?;
            Ok(SessionActivity {
                diagnostics: SessionDiagnostics {
                    blockers: blockers.into_iter().map(|pid| Blocker { pid, instance: None }).collect(),
                    object: row.try_get("resource")?,
                    wait_ms: row.try_get("wait_ms")?,
                    transaction_ms: row.try_get("tx_ms")?,
                    previous_sql: state.as_deref().is_some_and(|v| v.starts_with("idle")),
                    ..Default::default()
                },
                oracle: None,
                pid: row.try_get("pid")?,
                is_current: row.try_get("is_current")?,
                same_database_and_user: row.try_get("same_login")?,
                user: row.try_get("usename")?,
                database: row.try_get("datname")?,
                application: row.try_get("application_name")?,
                state,
                query: row.try_get("query")?,
                backend_type: row.try_get("backend_type")?,
                client_addr: row.try_get("client_addr")?,
                client_hostname: row.try_get("client_hostname")?,
                client_port: row.try_get("client_port")?,
                backend_start: row.try_get("backend_start")?,
                xact_start: row.try_get("xact_start")?,
                query_start: row.try_get("query_start")?,
                state_change: row.try_get("state_change")?,
                wait_event_type: row.try_get("wait_event_type")?,
                wait_event: row.try_get("wait_event")?,
            })
        })
        .collect()
}

pub(super) async fn control(
    client: &Client,
    target: SessionTarget,
    action: SessionAction,
) -> Result<Event, Error> {
    let cancel = action == SessionAction::CancelQuery;
    let result = client
        .query_opt(
            "SELECT CASE WHEN $3 THEN pg_catalog.pg_cancel_backend(pid)
                         ELSE pg_catalog.pg_terminate_backend(pid) END
               FROM pg_catalog.pg_stat_activity
              WHERE pid = $1 AND pid <> pg_catalog.pg_backend_pid()
                AND backend_type = 'client backend' AND backend_start::text = $2
                AND (NOT $3 OR (state = 'active' AND query_start::text = $4))",
            &[
                &target.pid,
                &target.backend_start,
                &cancel,
                &target.query_start,
            ],
        )
        .await?;
    Ok(match result {
        Some(row) if row.try_get::<_, bool>(0)? => Event::SessionControlled,
        Some(_) => Event::Error("O PostgreSQL não conseguiu sinalizar a sessão.".into()),
        None => Event::Error("A sessão ou a consulta mudou. Atualize a lista de sessões.".into()),
    })
}

pub(super) async fn explain(client: &mut Client, target: SessionTarget) -> Result<Event, Error> {
    let tx = client.build_transaction().read_only(true).start().await?;
    tx.batch_execute("SET LOCAL statement_timeout = '3s'")
        .await?;
    let source = tx.query_opt(
        "SELECT query, pg_catalog.octet_length(query) + 4 <
                  pg_catalog.pg_size_bytes(pg_catalog.current_setting('track_activity_query_size')) AS complete
           FROM pg_catalog.pg_stat_activity
          WHERE pid = $1 AND pid <> pg_catalog.pg_backend_pid()
            AND backend_start::text = $2 AND query_start::text = $3
            AND datname = pg_catalog.current_database() AND usename = current_user
            AND backend_type = 'client backend' AND query IS NOT NULL",
        &[&target.pid, &target.backend_start, &target.query_start],
    ).await?;
    let Some(source) = source else {
        return Ok(Event::Error("O plano exige uma consulta do mesmo usuário e banco. Atualize a lista se a consulta mudou.".into()));
    };
    // PostgreSQL clips pg_stat_activity text at a whole character boundary.
    // Near that limit even a syntactically complete prefix can be misleading.
    if !source.try_get::<_, bool>("complete")? {
        return Ok(Event::Error(
            "O texto disponível pode estar truncado pelo PostgreSQL.".into(),
        ));
    }
    let sql: &str = source.try_get("query")?;
    read_plan(tx, sql, false).await
}

pub(super) async fn selection(
    client: &mut Client,
    sql: &str,
    measure: bool,
) -> Result<Event, Error> {
    let tx = client.build_transaction().read_only(true).start().await?;
    tx.batch_execute(if measure {
        "SET LOCAL statement_timeout = '30s'"
    } else {
        "SET LOCAL statement_timeout = '5s'"
    })
    .await?;
    read_plan(tx, sql, measure).await
}

// EXPLAIN returns json, whose binary wire representation is UTF-8. Decode
// exactly this type and preserve the original document for copying/comparison.
#[derive(Debug)]
struct PlanJson(String);
impl<'a> FromSql<'a> for PlanJson {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(std::str::from_utf8(raw)?.to_owned()))
    }
    fn accepts(ty: &Type) -> bool {
        ty == &Type::JSON
    }
}

async fn read_plan(tx: Transaction<'_>, sql: &str, measure: bool) -> Result<Event, Error> {
    if sql.contains('\0') || !is_read_query(sql) {
        return Ok(Event::Error("O plano estimado exige um único SELECT suportado, sem escrita, bloqueio ou parâmetros.".into()));
    }
    let mode = if measure {
        "ANALYZE TRUE, BUFFERS TRUE"
    } else {
        "ANALYZE FALSE"
    };
    let version: i32 = tx
        .query_one(
            "SELECT pg_catalog.current_setting('server_version_num')::integer",
            &[],
        )
        .await?
        .get(0);
    let settings = if version >= 120000 {
        ", SETTINGS TRUE"
    } else {
        ""
    };
    let statement = format!("EXPLAIN ({mode}, FORMAT JSON{settings}) {sql}");
    let rows = tx.query_typed(&statement, &[]).await?;
    tx.rollback().await?;
    let lines = rows
        .iter()
        .map(|row| row.try_get::<_, PlanJson>(0).map(|json| json.0))
        .collect::<Result<_, _>>()?;
    Ok(Event::SessionPlan(lines))
}

#[cfg(test)]
mod tests {
    use super::is_read_query;

    #[test]
    fn estimates_only_single_read_queries() {
        assert!(is_read_query("WITH x AS (SELECT 1) SELECT * FROM x;"));
        assert!(is_read_query("SELECT 1 UNION SELECT 2"));
        for sql in [
            "SELECT 1; DELETE FROM logs",
            "WITH x AS (DELETE FROM logs RETURNING *) SELECT * FROM x",
            "SELECT * FROM logs FOR UPDATE",
            "SELECT * INTO logs_copy FROM logs",
            "EXPLAIN ANALYZE SELECT 1",
            "SELECT $1::int",
        ] {
            assert!(!is_read_query(sql), "{sql}");
        }
    }
}

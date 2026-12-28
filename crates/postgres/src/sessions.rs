use database::{Event, SessionAction, SessionActivity, SessionTarget};
use sqlparser::ast::{Expr, Query, Select, SetExpr, Statement, Value, Visit, Visitor};
use std::ops::ControlFlow;
use tokio_postgres::{Client, Error};

pub(super) async fn list(client: &Client) -> Result<Vec<SessionActivity>, Error> {
    client
        .query(
            "SELECT pid, pid = pg_catalog.pg_backend_pid() AS is_current,
                    (usename = current_user AND datname = pg_catalog.current_database()) IS TRUE AS same_login,
                    usename, datname, application_name, state, query, backend_type,
                    pg_catalog.host(client_addr) AS client_addr, client_hostname, client_port,
                    backend_start::text, xact_start::text, query_start::text, state_change::text,
                    wait_event_type, wait_event
               FROM pg_catalog.pg_stat_activity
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
            Ok(SessionActivity {
                pid: row.try_get("pid")?,
                is_current: row.try_get("is_current")?,
                same_database_and_user: row.try_get("same_login")?,
                user: row.try_get("usename")?,
                database: row.try_get("datname")?,
                application: row.try_get("application_name")?,
                state: row.try_get("state")?,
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
    if !is_explainable(sql) {
        return Ok(Event::Error("O plano estimado exige um único SELECT suportado, sem escrita, bloqueio ou parâmetros.".into()));
    }
    let statement = format!("EXPLAIN (ANALYZE FALSE, FORMAT TEXT) {sql}");
    let rows = tx.query_typed(&statement, &[]).await?;
    tx.rollback().await?;
    let lines = rows
        .iter()
        .map(|row| row.try_get(0))
        .collect::<Result<_, _>>()?;
    Ok(Event::SessionPlan(lines))
}

fn is_explainable(sql: &str) -> bool {
    let Some(query) = super::query::single_query(sql) else {
        return false;
    };
    matches!(
        query.body.as_ref(),
        SetExpr::Select(_) | SetExpr::SetOperation { .. } | SetExpr::Query(_)
    ) && query.visit(&mut ReadOnlySelect).is_continue()
}

struct ReadOnlySelect;

impl Visitor for ReadOnlySelect {
    type Break = ();

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<()> {
        if !query.locks.is_empty() {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_select(&mut self, select: &Select) -> ControlFlow<()> {
        if select.into.is_some() {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if matches!(expr, Expr::Value(v) if matches!(v.value, Value::Placeholder(_))) {
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    // A statement below the top-level Query can be a writable CTE.
    fn pre_visit_statement(&mut self, _: &Statement) -> ControlFlow<()> {
        ControlFlow::Break(())
    }
}

#[cfg(test)]
mod tests {
    use super::is_explainable;

    #[test]
    fn estimates_only_single_read_queries() {
        assert!(is_explainable("WITH x AS (SELECT 1) SELECT * FROM x;"));
        assert!(is_explainable("SELECT 1 UNION SELECT 2"));
        for sql in [
            "SELECT 1; DELETE FROM logs",
            "WITH x AS (DELETE FROM logs RETURNING *) SELECT * FROM x",
            "SELECT * FROM logs FOR UPDATE",
            "SELECT * INTO logs_copy FROM logs",
            "EXPLAIN ANALYZE SELECT 1",
            "SELECT $1::int",
        ] {
            assert!(!is_explainable(sql), "{sql}");
        }
    }
}

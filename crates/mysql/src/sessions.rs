//! Session controls recheck the server thread and statement IDs immediately
//! before KILL. Never replay another session's SQL to obtain an execution plan.
use crate::error;
use database::{
    Blocker, Event, SessionAction, SessionActivity, SessionDiagnostics, SessionTarget,
    mysql_sql::{self, Kind},
};
use mysql::{AccessMode, Conn, Row, TxOpts, prelude::Queryable};
use std::collections::BTreeMap;

const CLIENTS: &str = r#"SELECT t.PROCESSLIST_ID AS pid,t.THREAD_ID AS thread_id,
 t.PROCESSLIST_USER AS username,t.PROCESSLIST_DB AS db,t.PROCESSLIST_HOST AS host,
 t.PROCESSLIST_COMMAND AS command,t.PROCESSLIST_STATE AS stage,t.PROCESSLIST_INFO AS statement_text,
 t.PROCESSLIST_USER=SUBSTRING_INDEX(USER(),'@',1) AND t.PROCESSLIST_DB <=> DATABASE() AS same_login,
 s.EVENT_ID AS event_id, x.STATE AS transaction_state,
 ROUND(x.TIMER_WAIT/1e9) AS transaction_ms, ROUND(w.TIMER_WAIT/1e9) AS wait_ms,
 w.EVENT_NAME AS wait_event, CONCAT_WS('.',l.OBJECT_SCHEMA,l.OBJECT_NAME,l.INDEX_NAME) AS resource_name,
 b.PROCESSLIST_ID AS blocker,
 (SELECT COALESCE(MAX(IF(ATTR_NAME='program_name',ATTR_VALUE,NULL)),MAX(IF(ATTR_NAME='_client_name',ATTR_VALUE,NULL)))
  FROM performance_schema.session_connect_attrs WHERE PROCESSLIST_ID=t.PROCESSLIST_ID) AS application_name
FROM performance_schema.threads t
LEFT JOIN performance_schema.events_statements_current s ON s.THREAD_ID=t.THREAD_ID AND s.END_EVENT_ID IS NULL
LEFT JOIN performance_schema.events_transactions_current x ON x.THREAD_ID=t.THREAD_ID AND x.STATE='ACTIVE'
LEFT JOIN performance_schema.events_waits_current w ON w.THREAD_ID=t.THREAD_ID AND w.END_EVENT_ID IS NULL
LEFT JOIN performance_schema.data_lock_waits d ON d.REQUESTING_THREAD_ID=t.THREAD_ID
LEFT JOIN performance_schema.data_locks l ON l.ENGINE=d.ENGINE AND l.ENGINE_LOCK_ID=d.REQUESTING_ENGINE_LOCK_ID
LEFT JOIN performance_schema.threads b ON b.THREAD_ID=d.BLOCKING_THREAD_ID
WHERE t.NAME='thread/sql/one_connection' AND t.TYPE='FOREGROUND' AND t.PROCESSLIST_ID IS NOT NULL"#;

fn number(row: &Row, col: &str) -> Option<u64> {
    row.get_opt(col)?.ok()
}

fn text(row: &Row, col: &str) -> Option<String> {
    row.get_opt::<String, _>(col)?
        .ok()
        .filter(|s| !s.is_empty())
}

fn activity(row: &Row, pid: i32, own: u32) -> SessionActivity {
    let query_start = number(row, "event_id").map(|v| v.to_string());
    let backend_start = number(row, "thread_id").map(|v| v.to_string());
    let sleeping = text(row, "command").as_deref() == Some("Sleep");
    let state = if sleeping {
        if text(row, "transaction_state").is_some() {
            "idle in transaction"
        } else {
            "idle"
        }
    } else {
        "active"
    };
    SessionActivity {
        pid,
        is_current: pid as u32 == own,
        same_database_and_user: number(row, "same_login") == Some(1) && !sleeping,
        user: text(row, "username"),
        database: text(row, "db"),
        state: Some(state.into()),
        query: text(row, "statement_text"),
        backend_type: Some("client backend".into()),
        application: text(row, "application_name"),
        client_addr: text(row, "host"),
        wait_event: text(row, "wait_event"),
        wait_event_type: text(row, "stage"),
        diagnostics: SessionDiagnostics {
            transaction_ms: number(row, "transaction_ms").and_then(|v| v.try_into().ok()),
            wait_ms: number(row, "wait_ms").and_then(|v| v.try_into().ok()),
            object: text(row, "resource_name"),
            control_unavailable: backend_start
                .is_none()
                .then(|| "Sem THREAD_ID. Confira o acesso ao Performance Schema.".into()),
            cancel_unavailable: query_start
                .is_none()
                .then(|| "Sem instrução ativa identificada pelo Performance Schema.".into()),
            ..Default::default()
        },
        backend_start,
        query_start,
        ..Default::default()
    }
}

pub(super) fn list(conn: &mut Conn) -> Result<Event, String> {
    let own = conn.connection_id();
    let mut clients = BTreeMap::new();
    match conn.query::<Row, _>(CLIENTS) {
        Ok(rows) if !rows.is_empty() => {
            for row in rows {
                let Some(pid) = number(&row, "pid").and_then(|v| i32::try_from(v).ok()) else {
                    continue;
                };
                let client = clients
                    .entry(pid)
                    .or_insert_with(|| activity(&row, pid, own));
                if let Some(pid) = number(&row, "blocker").and_then(|v| i32::try_from(v).ok()) {
                    let blocker = Blocker {
                        pid,
                        instance: None,
                    };
                    if !client.diagnostics.blockers.contains(&blocker) {
                        client.diagnostics.blockers.push(blocker);
                    }
                }
            }
        }
        Ok(_) | Err(mysql::Error::MySqlError(_)) => {
            // SHOW is available to ordinary users, but has no identity that
            // survives process-list ID reuse. Keep these rows observational.
            for row in conn
                .query::<Row, _>("SHOW FULL PROCESSLIST")
                .map_err(error)?
            {
                let Some(pid) = number(&row, "Id").and_then(|v| i32::try_from(v).ok()) else {
                    continue;
                };
                clients.insert(
                    pid,
                    SessionActivity {
                        user: text(&row, "User"),
                        client_addr: text(&row, "Host"),
                        state: Some(
                            if text(&row, "Command").as_deref() == Some("Sleep") {
                                "idle"
                            } else {
                                "active"
                            }
                            .into(),
                        ),
                        wait_event_type: text(&row, "State"),
                        query: text(&row, "Info"),
                        ..activity(&row, pid, own)
                    },
                );
            }
        }
        Err(e) => return Err(error(e)),
    }
    Ok(Event::Sessions(clients.into_values().collect()))
}

const CHANGED: &str = "A conexão ou a instrução MySQL mudou. Atualize a lista de sessões.";

fn verify(conn: &mut Conn, target: &SessionTarget, need_statement: bool) -> Result<(), String> {
    if target.pid <= 0
        || target.oracle.is_some()
        || target.pid as u32 == conn.connection_id()
        || need_statement != target.query_start.is_some()
    {
        return Err(CHANGED.into());
    }
    let thread = target.backend_start.parse::<u64>().map_err(|_| CHANGED)?;
    let event = target
        .query_start
        .as_deref()
        .map(str::parse::<u64>)
        .transpose()
        .map_err(|_| CHANGED)?;
    let valid: Option<u8> = conn.exec_first(
        "SELECT 1 FROM performance_schema.threads t
         LEFT JOIN performance_schema.events_statements_current s ON t.THREAD_ID=s.THREAD_ID
         WHERE t.TYPE='FOREGROUND' AND t.NAME='thread/sql/one_connection'
           AND t.PROCESSLIST_ID=? AND t.THREAD_ID=? AND t.PROCESSLIST_ID <> CONNECTION_ID()
           AND (? IS NULL OR (s.EVENT_ID=? AND s.END_EVENT_ID IS NULL AND t.PROCESSLIST_COMMAND<>'Sleep'))",
        (target.pid, thread, event, event),
    ).map_err(error)?;
    valid.ok_or_else(|| CHANGED.to_owned()).map(|_| ())
}

pub(super) fn control(
    conn: &mut Conn,
    target: SessionTarget,
    action: SessionAction,
) -> Result<Event, String> {
    let cancel = action == SessionAction::CancelQuery;
    let mode = if cancel { "QUERY" } else { "CONNECTION" };
    verify(conn, &target, cancel)?;
    conn.query_drop(format!("KILL {mode} {}", target.pid))
        .map_err(error)?;
    Ok(Event::SessionControlled)
}

fn plan(output: Option<String>) -> Result<Event, String> {
    let raw = output
        .filter(|s| !s.trim().is_empty())
        .ok_or("O MySQL não forneceu plano para essa instrução.")?;
    Ok(Event::SessionPlan(raw.lines().map(String::from).collect()))
}

pub(super) fn explain(conn: &mut Conn, target: SessionTarget) -> Result<Event, String> {
    verify(conn, &target, true)?;
    let output = conn
        .query_first(format!("EXPLAIN FORMAT=TREE FOR CONNECTION {}", target.pid))
        .map_err(error)?;
    verify(conn, &target, true)?;
    plan(output)
}

fn read_query(sql: &str) -> Option<&str> {
    if sql.contains('\0')
        || !matches!(
            mysql_sql::verb(sql).to_ascii_uppercase().as_str(),
            "SELECT" | "WITH"
        )
    {
        return None;
    }
    for (kind, t) in mysql_sql::tokens(sql) {
        match kind {
            Kind::Parameter => return None,
            Kind::Comment if t.starts_with("/*!") || t.starts_with("/*+") => return None,
            Kind::Word
                if t.starts_with('@')
                    || matches!(
                        t.to_ascii_uppercase().as_str(),
                        "INTO"
                            | "OUTFILE"
                            | "DUMPFILE"
                            | "UPDATE"
                            | "DELETE"
                            | "REPLACE"
                            | "INSERT"
                            | "DELIMITER"
                            | "LOCK"
                            | "SHARE"
                            | "GET_LOCK"
                            | "RELEASE_LOCK"
                            | "RELEASE_ALL_LOCKS"
                    ) =>
            {
                return None;
            }
            _ => {}
        }
    }
    let parts = mysql_sql::checked_statements(sql).ok()?;
    let [single] = parts.as_slice() else {
        return None;
    };
    Some(single)
}

pub(super) fn selection(conn: &mut Conn, sql: &str, measure: bool) -> Result<Event, String> {
    let sql = read_query(sql)
        .ok_or("Selecione um único SELECT sem escrita, bloqueios, parâmetros ou diretivas.")?;
    let mode = if measure { "ANALYZE " } else { "" };
    let mut tx = conn
        .start_transaction(TxOpts::default().set_access_mode(Some(AccessMode::ReadOnly)))
        .map_err(error)?;
    // The server also enforces the one-statement restriction via COM_STMT_PREPARE.
    let result = tx.exec_first(format!("EXPLAIN {mode}FORMAT=TREE {sql}"), ());
    tx.rollback().map_err(error)?;
    plan(result.map_err(error)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_is_limited_to_one_read_query() {
        assert!(read_query("SELECT 'delete;'; -- texto").is_some());
        assert!(read_query("WITH t AS (SELECT 1) SELECT * FROM t").is_some());
        for sql in [
            "CALL p()",
            "SELECT * FROM t FOR UPDATE",
            "SELECT ?",
            "SELECT :id",
            "SELECT 1; DELETE FROM t",
            "WITH t AS (SELECT 1) DELETE FROM t",
            "SELECT 1 INTO OUTFILE '/tmp/file'",
            "SELECT 1 /*! INTO @x */",
            "SELECT GET_LOCK('k',1)",
        ] {
            assert!(read_query(sql).is_none(), "{sql}");
        }
    }

    #[test]
    #[ignore = "DBEAR_MYSQL_ADMIN_URL deve apontar para um schema local descartável"]
    fn live_innodb_blockers() {
        let url = std::env::var("DBEAR_MYSQL_ADMIN_URL").unwrap();
        let opts = mysql::Opts::from_url(&url).unwrap();
        assert_eq!(opts.get_ip_or_hostname(), "127.0.0.1");
        let open = || Conn::new(opts.clone()).unwrap();
        let mut monitor = open();
        let mut holder = open();
        let mut waiting = open();
        let table = format!("dbear_wait_{}", monitor.connection_id());
        monitor
            .query_drop(format!(
                "CREATE TABLE {table}(id INT PRIMARY KEY, n INT) ENGINE=InnoDB"
            ))
            .unwrap();
        monitor
            .query_drop(format!("INSERT INTO {table} VALUES (1,0)"))
            .unwrap();
        holder.query_drop("BEGIN").unwrap();
        let update = format!("UPDATE {table} SET n=n+1 WHERE id=1");
        holder.query_drop(&update).unwrap();
        waiting
            .query_drop("SET SESSION innodb_lock_wait_timeout=6")
            .unwrap();
        let pid = waiting.connection_id() as i32;
        let task = std::thread::spawn(move || waiting.query_drop(update));
        let mut locked = None;
        for _ in 0..60 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let Event::Sessions(rows) = list(&mut monitor).unwrap() else {
                panic!()
            };
            locked = rows
                .into_iter()
                .find(|r| r.pid == pid && !r.diagnostics.blockers.is_empty());
            if locked.is_some() {
                break;
            }
        }
        holder.query_drop("ROLLBACK").unwrap();
        let result = task.join().unwrap();
        monitor.query_drop(format!("DROP TABLE {table}")).unwrap();
        result.unwrap();
        let info = locked.expect("bloqueio InnoDB ausente").diagnostics;
        assert_eq!(info.blockers[0].pid, holder.connection_id() as i32);
        assert!(info.object.unwrap().contains(&table));
        assert!(info.transaction_ms.is_some());
    }

    #[test]
    #[ignore = "DBEAR_MYSQL_ADMIN_URL deve apontar para um schema de teste com privilégios DBA"]
    fn live_monitor_and_plans() {
        let url = std::env::var("DBEAR_MYSQL_ADMIN_URL").unwrap();
        let open = || Conn::new(mysql::Opts::from_url(&url).unwrap()).unwrap();
        let mut monitor = open();
        for measure in [false, true] {
            let Event::SessionPlan(lines) = selection(&mut monitor, "SELECT 1", measure).unwrap()
            else {
                panic!()
            };
            assert!(lines[0].contains("->"));
        }
        let mut client = open();
        let id = client.connection_id() as i32;
        let task = std::thread::spawn(move || {
            let res = client.query::<Row, _>(
                "SELECT SLEEP(8),table_name FROM information_schema.tables LIMIT 1",
            );
            (client, res)
        });
        let mut active = None;
        for _ in 0..80 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            let Event::Sessions(rows) = list(&mut monitor).unwrap() else {
                panic!()
            };
            active = rows
                .into_iter()
                .find(|r| r.pid == id && r.plan_target().is_some());
            if active.is_some() {
                break;
            }
        }
        let row = active.expect("não localizou SELECT ativo");
        assert!(matches!(
            explain(&mut monitor, row.plan_target().unwrap()).unwrap(),
            Event::SessionPlan(_)
        ));
        let cancel = row.target(SessionAction::CancelQuery).unwrap();
        let mut stale = cancel.clone();
        stale.query_start = Some("0".into());
        assert!(control(&mut monitor, stale, SessionAction::CancelQuery).is_err());
        control(&mut monitor, cancel.clone(), SessionAction::CancelQuery).unwrap();
        let (mut client, res) = task.join().unwrap();
        // MySQL can complete an interrupted SLEEP with value 1 instead of
        // returning ER_QUERY_INTERRUPTED to the client.
        match res {
            Ok(rows) => assert_eq!(rows[0].get::<u8, _>(0), Some(1)),
            Err(mysql::Error::MySqlError(e)) => assert_eq!(e.code, 1317),
            Err(other) => panic!("{other}"),
        }
        client.query_drop("SELECT 1").unwrap();
        assert!(control(&mut monitor, cancel, SessionAction::CancelQuery).is_err());
        let close = row.target(SessionAction::Terminate).unwrap();
        control(&mut monitor, close, SessionAction::Terminate).unwrap();
        assert!(client.query_drop("SELECT 1").is_err());
    }
}

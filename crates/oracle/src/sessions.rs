//! Instance-local monitoring. Never run another session's SQL to display a plan.
use crate::dictionary::{Dictionary, Row};
use database::{
    Blocker, Command, Event, OracleSession, SessionAction, SessionActivity, SessionDiagnostics,
    SessionTarget,
};
use oracledb::Connection;

mod selection;
pub(crate) use selection::estimate;

pub(crate) const STALE: &str =
    "A sessão ou a consulta mudou. Atualize o monitor antes de repetir a operação.";
pub(crate) const LIST: &str = r#"
SELECT s.sid, s.serial#, TO_NUMBER(SYS_CONTEXT('USERENV','INSTANCE')),
       s.username, s.service_name, COALESCE(s.module,s.program), s.status, s.type,
       s.machine, s.port, TO_CHAR(s.logon_time,'YYYY-MM-DD HH24:MI:SS'),
       TO_CHAR(s.sql_exec_start,'YYYY-MM-DD HH24:MI:SS'),
       CASE WHEN s.state = 'WAITING' THEN s.wait_class END,
       CASE WHEN s.state = 'WAITING' THEN s.event END,
       COALESCE(s.sql_id,s.prev_sql_id), s.sql_exec_id,
       CASE WHEN s.sql_id IS NULL THEN s.prev_child_number ELSE s.sql_child_number END,
       CASE WHEN s.sid = TO_NUMBER(SYS_CONTEXT('USERENV','SID')) THEN 1 ELSE 0 END,
       CASE WHEN s.username = USER AND UPPER(s.service_name) = UPPER(SYS_CONTEXT('USERENV','SERVICE_NAME')) THEN 1 ELSE 0 END,
       CASE WHEN s.taddr IS NOT NULL THEN 1 ELSE 0 END,
       (SELECT CASE WHEN SYS.DBMS_LOB.GETLENGTH(q.sql_fulltext) <= 262144 THEN q.sql_fulltext END FROM sys.v_$sql q WHERE q.sql_id = COALESCE(s.sql_id, s.prev_sql_id)
          AND q.child_number = CASE WHEN s.sql_id IS NULL THEN s.prev_child_number ELSE s.sql_child_number END AND q.con_id = s.con_id AND ROWNUM = 1),
       CASE WHEN s.blocking_session_status = 'VALID' AND s.state = 'WAITING' THEN s.blocking_session END,
       s.blocking_instance,
       CASE WHEN s.state = 'WAITING' THEN s.seconds_in_wait * 1000 END,
       CASE WHEN s.state = 'WAITING' AND s.blocking_session_status = 'VALID' AND s.row_wait_obj# > 0
            THEN COALESCE((SELECT o.owner || '.' || o.object_name FROM sys.all_objects o
                          WHERE o.object_id = s.row_wait_obj# AND ROWNUM = 1), 'OBJECT_ID ' || s.row_wait_obj#) END,
       SYS_CONTEXT('USERENV','CON_NAME'),
       CASE WHEN s.sql_id IS NULL OR s.status <> 'ACTIVE' THEN 1 ELSE 0 END,
       (SELECT COUNT(*) FROM sys.session_privs WHERE privilege = 'ALTER SYSTEM'),
       TO_CHAR(t.start_date,'YYYY-MM-DD HH24:MI:SS'), ROUND((SYSDATE - t.start_date)*86400000)
FROM sys.v_$session s
LEFT JOIN sys.v_$transaction t ON t.addr = s.taddr
WHERE s.type = 'USER' AND s.username IS NOT NULL
  AND s.con_id = TO_NUMBER(SYS_CONTEXT('USERENV','CON_ID'))
ORDER BY 18, s.status, s.sid"#;

fn activity(r: Row, legacy: bool, major: i32) -> crate::Result<SessionActivity> {
    let state: String = r.get(6)?;
    let blocker: Option<i32> = r.get(21)?;
    let instance: Option<i32> = r.get(22)?;
    let previous_sql = r.get::<i32>(26)? != 0;
    Ok(SessionActivity {
        diagnostics: SessionDiagnostics {
            blockers: blocker
                .into_iter()
                .map(|pid| Blocker { pid, instance })
                .collect(),
            wait_ms: r.get(23)?,
            object: r.get(24)?,
            container: r.get(25)?,
            previous_sql,
            transaction_ms: r.get(29)?,
            control_unavailable: (r.get::<i32>(27)? == 0)
                .then(|| "Sem permissão. Confira ALTER SYSTEM em SESSION_PRIVS.".to_owned()),
            cancel_unavailable: if major < 18 {
                Some("O cancelamento de outra consulta requer Oracle 18c ou posterior.".to_owned())
            } else {
                previous_sql.then(|| "A sessão não tem um SQL atual identificado.".to_owned())
            },
        },
        oracle: Some(OracleSession {
            legacy,
            serial: r.get(1)?,
            instance: r.get(2)?,
            sql_id: r.get(14)?,
            execution: r.get(15)?,
            child: r.get(16)?,
        }),
        pid: r.get(0)?,
        user: r.get(3)?,
        database: r.get(4)?,
        application: r.get(5)?,
        state: Some(match state.as_str() {
            "ACTIVE" => "active".into(),
            "INACTIVE" if r.get::<i32>(19)? != 0 => "idle in transaction".into(),
            "INACTIVE" => "idle".into(),
            _ => state,
        }),
        backend_type: r.get(7)?,
        client_hostname: r.get(8)?,
        client_port: r.get(9)?,
        backend_start: r.get(10)?,
        xact_start: r.get(28)?,
        query_start: r.get(11)?,
        wait_event_type: r.get(12)?,
        wait_event: r.get(13)?,
        is_current: r.get::<i32>(17)? != 0,
        same_database_and_user: r.get::<i32>(18)? != 0,
        query: r.get(20)?,
        ..Default::default()
    })
}

pub(crate) fn list_sessions(db: Dictionary<'_>, sql: &str) -> crate::Result<Vec<SessionActivity>> {
    let major = db.major()?;
    let read = |sql: &str| -> crate::Result<Vec<_>> {
        db.query(sql, &[])?
            .map(|r| activity(r?, matches!(db, Dictionary::Oci(_)), major))
            .collect()
    };
    match read(sql) {
        Err(e)
            if matches!(&e, crate::Failure::Oci(err) if matches!(err.oci_code(), Some(942 | 1031 | 904)))
                || matches!(&e, crate::Failure::Driver(err) if matches!(err.db_error_code(), Some(942 | 1031 | 904))) =>
        {
            // Access to V$TRANSACTION is optional. Keep activity available
            // without this grant, leaving transaction ages explicitly absent.
            let fallback = sql
                .replace("LEFT JOIN sys.v_$transaction t ON t.addr = s.taddr", "")
                .replace("t.start_date", "CAST(NULL AS DATE)");
            read(&fallback)
        }
        other => other,
    }
}

fn list(conn: &Connection) -> Result<Vec<SessionActivity>, String> {
    list_sessions(Dictionary::Native(conn), LIST)
        .map_err(|e| format!("Não foi possível consultar V$SESSION e V$SQL nesta instância. {e}"))
}

pub(crate) fn control_sql(
    sid: i32,
    serial: i32,
    action: SessionAction,
    id: Option<&str>,
) -> Result<String, String> {
    if sid <= 0 || serial < 0 {
        return Err(STALE.into());
    }
    Ok(match action {
        SessionAction::Terminate => format!("ALTER SYSTEM KILL SESSION '{sid},{serial}' IMMEDIATE"),
        SessionAction::CancelQuery => {
            let sql_id = id
                .filter(|id| id.len() == 13 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
                .ok_or(STALE)?;
            format!("ALTER SYSTEM CANCEL SQL '{sid},{serial},{sql_id}'")
        }
    })
}

pub(crate) fn control_block(sql: &str) -> String {
    // SID can be reused. Recheck the incarnation, container, instance and execution
    // on the server immediately before issuing the command. No user SQL is interpolated.
    format!(
        r#"DECLARE n NUMBER;
BEGIN
  SELECT COUNT(*) INTO n FROM sys.v_$session
    WHERE sid = :sid AND serial# = :serial AND type = 'USER'
      AND sid <> TO_NUMBER(SYS_CONTEXT('USERENV','SID'))
      AND con_id = TO_NUMBER(SYS_CONTEXT('USERENV','CON_ID'))
      AND TO_NUMBER(SYS_CONTEXT('USERENV','INSTANCE')) = :instance_id
      AND TO_CHAR(logon_time,'YYYY-MM-DD HH24:MI:SS') = :logged_on
      AND (:own = 0 OR username = USER)
      AND (:kill = 1 OR (status = 'ACTIVE' AND sql_id = :sql_id
        AND NVL(sql_exec_id,-1) = :exec_id AND NVL(TO_CHAR(sql_exec_start,'YYYY-MM-DD HH24:MI:SS'),'-') = :started));
  IF n <> 1 THEN RAISE_APPLICATION_ERROR(-20001, 'Sessao ou consulta alterada'); END IF;
  EXECUTE IMMEDIATE q'[{sql}]';
END;"#
    )
}

fn control(
    conn: &Connection,
    target: &SessionTarget,
    action: SessionAction,
    only_own: bool,
) -> Result<(), String> {
    let key = target.oracle.as_ref().ok_or(STALE)?;
    let sql = control_sql(target.pid, key.serial, action, key.sql_id.as_deref())?;
    let block = control_block(&sql);
    conn.execute(
        &block,
        &[
            &target.pid,
            &key.serial,
            &key.instance,
            &target.backend_start,
            &i32::from(only_own),
            &i32::from(action == SessionAction::Terminate),
            &key.sql_id.as_deref().unwrap_or("-"),
            &key.execution.unwrap_or(-1),
            &target.query_start.as_deref().unwrap_or("-"),
        ],
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub(super) fn cancel(
    conn: &Connection,
    sid: i32,
    serial: i32,
    instance: i32,
) -> Result<(), String> {
    let r = conn
        .query_row(
            "SELECT sql_id, sql_exec_id, TO_CHAR(logon_time,'YYYY-MM-DD HH24:MI:SS'),
        TO_CHAR(sql_exec_start,'YYYY-MM-DD HH24:MI:SS') FROM sys.v_$session
        WHERE sid = :1 AND serial# = :2 AND username = USER AND status = 'ACTIVE'
          AND TO_NUMBER(SYS_CONTEXT('USERENV','INSTANCE')) = :3",
            &[&sid, &serial, &instance],
        )
        .map_err(|e| e.to_string())?;
    let target = SessionTarget {
        oracle: Some(OracleSession {
            legacy: false,
            instance,
            serial,
            sql_id: r.get(0).map_err(|e| e.to_string())?,
            execution: r.get(1).map_err(|e| e.to_string())?,
            child: None,
        }),
        pid: sid,
        backend_start: r.get(2).map_err(|e| e.to_string())?,
        query_start: r.get(3).map_err(|e| e.to_string())?,
    };
    control(conn, &target, SessionAction::CancelQuery, true)
}

pub(super) fn run(conn: &Connection, command: Command) -> Result<Event, String> {
    match command {
        Command::ListSessions => list(conn).map(Event::Sessions),
        Command::ExplainSelection { sql, measure } => {
            estimate(Dictionary::Native(conn), &sql, measure).map_err(|e| e.to_string())
        }
        Command::ControlSession(target, action) => {
            control(conn, &target, action, false)?;
            Ok(Event::SessionControlled)
        }
        Command::ExplainSession(target) => {
            if !list(conn)?
                .iter()
                .any(|row| row.plan_target().as_ref() == Some(&target))
            {
                return Err(STALE.into());
            }
            let key = target.oracle.ok_or(STALE)?;
            let sql_id = key.sql_id.ok_or(STALE)?;
            let child = key.child.ok_or(STALE)?;
            let lines = conn.query("SELECT plan_table_output FROM TABLE(SYS.DBMS_XPLAN.DISPLAY_CURSOR(:1,:2,'ALLSTATS LAST +PREDICATE +ALIAS'))",
                &[&sql_id,&child]).and_then(|rows| rows.map(|r| r?.get::<Option<String>>(0).map(Option::unwrap_or_default)).collect())
                .map_err(|e|e.to_string())?;
            Ok(Event::SessionPlan(lines))
        }
        _ => Err("Operação incompatível com o monitor de sessões.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_typed_session_and_sql_ids_are_accepted() {
        assert!(control_sql(1, 2, SessionAction::CancelQuery, Some("abc'abcdefghi")).is_err());
        assert!(control_sql(1, 2, SessionAction::CancelQuery, None).is_err());
        assert!(control_sql(0, 2, SessionAction::Terminate, None).is_err());
        assert_eq!(
            control_sql(1, 2, SessionAction::CancelQuery, Some("0123456789abc")).unwrap(),
            "ALTER SYSTEM CANCEL SQL '1,2,0123456789abc'"
        );
    }
}

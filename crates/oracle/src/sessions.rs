//! Instance-local monitoring. Never run another session's SQL to display a plan.
use crate::dictionary::Row;
use database::{
    Catalog, Command, Event, OracleSession, SessionAction, SessionActivity, SessionTarget,
};
use oracledb::Connection;

pub(crate) const STALE: &str =
    "A sessão ou a consulta mudou. Atualize o monitor antes de repetir a operação.";
pub(crate) const LIST: &str = r#"
SELECT s.sid, s.serial#, TO_NUMBER(SYS_CONTEXT('USERENV','INSTANCE')),
       s.username, s.service_name, COALESCE(s.module,s.program), s.status, s.type,
       s.machine, s.port, TO_CHAR(s.logon_time,'YYYY-MM-DD HH24:MI:SS'),
       TO_CHAR(s.sql_exec_start,'YYYY-MM-DD HH24:MI:SS'), s.wait_class, s.event,
       s.sql_id, s.sql_exec_id, s.sql_child_number,
       CASE WHEN s.sid = TO_NUMBER(SYS_CONTEXT('USERENV','SID')) THEN 1 ELSE 0 END,
       CASE WHEN s.username = USER AND UPPER(s.service_name) = UPPER(SYS_CONTEXT('USERENV','SERVICE_NAME')) THEN 1 ELSE 0 END,
       CASE WHEN s.taddr IS NOT NULL THEN 1 ELSE 0 END,
       (SELECT CASE WHEN SYS.DBMS_LOB.GETLENGTH(q.sql_fulltext) <= 262144 THEN q.sql_fulltext END FROM sys.v_$sql q WHERE q.sql_id = s.sql_id
          AND q.child_number = s.sql_child_number AND q.con_id = s.con_id AND ROWNUM = 1)
FROM sys.v_$session s
WHERE s.type = 'USER' AND s.username IS NOT NULL
  AND s.con_id = TO_NUMBER(SYS_CONTEXT('USERENV','CON_ID'))
ORDER BY 18, s.status, s.sid"#;

pub(crate) fn activity(r: Row, legacy: bool) -> crate::Result<SessionActivity> {
    let state: String = r.get(6)?;
    Ok(SessionActivity {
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
        query_start: r.get(11)?,
        wait_event_type: r.get(12)?,
        wait_event: r.get(13)?,
        is_current: r.get::<i32>(17)? != 0,
        same_database_and_user: r.get::<i32>(18)? != 0,
        query: r.get(20)?,
        ..Default::default()
    })
}

fn list(conn: &Connection) -> Result<Vec<SessionActivity>, String> {
    conn.query(LIST, &[])
        .map_err(crate::Failure::from)
        .and_then(|rows| rows.map(|r| activity(Row::Native(r?), false)).collect())
        .map_err(|e| format!("Não foi possível consultar V$SESSION e V$SQL nesta instância. {e}"))
}

// Catalog access must continue to work for logins without monitoring privileges.
pub(super) fn sections(conn: &Connection, catalog: &mut Catalog) {
    for (name, condition) in [
        ("Sessões", "1=1"),
        ("Bloqueios", "blocking_session IS NOT NULL"),
    ] {
        let sql = format!("SELECT sid || ' · ' || username || ' · ' || status FROM sys.v_$session
            WHERE type = 'USER' AND username IS NOT NULL AND con_id = TO_NUMBER(SYS_CONTEXT('USERENV','CON_ID'))
              AND {condition} ORDER BY sid FETCH FIRST 500 ROWS ONLY");
        if let Ok(rows) = conn.query(&sql, &[])
            && let Ok(names) = rows
                .map(|r| r?.get::<String>(0))
                .collect::<Result<Vec<_>, _>>()
        {
            catalog.sections.insert(name.into(), names);
        }
    }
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

fn control(
    conn: &Connection,
    target: &SessionTarget,
    action: SessionAction,
    only_own: bool,
) -> Result<(), String> {
    let key = target.oracle.as_ref().ok_or(STALE)?;
    let sql = control_sql(target.pid, key.serial, action, key.sql_id.as_deref())?;
    // SID can be reused. Recheck the incarnation, container, instance and execution
    // on the server immediately before issuing the command. No user SQL is interpolated.
    let block = format!(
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
    );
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
            let lines = conn.query("SELECT plan_table_output FROM TABLE(SYS.DBMS_XPLAN.DISPLAY_CURSOR(:1,:2,'TYPICAL'))",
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

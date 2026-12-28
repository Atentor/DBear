use crate::{
    Result,
    dictionary::{Dictionary, Row},
    sessions::{LIST, STALE, activity, control_sql},
};
use database::{Catalog, Command, Event, SessionAction, SessionActivity};
use oracle::Connection;

fn list_sql(major: i32, minor: i32) -> String {
    let mut sql = LIST.to_string();
    if major < 12 {
        sql = sql.replace("AND q.con_id = s.con_id ", "").replace(
            "AND s.con_id = TO_NUMBER(SYS_CONTEXT('USERENV','CON_ID'))",
            "",
        );
    }
    // V$SESSION does not expose the client port until 11g Release 2.
    if (major, minor) < (11, 2) {
        sql = sql.replace("s.port", "CAST(NULL AS NUMBER)");
    }
    if major < 11 {
        sql = sql
            .replace("s.sql_exec_start", "CAST(NULL AS DATE)")
            .replace("s.sql_exec_id", "CAST(NULL AS NUMBER)")
            .replace(
                "s.sid = TO_NUMBER(SYS_CONTEXT('USERENV','SID'))",
                "s.audsid = USERENV('SESSIONID')",
            );
    }
    sql
}

fn list(conn: &Connection) -> Result<Vec<SessionActivity>> {
    let (version, _) = conn.server_version()?;
    let sql = list_sql(version.major(), version.minor());
    conn.query(&sql, &[])
        .map_err(|e| format!("Não foi possível consultar V$SESSION e V$SQL nesta instância. {e}"))?
        .map(|r| activity(Row::Oci(r?), true))
        .collect()
}

fn container_predicate(major: i32) -> &'static str {
    if major >= 12 {
        "AND con_id = TO_NUMBER(SYS_CONTEXT('USERENV','CON_ID'))"
    } else {
        ""
    }
}

pub(super) fn sections(conn: &Connection, cat: &mut Catalog) {
    let container = container_predicate((cat.server_version_num / 10000) as i32);
    for (name, condition) in [
        ("Sessões", "1=1"),
        ("Bloqueios", "blocking_session IS NOT NULL"),
    ] {
        let sql = format!(
            "SELECT label FROM (SELECT sid || ' · ' || username || ' · ' || status AS label FROM sys.v_$session
            WHERE type='USER' AND username IS NOT NULL {container} AND {condition} ORDER BY sid) WHERE ROWNUM <= 500"
        );
        if let Ok(rows) = conn.query(&sql, &[])
            && let Ok(labels) = rows
                .map(|r| r?.get::<_, String>(0))
                .collect::<oracle::Result<Vec<_>>>()
        {
            cat.sections.insert(name.into(), labels);
        }
    }
}

pub(super) fn run(conn: &Connection, command: Command) -> Result<Event> {
    const NO_CANCEL: &str = "O modo legado permite cancelar a própria execução pelo editor. \
        O servidor não oferece ALTER SYSTEM CANCEL SQL no Oracle 10g/11g.";
    match command {
        Command::ListSessions => Ok(Event::Sessions(list(conn)?)),
        Command::ControlSession(_, SessionAction::CancelQuery) => Err(NO_CANCEL.into()),
        Command::ControlSession(target, SessionAction::Terminate) => {
            let key = target
                .oracle
                .as_ref()
                .filter(|key| key.legacy)
                .ok_or(STALE)?;
            let kill = control_sql(target.pid, key.serial, SessionAction::Terminate, None)?;
            let container = container_predicate(Dictionary::Oci(conn).major()?);
            let block = format!(
                "DECLARE n NUMBER;
                BEGIN
                  SELECT COUNT(*) INTO n FROM sys.v_$session
                   WHERE sid=:sid AND serial#=:serial AND type='USER' AND username IS NOT NULL
                     AND audsid <> USERENV('SESSIONID') {container}
                     AND TO_NUMBER(SYS_CONTEXT('USERENV','INSTANCE'))=:instance_id
                     AND TO_CHAR(logon_time,'YYYY-MM-DD HH24:MI:SS')=:logged_on;
                  IF n <> 1 THEN RAISE_APPLICATION_ERROR(-20001,'Sessao alterada'); END IF;
                  EXECUTE IMMEDIATE q'[{kill}]';
                END;"
            );
            conn.execute(
                &block,
                &[
                    &target.pid,
                    &key.serial,
                    &key.instance,
                    &target.backend_start,
                ],
            )?;
            Ok(Event::SessionControlled)
        }
        Command::ExplainSession(target) => {
            if !list(conn)?
                .iter()
                .any(|r| r.plan_target().as_ref() == Some(&target))
            {
                return Err(STALE.into());
            }
            let key = target.oracle.ok_or(STALE)?;
            let id = key.sql_id.ok_or(STALE)?;
            let child = key.child.ok_or(STALE)?;
            let lines = conn
                .query(
                    "SELECT plan_table_output FROM TABLE(SYS.DBMS_XPLAN.DISPLAY_CURSOR(:1,:2,'TYPICAL'))",
                    &[&id, &child],
                )?
                .map(|r| r?.get::<_, Option<String>>(0).map(Option::unwrap_or_default))
                .collect::<oracle::Result<Vec<_>>>()?;
            Ok(Event::SessionPlan(lines))
        }
        _ => Err("Operação incompatível com o monitor de sessões.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_columns_by_release() {
        let ten = list_sql(10, 1);
        for field in ["s.port", "sql_exec_", "con_id"] {
            assert!(!ten.contains(field));
        }
        assert!(!list_sql(11, 1).contains("s.port"));
        let eleven = list_sql(11, 2);
        assert!(eleven.contains("s.port") && eleven.contains("s.sql_exec_start"));
        assert!(!eleven.contains("con_id"));
        assert!(list_sql(12, 1).contains("q.con_id = s.con_id"));
    }
}

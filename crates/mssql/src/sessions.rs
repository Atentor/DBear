//! SQL Server exposes a session termination operation, but ATTENTION belongs
//! to the client running the request. Never translate CancelQuery into KILL.
use crate::query::{controlled_rows, plan_rows, rows};
use crate::{Client, Control};
use database::{
    Blocker, Event, ResultSet, SessionAction, SessionActivity, SessionDiagnostics, SessionTarget,
    mssql_sql::{self, Kind, literal},
};

const CLIENTS: &str = r#"SELECT s.session_id,
 CASE WHEN s.session_id=@@SPID THEN 1 ELSE 0 END,
 CASE WHEN s.original_login_name=ORIGINAL_LOGIN() AND r.database_id=DB_ID() AND r.plan_handle IS NOT NULL THEN 1 ELSE 0 END,
 s.login_name, DB_NAME(COALESCE(r.database_id,s.database_id)), s.program_name, s.host_name, c.client_net_address, c.client_tcp_port,
 CASE WHEN r.session_id IS NOT NULL THEN N'active' WHEN s.open_transaction_count>0 THEN 'idle in transaction' ELSE 'idle' END,
 CASE WHEN c.connection_id IS NOT NULL THEN CONCAT(CONVERT(nvarchar(23),s.login_time,121),'|',c.connection_id) END,
 CASE WHEN r.request_id IS NOT NULL THEN CONCAT(CONVERT(nvarchar(23),r.start_time,121),'|',r.request_id,'|',r.statement_start_offset,'|',CONVERT(varchar(130),r.sql_handle,1)) END,
 CASE WHEN r.statement_start_offset IS NULL THEN t.text ELSE SUBSTRING(t.text,r.statement_start_offset/2+1,
  (CASE WHEN r.statement_end_offset=-1 THEN DATALENGTH(t.text) ELSE r.statement_end_offset END-r.statement_start_offset)/2+1) END,
 r.wait_type,r.wait_resource,r.wait_time,r.blocking_session_id,CONVERT(nvarchar(23),x.started,121),
 DATEDIFF_BIG(millisecond,x.started,SYSDATETIME()), CONVERT(nvarchar(23),s.last_request_end_time,121), r.command
FROM sys.dm_exec_sessions s
OUTER APPLY (SELECT TOP(1) v.* FROM sys.dm_exec_connections v WHERE v.session_id=s.session_id AND v.parent_connection_id IS NULL ORDER BY v.connect_time) c
OUTER APPLY (SELECT TOP(1) q.* FROM sys.dm_exec_requests q WHERE q.session_id=s.session_id
 ORDER BY CASE WHEN q.blocking_session_id>0 THEN 0 ELSE 1 END,q.wait_time DESC,q.request_id) r
OUTER APPLY sys.dm_exec_sql_text(COALESCE(r.sql_handle,c.most_recent_sql_handle)) t
OUTER APPLY (SELECT MIN(a.transaction_begin_time) AS started FROM sys.dm_tran_session_transactions u JOIN sys.dm_tran_active_transactions a ON u.transaction_id=a.transaction_id WHERE u.session_id=s.session_id) x
WHERE s.is_user_process=1 ORDER BY s.session_id"#;

// No VIEW SERVER STATE. Only report rows visible to this connection, with
// neither a guessed connection identity nor an action for the visible SPID.
const LIMITED: &str = r#"SELECT session_id,CASE WHEN session_id=@@SPID THEN 1 ELSE 0 END,0,
 login_name,DB_NAME(database_id),program_name,host_name,NULL,NULL,
 CASE WHEN status='running' THEN N'active' WHEN open_transaction_count>0 THEN 'idle in transaction' ELSE 'idle' END
 FROM sys.dm_exec_sessions WHERE is_user_process=1 ORDER BY session_id"#;

fn activities(set: ResultSet) -> Vec<SessionActivity> {
    set.rows.into_iter().filter_map(activity).collect()
}

fn activity(r: Vec<Option<String>>) -> Option<SessionActivity> {
    let text = |n: usize| r.get(n)?.clone().filter(|s| !s.is_empty());
    let num = |n: usize| r.get(n)?.as_deref()?.parse::<i32>().ok();
    let backend_start = text(10);
    let query_start = text(11);
    let query = text(12);
    let wait_event = text(13);
    let command = text(20);
    let reason = match num(16) {
        Some(-2) => Some("Transação distribuída órfã"),
        Some(-3) => Some("Recuperação adiada"),
        Some(-4) => Some("Proprietário do latch indeterminado"),
        Some(-5) => Some("Proprietário do latch não rastreado"),
        _ => None,
    };
    let diagnostics = SessionDiagnostics {
        previous_sql: query_start.is_none() && query.is_some(),
        control_unavailable: if command.as_deref() == Some("KILLED/ROLLBACK") {
            Some("O SQL Server já está desfazendo a transação desta sessão.".into())
        } else {
            backend_start.is_none().then(|| {
                "Sem identificação da conexão. Confira a permissão de leitura das DMVs.".into()
            })
        },
        cancel_unavailable: Some(
            "O SQL Server permite cancelar uma requisição apenas pelo cliente que a iniciou."
                .into(),
        ),
        blockers: num(16)
            .filter(|pid| *pid > 0)
            .map(|pid| Blocker {
                pid,
                instance: None,
            })
            .into_iter()
            .collect(),
        wait_ms: wait_event.as_ref().and_then(|_| num(15)).map(i64::from),
        transaction_ms: text(18).and_then(|t| t.parse().ok()),
        object: match (text(14), reason) {
            (Some(resource), Some(description)) => Some(format!("{resource} · {description}")),
            (None, Some(description)) => Some(description.into()),
            (resource, None) => resource,
        },
        ..Default::default()
    };
    Some(SessionActivity {
        pid: num(0)?,
        is_current: num(1) == Some(1),
        same_database_and_user: num(2) == Some(1),
        user: text(3),
        database: text(4),
        application: text(5),
        client_hostname: text(6),
        client_addr: text(7),
        client_port: num(8),
        state: text(9),
        backend_start,
        query_start,
        query,
        wait_event,
        wait_event_type: command,
        xact_start: text(17),
        state_change: text(19),
        backend_type: Some("client backend".into()),
        diagnostics,
        ..Default::default()
    })
}

pub(super) async fn list(conn: &mut Client) -> Result<Event, String> {
    let set = match rows(conn, CLIENTS).await {
        Ok(set) => set,
        Err(e) if crate::admin::permission_limited(&e) => {
            let set = rows(conn, LIMITED).await.map_err(|_| e)?;
            if set.rows.is_empty() {
                return Err("Sem acesso às sessões do SQL Server.".into());
            }
            set
        }
        Err(e) => return Err(e),
    };
    Ok(Event::Sessions(activities(set)))
}

const CHANGED: &str = "A sessão ou a requisição SQL Server mudou. Atualize a lista.";

fn identity(target: &SessionTarget) -> Result<String, String> {
    if target.pid <= 0
        || target.pid > i16::MAX.into()
        || target.oracle.is_some()
        || !target.backend_start.contains('|')
        || target.backend_start.len() > 80
        || target.backend_start.contains('\0')
    {
        return Err(CHANGED.into());
    }
    Ok(format!(
        "s.session_id={} AND s.session_id<>@@SPID AND s.is_user_process=1 AND c.parent_connection_id IS NULL AND CONCAT(CONVERT(nvarchar(23),s.login_time,121),'|',c.connection_id)={}",
        target.pid,
        literal(&target.backend_start)
    ))
}

pub(super) async fn control(
    conn: &mut Client,
    target: SessionTarget,
    action: SessionAction,
) -> Result<Event, String> {
    if action != SessionAction::Terminate {
        return Err(
            "Use o cliente de origem para cancelar a consulta. KILL encerra a conexão inteira."
                .into(),
        );
    }
    if target.query_start.is_some() {
        return Err(CHANGED.into());
    }
    let check = identity(&target)?;
    // One round trip. A SPID may be recycled after a disconnect. Check its
    // connection GUID and login timestamp immediately before KILL.
    let sql = format!(
        "IF EXISTS (SELECT 1 FROM sys.dm_exec_sessions s JOIN sys.dm_exec_connections c ON c.session_id=s.session_id WHERE {check} AND NOT EXISTS (SELECT 1 FROM sys.dm_exec_requests r WHERE r.session_id=s.session_id AND r.command='KILLED/ROLLBACK')) BEGIN KILL {}; END ELSE BEGIN THROW 51001, {}, 1; END",
        target.pid,
        literal(CHANGED)
    );
    rows(conn, &sql).await?;
    Ok(Event::SessionControlled)
}

fn plan(set: ResultSet) -> Result<Event, String> {
    let [row] = set.rows.as_slice() else {
        return Err("O SQL Server não retornou um plano único para a instrução.".into());
    };
    let xml = row
        .first()
        .and_then(Option::as_deref)
        .filter(|s| s.contains("<ShowPlanXML"))
        .ok_or("O plano não está disponível no cache do SQL Server.")?;
    if !xml.trim_end().ends_with("</ShowPlanXML>") || xml.len() > 8 * 1024 * 1024 {
        return Err("Plano parcial ou acima de 8 MiB.".into());
    }
    Ok(Event::SessionPlan(vec![xml.into()]))
}

pub(super) async fn explain(conn: &mut Client, target: SessionTarget) -> Result<Event, String> {
    let check = identity(&target)?;
    let token = target
        .query_start
        .as_deref()
        .filter(|s| s.len() <= 240 && !s.contains('\0'))
        .ok_or(CHANGED)?;
    let sql = format!(
        r#"SELECT p.query_plan FROM sys.dm_exec_sessions s
 JOIN sys.dm_exec_connections c ON c.session_id=s.session_id
 JOIN sys.dm_exec_requests r ON s.session_id=r.session_id
 OUTER APPLY sys.dm_exec_text_query_plan(r.plan_handle,r.statement_start_offset,r.statement_end_offset) p
 WHERE {check} AND s.original_login_name=ORIGINAL_LOGIN() AND r.database_id=DB_ID()
 AND CONCAT(CONVERT(nvarchar(23),r.start_time,121),'|',r.request_id,'|',r.statement_start_offset,'|',CONVERT(varchar(130),r.sql_handle,1))={}"#,
        literal(token)
    );
    let set = rows(conn, &sql).await?;
    if set.rows.is_empty() {
        return Err(CHANGED.into());
    }
    plan(set)
}

fn read_query(sql: &str) -> Option<&str> {
    let statements = mssql_sql::checked_statements(sql).ok()?;
    let [stmt] = statements.as_slice() else {
        return None;
    };
    if sql.contains('\0')
        || !matches!(
            mssql_sql::verb(stmt).to_ascii_uppercase().as_str(),
            "SELECT" | "WITH"
        )
    {
        return None;
    }
    let mut end = false;
    let mut selected = false;
    let mut depth = 0usize;
    let mut set_operator = false;
    let mut next = false;
    for (k, t) in mssql_sql::tokens(sql) {
        if matches!(k, Kind::Space | Kind::Comment) {
            continue;
        }
        if end {
            return None;
        }
        if next && t.eq_ignore_ascii_case("VALUE") {
            return None;
        }
        next = k == Kind::Word && t.eq_ignore_ascii_case("NEXT");
        if t == ";" {
            if depth != 0 {
                return None;
            }
            end = selected;
            continue;
        }
        match t {
            "(" => depth += 1,
            ")" => depth = depth.checked_sub(1)?,
            _ if depth == 0 && k == Kind::Word => match t.to_ascii_uppercase().as_str() {
                "SELECT" => {
                    if selected && !set_operator {
                        return None;
                    }
                    selected = true;
                    set_operator = false;
                }
                "UNION" | "INTERSECT" | "EXCEPT" => set_operator = true,
                "ALL" => {}
                _ => set_operator = false,
            },
            _ => {}
        }
        if k == Kind::Parameter
            || k == Kind::Word
                && (t.starts_with('@')
                    || matches!(
                        t.to_ascii_uppercase().as_str(),
                        "SET"
                            | "GO"
                            | "INTO"
                            | "UPDATE"
                            | "INSERT"
                            | "DELETE"
                            | "MERGE"
                            | "EXEC"
                            | "EXECUTE"
                            | "ALTER"
                            | "CREATE"
                            | "DROP"
                            | "TRUNCATE"
                            | "OPENROWSET"
                            | "OPENQUERY"
                            | "OPENDATASOURCE"
                            | "DBCC"
                            | "KILL"
                            | "USE"
                            | "BEGIN"
                            | "COMMIT"
                            | "ROLLBACK"
                            | "BACKUP"
                            | "RESTORE"
                            | "GRANT"
                            | "REVOKE"
                            | "DENY"
                            | "DECLARE"
                            | "PRINT"
                            | "THROW"
                            | "RETURN"
                            | "WAITFOR"
                            | "RECONFIGURE"
                            | "SHUTDOWN"
                            | "REVERT"
                            | "RAISERROR"
                            | "WRITETEXT"
                            | "UPDATETEXT"
                            | "BULK"
                            | "LOAD"
                            | "DUMP"
                            | "SEND"
                            | "RECEIVE"
                            | "ENABLE"
                            | "DISABLE"
                            | "CHECKPOINT"
                            | "SAVE"
                            | "WHILE"
                            | "IF"
                            | "BREAK"
                            | "GOTO"
                            | "OPEN"
                            | "CLOSE"
                            | "DEALLOCATE"
                    ))
        {
            return None;
        }
    }
    (selected && depth == 0).then_some(stmt)
}

// The server must have compiled exactly one SELECT. A lexical check alone
// cannot disambiguate every implicit statement boundary in T-SQL.
fn measurable(sql: &str, xml: &str) -> bool {
    if mssql_sql::tokens(sql).any(|(k, t)| {
        k == Kind::Word
            && matches!(
                t.to_ascii_uppercase().as_str(),
                "UPDLOCK"
                    | "XLOCK"
                    | "HOLDLOCK"
                    | "TABLOCK"
                    | "TABLOCKX"
                    | "PAGLOCK"
                    | "ROWLOCK"
                    | "NOLOCK"
                    | "NOWAIT"
                    | "READPAST"
                    | "READUNCOMMITTED"
                    | "READCOMMITTED"
                    | "SNAPSHOT"
                    | "SERIALIZABLE"
                    | "REPEATABLEREAD"
                    | "READCOMMITTEDLOCK"
                    | "QUERYTRACEON"
                    | "REMOTE"
                    | "OPENXML"
            )
    }) {
        return false;
    }
    use quick_xml::{Reader, events::Event as Xml};
    let mut reader = Reader::from_str(xml);
    let mut statement = false;
    let mut operator = false;
    loop {
        match reader.read_event() {
            Ok(Xml::Start(tag) | Xml::Empty(tag)) => {
                let name = tag.local_name();
                let name = name.as_ref();
                if name.starts_with(b"Stmt") {
                    if statement
                        || name != b"StmtSimple"
                        || !matches!(tag.try_get_attribute("StatementType"),Ok(Some(t)) if t.value.as_ref() == b"SELECT")
                    {
                        return false;
                    }
                    statement = true;
                }
                if name == b"RelOp" {
                    operator = true;
                }
                if name.starts_with(b"Remote")
                    || matches!(
                        name,
                        b"UserDefinedFunction"
                            | b"TableValuedFunction"
                            | b"NextValue"
                            | b"ExternalSelect"
                            | b"ExternalScan"
                    )
                    || (name == b"Object" && !matches!(tag.try_get_attribute("Server"), Ok(None)))
                {
                    return false;
                }
            }
            Ok(Xml::Eof) => return statement && operator,
            Ok(Xml::DocType(_)) | Err(_) => return false,
            _ => {}
        }
    }
}

pub(super) async fn selection(
    conn: &mut Client,
    sql: &str,
    measure: bool,
    control: &Control,
) -> Result<Event, String> {
    let stmt = read_query(sql)
        .ok_or("Selecione um único SELECT sem parâmetros, escrita, GO ou comandos de sessão.")?;
    // SHOWPLAN_XML must occupy its own batch. The isolated monitor connection
    // never issues user SQL before the server acknowledges SHOWPLAN.
    rows(conn, "SET SHOWPLAN_XML ON").await?;
    let result = controlled_rows(conn, stmt, &[], control).await;
    rows(conn, "SET SHOWPLAN_XML OFF").await?;
    let estimate = plan(result?)?;
    if !measure {
        return Ok(estimate);
    }
    if !matches!(&estimate, Event::SessionPlan(p) if measurable(stmt,&p[0])) {
        return Err("A medição exige um SELECT local sem hints de bloqueio, fontes externas ou funções de usuário.".into());
    }
    control.check()?;
    // This session belongs to the monitor, never to the user's transaction.
    // Cleanup uses an independent cancellation token even if the SELECT fails.
    rows(conn, "IF @@TRANCOUNT<>0 THROW 51005,N'O monitor possui uma transação aberta.',1; BEGIN TRANSACTION;").await?;
    let result = async {
        rows(conn, "SET STATISTICS XML ON").await?;
        plan_rows(conn, stmt, control).await
    }
    .await;
    rows(
        conn,
        "SET STATISTICS XML OFF; IF @@TRANCOUNT>0 ROLLBACK TRANSACTION;",
    )
    .await?;
    let actual = plan(result?)?;
    if !matches!(&actual, Event::SessionPlan(p) if p[0].contains("<RunTimeCountersPerThread")) {
        return Err("O SQL Server não retornou contadores de execução para o plano.".into());
    }
    Ok(actual)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mssql_measurement_requires_one_local_read_without_lock_hints() {
        let sql = "SELECT id FROM t";
        let xml = r#"<ShowPlanXML><StmtSimple StatementType="SELECT"><RelOp/></StmtSimple></ShowPlanXML>"#;
        assert!(measurable(sql, xml));
        assert!(!measurable("SELECT id FROM t WITH (UPDLOCK)", xml));
        assert!(!measurable("SELECT id FROM t WITH (NOLOCK)", xml));
        assert!(!measurable(sql, &xml.replace("SELECT", "UPDATE")));
        for element in [
            r#"<StmtSimple StatementType="SELECT"/>"#,
            "<RemoteQuery/>",
            "<UserDefinedFunction/>",
            "<StmtCond/>",
            "<NextValue/>",
        ] {
            assert!(!measurable(
                sql,
                &xml.replace("<RelOp/>", &format!("<RelOp/>{element}"))
            ));
        }
    }
    #[test]
    fn mssql_showplan_checks_read_selection() {
        assert!(read_query("SELECT 'UPDATE;';").is_some());
        assert!(read_query("WITH t AS (SELECT 1 AS v) SELECT * FROM t").is_some());
        assert!(
            read_query(";WITH t AS (SELECT 1 AS v) SELECT * FROM t UNION ALL SELECT 2;").is_some()
        );
        for sql in [
            "SELECT 1 SELECT 2",
            "SELECT 1; SELECT 2",
            "SET SHOWPLAN_XML OFF",
            "SELECT * INTO v FROM t",
            "SELECT 1\nGO\nDELETE FROM t",
            "SELECT 1 SET SHOWPLAN_XML OFF",
            "SELECT NEXT /*seq*/ VALUE FOR dbo.n",
            "WITH t AS (SELECT 1 AS v) DELETE FROM t",
            "EXEC sys.sp_help",
        ] {
            assert!(read_query(sql).is_none(), "{sql}");
        }
    }
    #[test]
    fn mssql_latch_waits_are_not_blocking_spids_and_rollback_cannot_be_killed_again() {
        let mut row = vec![None; 21];
        row[0] = Some("57".into());
        row[10] = Some("login|id".into());
        row[13] = Some("PAGEIOLATCH_SH".into());
        row[16] = Some("-5".into());
        row[20] = Some("KILLED/ROLLBACK".into());
        let session = activity(row).unwrap();
        assert!(session.diagnostics.blockers.is_empty());
        assert!(
            session
                .diagnostics
                .object
                .unwrap_or_default()
                .contains("latch")
        );
        assert!(session.diagnostics.control_unavailable.is_some());
    }
    #[test]
    fn mssql_monitor_never_offers_remote_cancel_or_control_without_a_guid() {
        let r = activities(ResultSet {
            rows: vec![vec![Some("54".into()), Some("0".into())]],
            ..Default::default()
        });
        assert!(r[0].target(SessionAction::Terminate).is_none());
        assert!(r[0].target(SessionAction::CancelQuery).is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "Requires disposable loopback SQL Server with DBEAR_MSSQL_PORT and DBEAR_MSSQL_PASSWORD"]
    async fn mssql_live_diagnostics_and_limited_visibility() {
        use database::{Engine, Profile, TlsMode, admin::Report};
        let profile = Profile {
            engine: Engine::SqlServer,
            host: "127.0.0.1".into(),
            database: "dbear".into(),
            user: "sa".into(),
            port: std::env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
            tls: TlsMode::Require,
            ..Default::default()
        };
        let (mut client, _, _) =
            crate::connect(&profile, std::env::var("DBEAR_MSSQL_PASSWORD").unwrap())
                .await
                .unwrap();
        let mut count = 0;
        for &report in Report::ALL {
            if let Some((_, sql)) = crate::admin::detail(report, "dbo") {
                let set = rows(&mut client, &sql)
                    .await
                    .unwrap_or_else(|err| panic!("{report:?} {err}"));
                assert!(!set.columns.is_empty());
                count += 1;
            }
        }
        assert_eq!(count, 17);
        let user = format!("dbear_dba_reader_{}", std::process::id());
        rows(
            &mut client,
            &format!(
                "BEGIN TRANSACTION; CREATE USER [{user}] WITHOUT LOGIN; EXECUTE AS USER=N'{user}';"
            ),
        )
        .await
        .unwrap();
        let Event::Sessions(visible) = list(&mut client).await.unwrap() else {
            panic!()
        };
        assert!(visible.iter().any(|s| s.is_current));
        assert!(
            visible
                .iter()
                .all(|s| s.backend_start.is_none() && s.target(SessionAction::Terminate).is_none())
        );
        let health = rows(&mut client, crate::admin::report(Report::Health).unwrap())
            .await
            .unwrap_err();
        assert!(crate::admin::permission_limited(&health), "{health}");
        let basic = rows(&mut client, crate::admin::HEALTH_LIMITED)
            .await
            .unwrap();
        assert!(basic.rows[0][2..8].iter().all(Option::is_none));
        rows(&mut client, "REVERT; ROLLBACK;").await.unwrap();
        let exists = rows(
            &mut client,
            &format!("SELECT DATABASE_PRINCIPAL_ID(N'{user}')"),
        )
        .await
        .unwrap();
        assert!(exists.rows[0][0].is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "Requires disposable loopback SQL Server with DBEAR_MSSQL_PORT and DBEAR_MSSQL_PASSWORD"]
    async fn mssql_live_monitor_showplan_blockers_and_reused_ids() {
        use database::{Engine, Profile, TlsMode};
        let profile = Profile {
            engine: Engine::SqlServer,
            host: "127.0.0.1".into(),
            database: "dbear".into(),
            user: "sa".into(),
            port: std::env::var("DBEAR_MSSQL_PORT").unwrap().parse().unwrap(),
            tls: TlsMode::Require,
            ..Default::default()
        };
        let open = || crate::connect(&profile, std::env::var("DBEAR_MSSQL_PASSWORD").unwrap());
        let (mut monitor, _, _) = open().await.unwrap();
        let (mut writer, _, blocker) = open().await.unwrap();
        let (mut reader, _, id) = open().await.unwrap();
        let pid = id.parse::<i32>().unwrap();
        let table = format!("##DBearMonitor_{}", std::process::id());
        rows(
            &mut writer,
            &format!("CREATE TABLE {table}(id int PRIMARY KEY); INSERT {table} VALUES (1);"),
        )
        .await
        .unwrap();
        let token = Control::default();
        let Event::SessionPlan(plan) = selection(
            &mut monitor,
            "SELECT object_id FROM sys.objects WHERE type='U'",
            false,
            &token,
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert!(plan[0].contains("RelOp"));
        let Event::SessionPlan(actual) = selection(
            &mut monitor,
            &format!("SELECT id FROM {table}"),
            true,
            &token,
        )
        .await
        .unwrap() else {
            panic!()
        };
        assert!(
            actual[0].contains("RunTimeCountersPerThread")
                && actual[0].contains("ActualRows=\"1\"")
        );
        for stmt in [
            format!("SELECT id FROM {table} WITH (XLOCK)"),
            format!("WITH t AS (SELECT * FROM {table}) DELETE FROM t"),
            "SELECT 1 SET STATISTICS XML OFF".into(),
            "SELECT 1/0".into(),
        ] {
            assert!(
                selection(&mut monitor, &stmt, true, &token).await.is_err(),
                "{stmt}"
            );
        }
        assert_eq!(
            rows(&mut monitor, "SELECT @@TRANCOUNT").await.unwrap().rows[0][0].as_deref(),
            Some("0")
        );
        assert!(
            selection(
                &mut monitor,
                "SELECT * FROM [#dbear_missing]",
                false,
                &token
            )
            .await
            .is_err()
        );
        assert_eq!(
            rows(&mut monitor, "SELECT 42").await.unwrap().rows[0][0].as_deref(),
            Some("42")
        );
        rows(
            &mut writer,
            &format!("BEGIN TRANSACTION; UPDATE {table} SET id=2"),
        )
        .await
        .unwrap();
        let query = format!("SELECT id FROM {table} WITH (READCOMMITTEDLOCK) WHERE id=2");
        let observe = async {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(12);
            let row = loop {
                let Event::Sessions(clients) = list(&mut monitor).await.unwrap() else {
                    panic!()
                };
                if let Some(row) = clients
                    .into_iter()
                    .find(|r| r.pid == pid && !r.diagnostics.blockers.is_empty())
                {
                    break row;
                }
                assert!(
                    std::time::Instant::now() < until,
                    "waited for blocking session"
                );
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
            };
            assert_eq!(row.diagnostics.blockers[0].pid.to_string(), blocker);
            assert!(row.target(SessionAction::CancelQuery).is_none());
            let target = row.plan_target().unwrap();
            assert!(matches!(
                explain(&mut monitor, target.clone()).await.unwrap(),
                Event::SessionPlan(_)
            ));
            assert!(
                control(&mut monitor, target, SessionAction::CancelQuery)
                    .await
                    .is_err()
            );
            let mut changed = row.target(SessionAction::Terminate).unwrap();
            changed.backend_start.push('X');
            assert!(
                control(&mut monitor, changed, SessionAction::Terminate)
                    .await
                    .is_err()
            );
            rows(&mut writer, "ROLLBACK").await.unwrap();
            row
        };
        let (result, row) = tokio::join!(rows(&mut reader, &query), observe);
        assert!(result.unwrap().rows.is_empty());
        assert!(
            explain(&mut monitor, row.plan_target().unwrap())
                .await
                .is_err()
        );
        let target = row.target(SessionAction::Terminate).unwrap();
        assert!(matches!(
            control(&mut monitor, target.clone(), SessionAction::Terminate)
                .await
                .unwrap(),
            Event::SessionControlled
        ));
        // KILL is acknowledged before the remote socket is necessarily closed.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let Event::Sessions(clients) = list(&mut monitor).await.unwrap() else {
                panic!()
            };
            if !clients
                .iter()
                .any(|r| r.target(SessionAction::Terminate).as_ref() == Some(&target))
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "session still visible after KILL"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let ended=rows(&mut reader,"SELECT @@SPID, connection_id, connect_time FROM sys.dm_exec_connections WHERE session_id=@@SPID").await;
        assert!(ended.is_err(), "{target:?} {ended:?}");
        assert!(
            control(&mut monitor, target, SessionAction::Terminate)
                .await
                .is_err()
        );
        rows(&mut writer, &format!("DROP TABLE {table}"))
            .await
            .unwrap();
    }
}

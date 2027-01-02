//! MySQL 8 diagnostic queries. Schema reports follow the selected database;
//! activity, storage and replication deliberately describe the whole server.
//! Column positions feed the DBA center's navigation, comparison and delta views.
use database::admin::Report;

/// Basic server counters remain available to logins without access to the
/// Performance Schema. Missing transaction and lock counts stay unknown.
pub const HEALTH_LIMITED: &str = "SHOW GLOBAL STATUS WHERE Variable_name IN
 ('Threads_running','Threads_connected','Innodb_buffer_pool_reads','Innodb_buffer_pool_read_requests',
  'Uptime','Slow_queries','Created_tmp_disk_tables','Innodb_row_lock_time','Aborted_connects')";

pub fn report(kind: Report) -> Option<&'static str> {
    use Report::*;
    Some(match kind {
        Health => {
            r#"SELECT NOW() AS `Coleta`, @@server_uuid AS `UUID do servidor`,
  MAX(IF(VARIABLE_NAME='Threads_running', VARIABLE_VALUE, NULL)) AS `Ativas`,
  (SELECT COUNT(*) FROM performance_schema.events_transactions_current x
   JOIN performance_schema.threads t USING (THREAD_ID)
   WHERE x.STATE='ACTIVE' AND t.PROCESSLIST_COMMAND='Sleep') AS `Ociosas em TX`,
  (SELECT COUNT(DISTINCT REQUESTING_THREAD_ID) FROM performance_schema.data_lock_waits) AS `Bloqueadas no InnoDB`,
  MAX(IF(VARIABLE_NAME='Threads_connected', VARIABLE_VALUE, NULL)) AS `Sessões`,
  (SELECT SUM(COUNT_STAR) FROM performance_schema.events_transactions_summary_global_by_event_name) AS `Transações`,
  MAX(IF(VARIABLE_NAME='Innodb_buffer_pool_reads', VARIABLE_VALUE, NULL)) AS `Leituras físicas InnoDB`,
  MAX(IF(VARIABLE_NAME='Innodb_buffer_pool_read_requests', VARIABLE_VALUE, NULL)) AS `Leituras lógicas InnoDB`,
  MAX(IF(VARIABLE_NAME='Slow_queries', VARIABLE_VALUE, NULL)) AS `Consultas lentas`,
  VERSION() AS version, @@max_connections AS `Limite de conexões`,
  MAX(IF(VARIABLE_NAME='Uptime', VARIABLE_VALUE, NULL)) AS `Tempo ativo (s)`,
  MAX(IF(VARIABLE_NAME='Created_tmp_disk_tables', VARIABLE_VALUE, NULL)) AS `Temporárias em disco`,
  MAX(IF(VARIABLE_NAME='Innodb_row_lock_time', VARIABLE_VALUE, NULL)) AS `Espera por registros (ms)`,
  MAX(IF(VARIABLE_NAME='Aborted_connects', VARIABLE_VALUE, NULL)) AS `Conexões com falha`,
  @@global.read_only AS `Somente leitura`, @@event_scheduler AS `Event Scheduler`
FROM performance_schema.global_status"#
        }
        Top => {
            r#"SELECT SCHEMA_NAME, DIGEST, DIGEST_TEXT AS `SQL`,
  COUNT_STAR AS `Chamadas`, ROUND(SUM_TIMER_WAIT / 1e9, 3) AS `Tempo (ms)`,
  SUM_ROWS_EXAMINED AS `Linhas examinadas`, SUM_ROWS_SENT AS `Linhas enviadas`,
  LAST_SEEN AS `Última execução`, FIRST_SEEN AS `Primeira execução`, @@server_uuid AS `Servidor`,
  SUM_NO_INDEX_USED AS `Sem índice`, SUM_CREATED_TMP_DISK_TABLES AS `Temporárias em disco`,
  SUM_ERRORS AS `Erros`, ROUND(SUM_LOCK_TIME / 1e9, 3) AS `Bloqueios (ms)`
FROM performance_schema.events_statements_summary_by_digest
WHERE DIGEST IS NOT NULL ORDER BY SUM_TIMER_WAIT DESC LIMIT 300"#
        }
        Tx => {
            r#"SELECT x.TRX_MYSQL_THREAD_ID AS `Conexão`, x.TRX_ID, x.TRX_STATE AS state,
  x.TRX_STARTED AS xact_start, TIMESTAMPDIFF(SECOND,x.TRX_STARTED,NOW()) AS elapsed_seconds,
  x.TRX_WAIT_STARTED AS `Espera desde`, x.TRX_ROWS_LOCKED AS `Linhas bloqueadas`,
  x.TRX_ROWS_MODIFIED AS `Linhas alteradas`, x.TRX_ISOLATION_LEVEL AS `Isolamento`,
  x.TRX_IS_READ_ONLY AS `Somente leitura`, x.TRX_QUERY AS `SQL`
FROM information_schema.innodb_trx x ORDER BY x.TRX_STARTED LIMIT 950"#
        }
        Wait => {
            r#"SELECT t.PROCESSLIST_ID AS `Conexão`, t.PROCESSLIST_USER AS username,
  t.PROCESSLIST_STATE AS state, e.EVENT_NAME AS wait_event,
  ROUND(e.TIMER_WAIT/1e9,3) AS `Espera (ms)`, e.OBJECT_SCHEMA AS schema_name,
  e.OBJECT_NAME AS `Objeto`, e.INDEX_NAME, b.PROCESSLIST_ID AS `Bloqueador InnoDB`,
  t.PROCESSLIST_INFO AS `SQL`
FROM performance_schema.threads t
LEFT JOIN performance_schema.events_waits_current e ON e.THREAD_ID=t.THREAD_ID AND e.END_EVENT_ID IS NULL
LEFT JOIN performance_schema.data_lock_waits d ON d.REQUESTING_THREAD_ID=t.THREAD_ID
LEFT JOIN performance_schema.threads b ON b.THREAD_ID=d.BLOCKING_THREAD_ID
WHERE t.PROCESSLIST_ID <> CONNECTION_ID() AND t.PROCESSLIST_COMMAND <> 'Sleep'
  AND (e.EVENT_NAME IS NOT NULL OR d.REQUESTING_THREAD_ID IS NOT NULL OR t.PROCESSLIST_STATE LIKE '%wait%')
ORDER BY e.TIMER_WAIT DESC LIMIT 950"#
        }
        Progress => {
            r#"SELECT t.PROCESSLIST_ID AS `Conexão`, s.EVENT_NAME AS opname,
  s.WORK_COMPLETED AS sofar, s.WORK_ESTIMATED AS totalwork,
  ROUND(s.WORK_COMPLETED * 100 / NULLIF(s.WORK_ESTIMATED,0),2) AS pct,
  ROUND(s.TIMER_WAIT/1e12,3) AS elapsed_seconds, t.PROCESSLIST_INFO AS `SQL`
FROM performance_schema.events_stages_current s JOIN performance_schema.threads t USING(THREAD_ID)
WHERE s.END_EVENT_ID IS NULL AND t.PROCESSLIST_ID <> CONNECTION_ID()
ORDER BY s.TIMER_WAIT DESC LIMIT 950"#
        }
        Settings => {
            r#"SELECT g.VARIABLE_NAME AS name, g.VARIABLE_VALUE AS setting, s.VARIABLE_VALUE AS `Sessão`,
  i.VARIABLE_SOURCE AS source, i.MIN_VALUE AS min_val, i.MAX_VALUE AS max_val,
  i.VARIABLE_PATH AS `Arquivo`, i.SET_TIME AS `Última alteração`, i.SET_USER AS `Alterado por`
FROM performance_schema.global_variables g
LEFT JOIN performance_schema.session_variables s USING(VARIABLE_NAME)
LEFT JOIN performance_schema.variables_info i USING(VARIABLE_NAME)
ORDER BY g.VARIABLE_NAME LIMIT 950"#
        }
        Spfile => {
            r#"SELECT p.VARIABLE_NAME AS name, p.VARIABLE_VALUE AS `Persistido`,
  g.VARIABLE_VALUE AS `Global em uso`, @@persisted_globals_load AS `Carregar ao iniciar`
FROM performance_schema.persisted_variables p LEFT JOIN performance_schema.global_variables g
USING(VARIABLE_NAME) ORDER BY p.VARIABLE_NAME LIMIT 950"#
        }
        Structure => {
            r#"SELECT c.TABLE_NAME, c.COLUMN_NAME, c.COLUMN_TYPE AS type,
  LEFT(c.IS_NULLABLE,1) AS `Aceita NULL`, c.COLUMN_DEFAULT AS `Padrão`,
  c.EXTRA, c.GENERATION_EXPRESSION AS `Expressão gerada`, c.ORDINAL_POSITION AS column_id,
  (SELECT GROUP_CONCAT(DISTINCT REFERENCED_TABLE_NAME ORDER BY REFERENCED_TABLE_NAME SEPARATOR 0x1F)
    FROM information_schema.key_column_usage k WHERE k.TABLE_SCHEMA=c.TABLE_SCHEMA
      AND k.TABLE_NAME=c.TABLE_NAME AND k.REFERENCED_TABLE_SCHEMA=c.TABLE_SCHEMA) AS `Dependências`,
  c.COLLATION_NAME AS `Collation`, c.COLUMN_COMMENT AS `Comentário`, c.COLUMN_KEY AS `Chave`
FROM information_schema.columns c JOIN information_schema.tables t USING(TABLE_SCHEMA,TABLE_NAME)
WHERE c.TABLE_SCHEMA=DATABASE() AND t.TABLE_TYPE='BASE TABLE'
ORDER BY c.TABLE_NAME,c.ORDINAL_POSITION LIMIT 950"#
        }
        Constraints => {
            r#"SELECT c.TABLE_NAME,c.CONSTRAINT_NAME,c.CONSTRAINT_TYPE,c.ENFORCED AS `Ativa`,
  (SELECT GROUP_CONCAT(k.COLUMN_NAME ORDER BY k.ORDINAL_POSITION SEPARATOR ', ')
   FROM information_schema.key_column_usage k WHERE k.CONSTRAINT_SCHEMA=c.CONSTRAINT_SCHEMA
     AND k.TABLE_NAME=c.TABLE_NAME AND k.CONSTRAINT_NAME=c.CONSTRAINT_NAME) AS `Colunas`,
  cc.CHECK_CLAUSE AS definition, r.UNIQUE_CONSTRAINT_SCHEMA AS `Schema referenciado`,
  r.REFERENCED_TABLE_NAME AS `Tabela referenciada`, r.UPDATE_RULE AS `ON UPDATE`, r.DELETE_RULE AS `ON DELETE`
FROM information_schema.table_constraints c
LEFT JOIN information_schema.check_constraints cc ON c.CONSTRAINT_TYPE='CHECK'
 AND c.CONSTRAINT_SCHEMA=cc.CONSTRAINT_SCHEMA AND c.CONSTRAINT_NAME=cc.CONSTRAINT_NAME
LEFT JOIN information_schema.referential_constraints r ON c.CONSTRAINT_TYPE='FOREIGN KEY'
 AND c.CONSTRAINT_SCHEMA=r.CONSTRAINT_SCHEMA AND c.TABLE_NAME=r.TABLE_NAME AND c.CONSTRAINT_NAME=r.CONSTRAINT_NAME
WHERE c.TABLE_SCHEMA=DATABASE() ORDER BY c.TABLE_NAME,c.CONSTRAINT_NAME LIMIT 950"#
        }
        Dependencies => {
            r#"SELECT 'FK' AS type, TABLE_NAME AS `Objeto`, CONSTRAINT_NAME,
 UNIQUE_CONSTRAINT_SCHEMA AS `Schema referenciado`, REFERENCED_TABLE_NAME AS `Referência`, 'TABLE' AS `Tipo da referência`
FROM information_schema.referential_constraints WHERE CONSTRAINT_SCHEMA=DATABASE()
UNION ALL
SELECT 'VIEW',v.VIEW_NAME,'',v.TABLE_SCHEMA,v.TABLE_NAME,IF(t.TABLE_TYPE='VIEW','VIEW','TABLE')
FROM information_schema.view_table_usage v
LEFT JOIN information_schema.tables t USING(TABLE_SCHEMA,TABLE_NAME) WHERE v.VIEW_SCHEMA=DATABASE()
UNION ALL
SELECT 'TRIGGER',TRIGGER_NAME,'',EVENT_OBJECT_SCHEMA,EVENT_OBJECT_TABLE,'TABLE'
FROM information_schema.triggers WHERE TRIGGER_SCHEMA=DATABASE()
ORDER BY 1,2,3 LIMIT 950"#
        }
        Code => {
            r#"SELECT ROUTINE_NAME AS name,ROUTINE_TYPE AS type,ROUTINE_DEFINITION AS definition,
 DEFINER,SECURITY_TYPE,SQL_MODE FROM information_schema.routines WHERE ROUTINE_SCHEMA=DATABASE()
UNION ALL SELECT TABLE_NAME,'VIEW',VIEW_DEFINITION,DEFINER,SECURITY_TYPE,NULL
 FROM information_schema.views WHERE TABLE_SCHEMA=DATABASE()
UNION ALL SELECT TRIGGER_NAME,'TRIGGER',ACTION_STATEMENT,DEFINER,NULL,SQL_MODE
 FROM information_schema.triggers WHERE TRIGGER_SCHEMA=DATABASE()
UNION ALL SELECT EVENT_NAME,'EVENT',EVENT_DEFINITION,DEFINER,NULL,SQL_MODE
 FROM information_schema.events WHERE EVENT_SCHEMA=DATABASE()
ORDER BY 1,2 LIMIT 950"#
        }
        Roles => {
            r#"SELECT CONCAT(QUOTE(User),'@',QUOTE(Host)) AS `Conta`,User AS username,Host,
 account_locked AS `Bloqueada`,plugin AS `Autenticação`,password_expired AS `Senha expirada`,
 password_last_changed AS `Última troca`,ssl_type AS `Exigência TLS`,max_user_connections AS `Limite de conexões`
FROM mysql.user ORDER BY User,Host LIMIT 950"#
        }
        Grants => {
            r#"SELECT CONCAT(QUOTE(TO_USER),'@',QUOTE(TO_HOST)) AS `Conta`,
 CONCAT(QUOTE(FROM_USER),'@',QUOTE(FROM_HOST)) AS granted_role,WITH_ADMIN_OPTION AS `Pode administrar`,
 TO_USER,TO_HOST,FROM_USER,FROM_HOST FROM mysql.role_edges ORDER BY 1,2 LIMIT 950"#
        }
        Access => {
            r#"SELECT TABLE_SCHEMA,TABLE_NAME,GRANTEE,PRIVILEGE_TYPE,IS_GRANTABLE
FROM information_schema.table_privileges WHERE TABLE_SCHEMA=DATABASE() ORDER BY 2,3,4 LIMIT 950"#
        }
        DefaultAccess => {
            r#"SELECT GRANTEE, 'GLOBAL' AS `Escopo`, PRIVILEGE_TYPE, IS_GRANTABLE
FROM information_schema.user_privileges
UNION ALL SELECT GRANTEE,TABLE_SCHEMA,PRIVILEGE_TYPE,IS_GRANTABLE
FROM information_schema.schema_privileges WHERE TABLE_SCHEMA=DATABASE() ORDER BY 1,2,3 LIMIT 950"#
        }
        Space => {
            r#"SELECT TABLE_SCHEMA, COUNT(*) AS `Tabelas`, SUM(DATA_LENGTH+INDEX_LENGTH) AS bytes,
 SUM(DATA_LENGTH) AS `Dados (B)`,SUM(INDEX_LENGTH) AS `Índices (B)`,SUM(TABLE_ROWS) AS num_rows
FROM information_schema.tables WHERE TABLE_TYPE='BASE TABLE'
GROUP BY TABLE_SCHEMA ORDER BY bytes DESC LIMIT 950"#
        }
        Files => {
            r#"SELECT t.NAME AS tablespace_name, d.PATH AS file_name, t.SPACE_TYPE AS type,
 t.FILE_SIZE AS bytes,t.ALLOCATED_SIZE AS `Alocado (B)`, t.PAGE_SIZE AS `Página (B)`,
 t.ENCRYPTION AS `Criptografia`, t.STATE
FROM information_schema.innodb_tablespaces t LEFT JOIN information_schema.innodb_datafiles d USING(SPACE)
ORDER BY bytes DESC LIMIT 950"#
        }
        Tables => {
            r#"SELECT TABLE_SCHEMA, TABLE_NAME, DATA_LENGTH+INDEX_LENGTH AS `Bytes`, TABLE_ROWS AS num_rows,
 DATA_LENGTH AS `Dados (B)`, INDEX_LENGTH AS `Índices (B)`, DATA_FREE AS `Livre no tablespace (B)`,
 ENGINE,ROW_FORMAT,TABLE_COLLATION,AUTO_INCREMENT,UPDATE_TIME AS `Atualização`
FROM information_schema.tables WHERE TABLE_SCHEMA=DATABASE() AND TABLE_TYPE='BASE TABLE'
ORDER BY 3 DESC,2 LIMIT 950"#
        }
        Indexes => {
            r#"SELECT TABLE_SCHEMA, INDEX_NAME, TABLE_NAME, INDEX_TYPE,
 IF(NON_UNIQUE=0,'SIM','NÃO') AS indisunique, IS_VISIBLE AS `Visível`,
 GROUP_CONCAT(COALESCE(COLUMN_NAME,EXPRESSION) ORDER BY SEQ_IN_INDEX SEPARATOR ', ') AS `Colunas`,
 MAX(CARDINALITY) AS distinct_keys,INDEX_COMMENT AS `Comentário`
FROM information_schema.statistics WHERE TABLE_SCHEMA=DATABASE()
GROUP BY TABLE_SCHEMA,INDEX_NAME,TABLE_NAME,INDEX_TYPE,NON_UNIQUE,IS_VISIBLE,INDEX_COMMENT
ORDER BY TABLE_NAME,INDEX_NAME LIMIT 950"#
        }
        Partitions => {
            r#"SELECT TABLE_SCHEMA,TABLE_NAME,PARTITION_NAME,SUBPARTITION_NAME AS `Subpartição`,
 PARTITION_METHOD AS type, PARTITION_EXPRESSION AS `Expressão`,PARTITION_DESCRIPTION AS description,
 TABLE_ROWS AS num_rows,DATA_LENGTH+INDEX_LENGTH AS bytes
FROM information_schema.partitions WHERE TABLE_SCHEMA=DATABASE() AND PARTITION_NAME IS NOT NULL
ORDER BY TABLE_NAME,PARTITION_ORDINAL_POSITION,SUBPARTITION_ORDINAL_POSITION LIMIT 950"#
        }
        Replica => {
            r#"SELECT c.CHANNEL_NAME AS `Canal`,c.SOURCE_UUID,c.SERVICE_STATE AS `Recepção`,
 a.SERVICE_STATE AS `Aplicação`,a.REMAINING_DELAY AS `Atraso configurado restante (s)`,
 c.LAST_HEARTBEAT_TIMESTAMP AS `Último heartbeat`, c.LAST_ERROR_MESSAGE AS `Erro de recepção`,
 w.WORKER_ID AS `Worker`,w.LAST_ERROR_MESSAGE AS `Erro de aplicação`,w.LAST_APPLIED_TRANSACTION
FROM performance_schema.replication_connection_status c
LEFT JOIN performance_schema.replication_applier_status a USING(CHANNEL_NAME)
LEFT JOIN performance_schema.replication_applier_status_by_worker w USING(CHANNEL_NAME)
ORDER BY c.CHANNEL_NAME,w.WORKER_ID LIMIT 950"#
        }
        Slots => "SHOW BINARY LOGS",
        Backups => {
            r#"SELECT @@GLOBAL.log_bin AS `Binlog`,@@GLOBAL.binlog_expire_logs_seconds AS `Retenção (s)`,
 @@GLOBAL.gtid_mode AS `Modo GTID`,@@GLOBAL.gtid_executed AS `GTIDs executados`,
 @@GLOBAL.gtid_purged AS `GTIDs removidos`,@@GLOBAL.sync_binlog AS `Sincronizar binlog`,
 @@GLOBAL.innodb_flush_log_at_trx_commit AS `Flush InnoDB`"#
        }
        Jobs => {
            r#"SELECT EVENT_NAME AS `Evento`, EVENT_TYPE AS type, DEFINER AS `Executor`, EVENT_SCHEMA AS schema_name,
 STATUS,COALESCE(EXECUTE_AT,STARTS) AS `Início ou execução única`,TIME_ZONE AS `Fuso`,
 CONCAT(INTERVAL_VALUE,' ',INTERVAL_FIELD) AS `Intervalo`,ENDS AS `Fim`,LAST_EXECUTED AS `Última execução`,
 @@event_scheduler AS `Scheduler`
FROM information_schema.events WHERE EVENT_SCHEMA=DATABASE() ORDER BY EVENT_NAME LIMIT 950"#
        }
        Runs => {
            r#"SELECT EVENT_NAME AS `Evento`,EVENT_TYPE AS type, DEFINER AS `Executor`,EVENT_SCHEMA AS schema_name,
 'REGISTRADA' AS status,LAST_EXECUTED AS `Último início`,TIME_ZONE AS `Fuso`,STATUS AS `Estado do evento`
FROM information_schema.events WHERE EVENT_SCHEMA=DATABASE() AND LAST_EXECUTED IS NOT NULL
ORDER BY LAST_EXECUTED DESC LIMIT 500"#
        }
        Audit => {
            r#"SELECT VARIABLE_NAME AS name, VARIABLE_VALUE AS setting
FROM performance_schema.global_variables
WHERE VARIABLE_NAME IN ('general_log','general_log_file','slow_query_log','slow_query_log_file',
 'log_output','long_query_time','log_error','log_error_verbosity','log_queries_not_using_indexes',
 'audit_log_policy','audit_log_format','audit_log_file','audit_log_strategy')
ORDER BY VARIABLE_NAME"#
        }
        Inventory => {
            r#"SELECT @@hostname AS `Servidor`,@@port AS `Porta`,VERSION() AS version,
 @@version_comment AS `Distribuição`,@@server_uuid AS `UUID`,CURRENT_USER() AS `Conta autenticada`,
 USER() AS `Cliente`,CURRENT_ROLE() AS `Papéis`,CONNECTION_ID() AS `Conexão`,DATABASE() AS `Banco`,
 @@transaction_isolation AS `Isolamento`,@@sql_mode AS `SQL mode`,@@session.time_zone AS `Fuso`,
 @@character_set_connection AS `Charset`,@@collation_connection AS `Collation`,@@performance_schema AS `Performance Schema`"#
        }
        Rac | Ash | Awr | Addm | SqlMonitor => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mysql::{Conn, Opts, prelude::Queryable};

    #[test]
    fn all_mysql_reports_are_single_statements() {
        let mut count = 0;
        for sql in Report::ALL.iter().copied().filter_map(report) {
            assert_eq!(database::mysql_sql::statements(sql).len(), 1);
            count += 1;
        }
        assert_eq!(count, 27);
    }

    #[test]
    #[ignore = "DBEAR_MYSQL_ADMIN_URL deve apontar para um schema de teste com privilégios DBA"]
    fn live_reports() {
        let url = std::env::var("DBEAR_MYSQL_ADMIN_URL").unwrap();
        let mut conn = Conn::new(Opts::from_url(&url).unwrap()).unwrap();
        let basic = conn.query::<(String, String), _>(HEALTH_LIMITED).unwrap();
        assert!(basic.iter().any(|(name, _)| name == "Threads_running"));
        for kind in Report::ALL {
            if let Some(sql) = report(*kind) {
                let rows = conn
                    .query::<mysql::Row, _>(sql)
                    .unwrap_or_else(|e| panic!("{kind:?}: {e}"));
                if *kind == Report::Replica
                    && let Ok(source) = std::env::var("DBEAR_MYSQL_TEST_SOURCE_UUID")
                {
                    assert!(
                        rows.iter().any(|r| {
                            r.get::<String, _>(1).as_deref() == Some(source.as_str())
                                && r.get::<String, _>(2).as_deref() == Some("ON")
                                && r.get::<String, _>(3).as_deref() == Some("ON")
                        }),
                        "Replication not healthy for {source}: {rows:?}"
                    );
                    assert_eq!(
                        conn.query_first::<u32, _>("SELECT id FROM dbear_replica.probe")
                            .unwrap(),
                        Some(42)
                    );
                }
            }
        }
    }
}

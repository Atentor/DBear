//! SQL Server 2017+ diagnostics. The caller substitutes {schema} with a
//! Unicode string literal bound to the authenticated workspace. Column order
//! is shared with the DBA center's deltas, calendar, navigation and comparisons.
use database::admin::Report;

/// Secondary, read-only diagnostics open in an editor for review. A schema
/// name is always a string literal, even when it contains a closing bracket.
pub fn detail(report: Report, schema: &str) -> Option<(&'static str, String)> {
    if schema.is_empty() || schema.contains('\0') {
        return None;
    }
    let (label, sql) = match report {
        Report::Health => (
            "Memória das consultas",
            r#"SELECT TOP (950) m.session_id AS spid,m.request_id,m.request_time,m.grant_time,
 m.requested_memory_kb,m.required_memory_kb,m.granted_memory_kb,m.used_memory_kb,m.max_used_memory_kb,
 m.wait_time_ms,m.dop,DB_NAME(r.database_id) AS banco,r.status,r.wait_type,t.text AS lote
FROM sys.dm_exec_query_memory_grants m
LEFT JOIN sys.dm_exec_requests r ON r.session_id=m.session_id AND r.request_id=m.request_id
OUTER APPLY sys.dm_exec_sql_text(m.sql_handle) t
WHERE m.session_id<>@@SPID ORDER BY CASE WHEN m.grant_time IS NULL THEN 0 ELSE 1 END,m.requested_memory_kb DESC;"#,
        ),
        Report::Top => (
            "Query Store · últimas 24 h",
            r#"SELECT TOP (300) q.query_id,p.plan_id,p.is_forced_plan AS plano_forcado,p.last_force_failure_reason_desc AS falha,
 a.execucoes,a.tempo_ms,a.cpu_ms,a.ultima_execucao,t.query_sql_text
FROM sys.query_store_query q JOIN sys.query_store_query_text t ON t.query_text_id=q.query_text_id
JOIN sys.query_store_plan p ON p.query_id=q.query_id
CROSS APPLY (SELECT SUM(r.count_executions) AS execucoes, SUM(r.avg_duration*r.count_executions)/1000.0 AS tempo_ms,
 SUM(r.avg_cpu_time*r.count_executions)/1000.0 AS cpu_ms, MAX(r.last_execution_time) AS ultima_execucao
 FROM sys.query_store_runtime_stats r JOIN sys.query_store_runtime_stats_interval i ON i.runtime_stats_interval_id=r.runtime_stats_interval_id
 WHERE r.plan_id=p.plan_id AND i.end_time>DATEADD(hour,-24,SYSUTCDATETIME())) a
WHERE a.execucoes>0 ORDER BY a.tempo_ms DESC;"#,
        ),
        Report::Tx => (
            "Transações com versões de linha",
            r#"SELECT TOP (950) s.session_id AS spid,s.transaction_id,s.elapsed_time_seconds,s.is_snapshot,
 s.max_version_chain_traversed,s.average_version_chain_traversed,s.transaction_sequence_num,
 s.first_snapshot_sequence_num,u.login_name,u.host_name,u.program_name
FROM sys.dm_tran_active_snapshot_database_transactions s
JOIN sys.dm_tran_database_transactions d ON d.transaction_id=s.transaction_id
LEFT JOIN sys.dm_exec_sessions u ON u.session_id=s.session_id
WHERE d.database_id=DB_ID() AND s.session_id<>@@SPID ORDER BY s.elapsed_time_seconds DESC;"#,
        ),
        Report::Wait => (
            "Bloqueios por recurso",
            r#"SELECT TOP (950) l.request_session_id AS spid, l.resource_type AS tipo,l.request_mode AS modo,
 l.request_status AS estado, l.request_owner_type AS proprietario,l.resource_description AS recurso,
 l.resource_associated_entity_id AS entidade, r.blocking_session_id AS bloqueador,r.wait_type,r.wait_time
FROM sys.dm_tran_locks l LEFT JOIN sys.dm_exec_requests r ON r.session_id=l.request_session_id AND r.request_id=l.request_request_id
WHERE l.resource_database_id=DB_ID() AND l.request_session_id<>@@SPID
ORDER BY CASE WHEN l.request_status='GRANT' THEN 1 ELSE 0 END,l.request_session_id;"#,
        ),
        Report::Progress => (
            "Operações de índice retomáveis",
            r#"SELECT TOP (950) SCHEMA_NAME(t.schema_id) AS esquema,t.name AS tabela,r.name AS indice,
 r.partition_number,r.state_desc,r.start_time,r.last_pause_time,r.total_execution_time,
 r.percent_complete,r.page_count,r.last_max_dop_used,r.sql_text
FROM sys.index_resumable_operations r JOIN sys.tables t ON t.object_id=r.object_id
WHERE t.schema_id=SCHEMA_ID({schema}) ORDER BY r.start_time;"#,
        ),
        Report::Tables => (
            "Estatísticas e modificações",
            r#"SELECT TOP (950) t.name AS tabela,s.name AS estatistica,s.auto_created,s.user_created,
 s.no_recompute,s.is_incremental,p.last_updated,p.rows,p.rows_sampled,p.steps,p.modification_counter,
 100.0*p.modification_counter/NULLIF(p.rows,0) AS percentual_modificado
FROM sys.tables t JOIN sys.stats s ON s.object_id=t.object_id
OUTER APPLY sys.dm_db_stats_properties(s.object_id,s.stats_id) p
WHERE t.schema_id=SCHEMA_ID({schema}) ORDER BY p.modification_counter DESC,t.name,s.name;"#,
        ),
        Report::Indexes => (
            "Índices sugeridos pelo servidor",
            r#"SELECT TOP (300) SCHEMA_NAME(o.schema_id) AS esquema,o.name AS tabela,
 d.equality_columns,d.inequality_columns,d.included_columns,s.user_seeks,s.user_scans,s.last_user_seek,s.avg_user_impact
FROM sys.dm_db_missing_index_details d JOIN sys.dm_db_missing_index_groups g ON g.index_handle=d.index_handle
JOIN sys.dm_db_missing_index_group_stats s ON s.group_handle=g.index_group_handle JOIN sys.tables o ON o.object_id=d.object_id
WHERE d.database_id=DB_ID() AND o.schema_id=SCHEMA_ID({schema})
ORDER BY s.avg_user_impact DESC,s.user_seeks DESC;"#,
        ),
        Report::Slots => (
            "Ocupação do log",
            r#"SELECT DB_NAME() AS banco,total_log_size_in_bytes,used_log_space_in_bytes, used_log_space_in_percent,
 log_space_in_bytes_since_last_backup FROM sys.dm_db_log_space_usage;"#,
        ),
        Report::Access => (
            "Minhas permissões neste schema",
            r#"SELECT TOP (950) o.name AS objeto,o.type_desc AS tipo,p.permission_name AS permissao,p.subentity_name AS coluna
FROM sys.objects o CROSS APPLY sys.fn_my_permissions(QUOTENAME(SCHEMA_NAME(o.schema_id))+N'.'+QUOTENAME(o.name),N'OBJECT') p
WHERE o.schema_id=SCHEMA_ID({schema}) AND o.type IN ('U','V','P','FN','IF','TF') AND o.is_ms_shipped=0
ORDER BY o.name,p.permission_name,p.subentity_name;"#,
        ),
        Report::Roles => (
            "Usuários e logins visíveis",
            r#"SELECT TOP (950) u.name AS usuario,u.type_desc AS tipo,u.authentication_type_desc AS autenticacao,
 u.default_schema_name AS esquema_padrao,l.name AS login_visivel,l.is_disabled,l.create_date,l.modify_date
FROM sys.database_principals u LEFT JOIN sys.server_principals l ON l.sid=u.sid
WHERE u.type IN ('S','U','G','E','X') ORDER BY u.name;"#,
        ),
        Report::Replica => (
            "Filas do Always On",
            r#"SELECT TOP (950) g.name AS grupo,r.replica_server_name AS replica,d.database_name AS banco,
 s.is_local,s.synchronization_state_desc,s.synchronization_health_desc,s.is_suspended,s.suspend_reason_desc,
 s.log_send_queue_size,s.log_send_rate,s.redo_queue_size,s.redo_rate,s.last_hardened_time,s.last_commit_time
FROM sys.dm_hadr_database_replica_states s JOIN sys.availability_replicas r ON r.replica_id=s.replica_id
JOIN sys.availability_groups g ON g.group_id=r.group_id JOIN sys.availability_databases_cluster d ON d.group_database_id=s.group_database_id
ORDER BY g.name,d.database_name,r.replica_server_name;"#,
        ),
        Report::Backups => (
            "Mídias e conjuntos de backup",
            r#"SELECT TOP (950) b.backup_set_id,b.backup_start_date,b.backup_finish_date,b.type,b.position,
 b.is_copy_only,b.has_backup_checksums,b.is_damaged,b.first_lsn,b.last_lsn,b.database_backup_lsn,
 f.family_sequence_number,f.mirror,f.device_type,f.logical_device_name,f.physical_device_name
FROM msdb.dbo.backupset b JOIN msdb.dbo.backupmediafamily f ON b.media_set_id=f.media_set_id
WHERE b.database_name=DB_NAME() ORDER BY b.backup_finish_date DESC,b.backup_set_id,f.mirror,f.family_sequence_number;"#,
        ),
        Report::Jobs => (
            "Etapas do SQL Server Agent",
            r#"SELECT TOP (950) j.name AS job,j.enabled,s.step_id,s.step_name,s.subsystem,s.database_name,
 s.on_success_action,s.on_fail_action,s.retry_attempts,s.retry_interval,s.last_run_outcome,s.last_run_date,s.last_run_time
FROM msdb.dbo.sysjobs j JOIN msdb.dbo.sysjobsteps s ON s.job_id=j.job_id ORDER BY j.name,s.step_id;"#,
        ),
        Report::Runs => (
            "Falhas e tentativas por etapa",
            r#"SELECT TOP (950) j.name AS job,h.step_id,h.step_name,h.run_date,h.run_time,
 CASE h.run_status WHEN 0 THEN N'Falha' WHEN 2 THEN N'Nova tentativa' WHEN 3 THEN N'Cancelada' END AS resultado,
 h.retries_attempted,h.sql_message_id,h.sql_severity,h.message
FROM msdb.dbo.sysjobhistory h JOIN msdb.dbo.sysjobs j ON j.job_id=h.job_id
WHERE h.step_id>0 AND h.run_status IN (0,2,3) ORDER BY h.instance_id DESC;"#,
        ),
        Report::DefaultAccess => (
            "Segurança por linha",
            r#"SELECT TOP (950) pol.name AS politica,pol.is_enabled AS habilitada,SCHEMA_NAME(o.schema_id) AS esquema,o.name AS tabela,
 p.predicate_type_desc AS tipo, p.operation_desc AS operacao,p.predicate_definition AS predicado
FROM sys.security_policies pol JOIN sys.security_predicates p ON pol.object_id=p.object_id
JOIN sys.tables o ON o.object_id=p.target_object_id WHERE o.schema_id=SCHEMA_ID({schema}) ORDER BY pol.name,o.name;"#,
        ),
        Report::Files => (
            "Latência por arquivo",
            r#"SELECT DB_NAME() AS banco,d.name,d.type_desc,d.physical_name,
 v.num_of_reads,v.io_stall_read_ms*1.0/NULLIF(v.num_of_reads,0) AS leitura_ms,
 v.num_of_writes,v.io_stall_write_ms*1.0/NULLIF(v.num_of_writes,0) AS gravacao_ms,
 v.num_of_bytes_read,v.num_of_bytes_written
FROM sys.dm_io_virtual_file_stats(DB_ID(),NULL) v JOIN sys.database_files d ON d.file_id=v.file_id
ORDER BY v.io_stall DESC;"#,
        ),
        Report::Audit => (
            "Especificações de auditoria do banco",
            r#"SELECT TOP (950) s.name,s.is_state_enabled,a.audit_action_name,a.class_desc,a.audited_result,a.is_group,
 USER_NAME(a.audited_principal_id) AS principal
FROM sys.database_audit_specifications s JOIN sys.database_audit_specification_details a ON s.database_specification_id=a.database_specification_id
ORDER BY s.name,a.audit_action_name;"#,
        ),
        _ => return None,
    };
    Some((
        label,
        sql.replace("{schema}", &database::mssql_sql::literal(schema)),
    ))
}

pub fn permission_limited(error: &str) -> bool {
    ["229", "297", "300", "15562"]
        .iter()
        .any(|code| error.contains(&format!("Error: {code}:")))
}

pub const HEALTH_LIMITED: &str = r#"SELECT SYSDATETIME() AS [Coleta],CONVERT(nvarchar(128),SERVERPROPERTY('ServerName')) AS instance_name,
 NULL AS [Ativas], NULL AS [Ociosas em transação], NULL AS [Bloqueadas], NULL AS [Sessões],
 NULL AS [Transações acumuladas],NULL AS [Leituras de páginas],DB_NAME() AS datname,
 ORIGINAL_LOGIN() AS [Login original],CONVERT(nvarchar(128),SERVERPROPERTY('ProductVersion')) AS version,
 COALESCE((SELECT NULLIF(CONVERT(int,value_in_use),0) FROM sys.configurations WHERE name='user connections'),@@MAX_CONNECTIONS) AS [Conexões máximas]"#;

pub fn report(report: Report) -> Option<&'static str> {
    use Report::*;
    Some(match report {
        Health => {
            r#"SELECT SYSDATETIME() AS [Coleta], i.sqlserver_start_time AS [Instância iniciada],
 a.active AS [Ativas], a.idle_tx AS [Ociosas em transação], a.blocked AS [Bloqueadas], a.total AS [Sessões],
 p.tx AS [Transações acumuladas], p.reads AS [Leituras de páginas], p.hits AS [Consultas ao buffer],
 p.batches AS [Lotes], CONVERT(nvarchar(128),SERVERPROPERTY('ProductVersion')) AS version,
 COALESCE((SELECT NULLIF(CONVERT(int,value_in_use),0) FROM sys.configurations WHERE name='user connections'),@@MAX_CONNECTIONS) AS [Conexões máximas],
 i.cpu_count AS [CPUs lógicas], i.physical_memory_kb AS [Memória física (KiB)],
 p.life AS [Vida da página (s)], p.deadlocks AS [Deadlocks acumulados]
FROM sys.dm_os_sys_info i CROSS JOIN (
 SELECT COUNT_BIG(CASE WHEN r.session_id IS NOT NULL THEN 1 END) AS active,
 COUNT_BIG(CASE WHEN r.session_id IS NULL AND s.open_transaction_count>0 THEN 1 END) AS idle_tx,
 COUNT_BIG(CASE WHEN r.blocking_session_id>0 OR r.blocking_session_id IN (-2,-3) THEN 1 END) AS blocked, COUNT_BIG(*) AS total
 FROM sys.dm_exec_sessions s OUTER APPLY (SELECT TOP (1) q.session_id,q.blocking_session_id FROM sys.dm_exec_requests q
 WHERE q.session_id=s.session_id ORDER BY CASE WHEN q.blocking_session_id>0 OR q.blocking_session_id IN (-2,-3) THEN 1 ELSE 0 END DESC) r
 WHERE s.is_user_process=1 AND s.session_id<>@@SPID) a CROSS JOIN (
 SELECT MAX(CASE WHEN counter_name='Transactions/sec' AND instance_name='_Total' THEN cntr_value END) AS tx,
 MAX(CASE WHEN counter_name='Page reads/sec' THEN cntr_value END) AS reads,
 MAX(CASE WHEN counter_name='Page lookups/sec' THEN cntr_value END) AS hits,
 MAX(CASE WHEN counter_name='Batch Requests/sec' THEN cntr_value END) AS batches,
 MAX(CASE WHEN counter_name='Page life expectancy' AND object_name LIKE '%:Buffer Manager' THEN cntr_value END) AS life,
 MAX(CASE WHEN counter_name='Number of Deadlocks/sec' AND instance_name='_Total' THEN cntr_value END) AS deadlocks
 FROM sys.dm_os_performance_counters) p"#
        }
        Top => {
            r#"SELECT TOP (300) DB_NAME(CONVERT(int,attr.[value])) AS datname, CONVERT(varchar(18),q.query_hash,1) AS [Hash],
 SUBSTRING(s.text,q.statement_start_offset/2+1, (CASE WHEN q.statement_end_offset=-1 THEN DATALENGTH(s.text) ELSE q.statement_end_offset END - q.statement_start_offset)/2+1) AS [SQL],
 q.execution_count AS [Chamadas], q.total_elapsed_time/1000.0 AS [Tempo (ms)], q.total_logical_reads AS [Leituras lógicas],
 q.total_rows AS [Linhas], q.last_execution_time AS [Última execução], q.creation_time AS [Compilação],
 CONCAT(CONVERT(varchar(130),q.plan_handle,1),':',q.statement_start_offset,':',q.plan_generation_num) AS [Plano],
 q.total_worker_time/1000.0 AS [CPU (ms)], q.total_physical_reads AS [Leituras físicas], q.total_logical_writes AS [Escritas lógicas],
 q.max_elapsed_time/1000.0 AS [Máximo (ms)]
FROM sys.dm_exec_query_stats q CROSS APPLY sys.dm_exec_sql_text(q.sql_handle) s
CROSS APPLY sys.dm_exec_plan_attributes(q.plan_handle) attr
WHERE attr.attribute='dbid' AND CONVERT(int,attr.[value])=DB_ID()
ORDER BY q.total_elapsed_time DESC"#
        }
        Tx => {
            r#"SELECT TOP (950) s.session_id AS [SPID],s.login_name AS username,s.host_name,s.program_name AS application_name,
 t.transaction_id,t.name,t.transaction_begin_time AS xact_start,DATEDIFF_BIG(second,t.transaction_begin_time,SYSDATETIME()) AS elapsed_seconds,
 d.database_transaction_log_bytes_used AS [Log usado (B)],d.database_transaction_log_record_count AS [Registros no log],
 s.open_transaction_count AS [Transações abertas],s.status,a.is_local AS [Local]
FROM sys.dm_tran_active_transactions t JOIN sys.dm_tran_session_transactions a ON a.transaction_id=t.transaction_id
JOIN sys.dm_exec_sessions s ON a.session_id=s.session_id JOIN sys.dm_tran_database_transactions d ON d.transaction_id=t.transaction_id
WHERE d.database_id=DB_ID() AND s.session_id<>@@SPID ORDER BY t.transaction_begin_time"#
        }
        Wait => {
            r#"SELECT TOP (950) r.session_id AS [SPID], s.login_name AS username, r.wait_type AS wait_event, r.wait_time AS [Espera (ms)],
 r.wait_resource AS [Recurso],CASE WHEN r.blocking_session_id>0 THEN r.blocking_session_id END AS [SPID bloqueador],DB_NAME(r.database_id) AS datname,
 r.command AS opname, r.status, t.text AS [Lote SQL],
 CASE r.blocking_session_id WHEN -2 THEN N'Transação distribuída órfã' WHEN -3 THEN N'Recuperação adiada'
 WHEN -4 THEN N'Proprietário do latch indeterminado' WHEN -5 THEN N'Proprietário do latch não rastreado' END AS [Espera sem SPID]
FROM sys.dm_exec_requests r JOIN sys.dm_exec_sessions s ON s.session_id=r.session_id
OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t
WHERE r.session_id<>@@SPID AND s.is_user_process=1 AND (r.wait_type IS NOT NULL OR r.blocking_session_id<>0)
ORDER BY r.wait_time DESC"#
        }
        Progress => {
            r#"SELECT TOP (950) r.session_id AS [SPID], r.command AS opname, DB_NAME(r.database_id) AS datname, r.start_time,
 CONVERT(decimal(7,2),r.percent_complete) AS [Progresso (%)], r.total_elapsed_time/1000.0 AS elapsed_seconds,
 NULLIF(r.estimated_completion_time,0)/1000.0 AS time_remaining, r.cpu_time AS [CPU (ms)],r.reads AS [Leituras],r.writes AS [Escritas], r.status
FROM sys.dm_exec_requests r WHERE r.session_id<>@@SPID AND (r.percent_complete>0 OR r.command LIKE 'BACKUP%' OR r.command LIKE 'RESTORE%'
 OR r.command IN ('DBCC','KILLED/ROLLBACK','ALTER INDEX','CREATE INDEX','ROLLBACK'))
ORDER BY r.start_time"#
        }
        Settings => {
            r#"SELECT name, configuration_id, CONVERT(nvarchar(256),value_in_use) AS [Em uso],
 CONVERT(nvarchar(256),[value]) AS [Configurado], CONVERT(nvarchar(256),minimum) AS min_val,
 CONVERT(nvarchar(256),maximum) AS max_val, is_dynamic AS [Dinâmico], is_advanced AS [Avançado], description
FROM sys.configurations ORDER BY name"#
        }
        Spfile => {
            r#"SELECT name, CONVERT(nvarchar(256),[value]) AS [Banco principal],
 CONVERT(nvarchar(256),value_for_secondary) AS [Réplica secundária]
FROM sys.database_scoped_configurations ORDER BY name"#
        }
        Structure => {
            r#"SELECT TOP (950) t.name AS table_name, c.name AS column_name,
 CASE WHEN y.is_user_defined=1 THEN QUOTENAME(SCHEMA_NAME(y.schema_id))+'.'+QUOTENAME(y.name)
 WHEN y.name IN ('char','nchar','varchar','nvarchar','binary','varbinary') THEN CONCAT(y.name,'(',CASE WHEN c.max_length=-1 THEN 'max' ELSE CONVERT(varchar(6),c.max_length/CASE WHEN y.name LIKE 'n%' THEN 2 ELSE 1 END) END,')')
 WHEN y.name IN ('decimal','numeric') THEN CONCAT(y.name,'(',c.precision,',',c.scale,')')
 WHEN y.name IN ('datetime2','time','datetimeoffset') THEN CONCAT(y.name,'(',c.scale,')')
 WHEN y.name='float' THEN CONCAT('float(',c.precision,')') ELSE y.name END AS [type],
 CASE WHEN c.is_nullable=1 THEN 'Y' ELSE 'N' END AS [Aceita NULL], OBJECT_DEFINITION(c.default_object_id) AS [Padrão],
 CASE WHEN c.is_identity=1 THEN CONCAT('IDENTITY(',CONVERT(varchar(50),i.seed_value),',',CONVERT(varchar(50),i.increment_value),')')
 WHEN c.generated_always_type<>0 THEN c.generated_always_type_desc WHEN c.is_hidden=1 THEN 'HIDDEN' WHEN c.is_sparse=1 THEN 'SPARSE'
 WHEN c.is_rowguidcol=1 THEN 'ROWGUIDCOL' WHEN c.encryption_type IS NOT NULL THEN c.encryption_type_desc WHEN c.is_masked=1 THEN 'MASKED' END AS [Atributos],
 g.definition AS [Expressão calculada],c.column_id,
 (SELECT STRING_AGG(CONVERT(nvarchar(max),OBJECT_NAME(f.referenced_object_id)),NCHAR(31)) WITHIN GROUP (ORDER BY f.name) FROM sys.foreign_keys f
 WHERE f.parent_object_id=t.object_id AND OBJECT_SCHEMA_NAME(f.referenced_object_id)={schema}) AS [Dependências],
 c.collation_name AS [Collation],c.is_computed AS [Calculada],g.is_persisted AS [Persistida],c.is_filestream AS [FILESTREAM],
 CASE WHEN c.xml_collection_id<>0 THEN 1 ELSE 0 END AS [XML tipado],CASE WHEN c.rule_object_id<>0 THEN 1 ELSE 0 END AS [Regra], CASE WHEN c.default_object_id<>0 THEN 1 ELSE 0 END AS [Possui padrão]
FROM sys.tables t JOIN sys.columns c ON t.object_id=c.object_id JOIN sys.types y ON c.user_type_id=y.user_type_id
LEFT JOIN sys.identity_columns i ON c.object_id=i.object_id AND c.column_id=i.column_id
LEFT JOIN sys.computed_columns g ON c.object_id=g.object_id AND c.column_id=g.column_id
WHERE t.schema_id=SCHEMA_ID({schema}) ORDER BY t.name,c.column_id"#
        }
        Constraints => {
            r#"SELECT TOP (950) t.name AS table_name,o.name AS constraint_name,
 CASE o.type WHEN 'F' THEN 'FOREIGN KEY' WHEN 'PK' THEN 'PRIMARY KEY' WHEN 'UQ' THEN 'UNIQUE' WHEN 'C' THEN 'CHECK' WHEN 'D' THEN 'DEFAULT' END AS constraint_type,
 OBJECT_DEFINITION(o.object_id) AS definition,
 COALESCE(COL_NAME(d.parent_object_id,d.parent_column_id), fk.cols,idx.cols) AS [Colunas],
 OBJECT_SCHEMA_NAME(f.referenced_object_id) AS [Schema referenciado], OBJECT_NAME(f.referenced_object_id) AS [Tabela referenciada],
 fk.refs AS [Colunas referenciadas],f.update_referential_action_desc AS [ON UPDATE],f.delete_referential_action_desc AS [ON DELETE],
 COALESCE(f.is_disabled,c.is_disabled) AS [Desabilitada], COALESCE(f.is_not_trusted,c.is_not_trusted) AS [Sem validação],
 t.object_id AS [ID da tabela],o.object_id AS [ID da constraint]
FROM sys.tables t JOIN sys.objects o ON o.parent_object_id=t.object_id
LEFT JOIN sys.foreign_keys f ON o.object_id=f.object_id LEFT JOIN sys.check_constraints c ON c.object_id=o.object_id
LEFT JOIN sys.default_constraints d ON d.object_id=o.object_id LEFT JOIN sys.key_constraints k ON k.object_id=o.object_id
OUTER APPLY (SELECT STRING_AGG(CONVERT(nvarchar(max),COL_NAME(m.parent_object_id,m.parent_column_id)),N', ') WITHIN GROUP (ORDER BY m.constraint_column_id) cols,
 STRING_AGG(CONVERT(nvarchar(max),COL_NAME(m.referenced_object_id,m.referenced_column_id)),N', ') WITHIN GROUP (ORDER BY m.constraint_column_id) refs
 FROM sys.foreign_key_columns m WHERE m.constraint_object_id=f.object_id) fk
OUTER APPLY (SELECT STRING_AGG(CONVERT(nvarchar(max),COL_NAME(a.object_id,a.column_id)),N', ') WITHIN GROUP (ORDER BY a.key_ordinal) cols
 FROM sys.index_columns a WHERE a.object_id=t.object_id AND a.index_id=k.unique_index_id AND a.key_ordinal>0) idx
WHERE t.schema_id=SCHEMA_ID({schema}) AND o.type IN ('F','PK','UQ','C','D') ORDER BY t.name,o.name"#
        }
        Dependencies => {
            r#"SELECT TOP (950) CASE o.type WHEN 'V' THEN 'VIEW' WHEN 'P' THEN 'PROCEDURE' WHEN 'TR' THEN 'TRIGGER'
 WHEN 'U' THEN 'TABLE' WHEN 'FN' THEN 'FUNCTION' WHEN 'IF' THEN 'FUNCTION' WHEN 'TF' THEN 'FUNCTION' ELSE o.type_desc END AS [type],
 o.name AS [Objeto], COL_NAME(o.object_id,d.referencing_minor_id) AS column_name,
 COALESCE(d.referenced_schema_name,OBJECT_SCHEMA_NAME(d.referenced_id)) AS [Schema referenciado], d.referenced_entity_name AS [Referência],
 CASE x.type WHEN 'U' THEN 'TABLE' WHEN 'V' THEN 'VIEW' WHEN 'P' THEN 'PROCEDURE' WHEN 'FN' THEN 'FUNCTION'
 WHEN 'IF' THEN 'FUNCTION' WHEN 'TF' THEN 'FUNCTION' ELSE x.type_desc END AS [Tipo da referência],d.referenced_database_name AS [Banco referenciado],
 d.referenced_server_name AS [Servidor referenciado], COL_NAME(d.referenced_id,d.referenced_minor_id) AS [Coluna referenciada],
 d.is_schema_bound_reference AS [Schema binding]
FROM sys.sql_expression_dependencies d JOIN sys.objects o ON d.referencing_id=o.object_id
LEFT JOIN sys.objects x ON x.object_id=d.referenced_id
WHERE o.schema_id=SCHEMA_ID({schema}) ORDER BY o.name,d.referenced_entity_name"#
        }
        Code => {
            r#"SELECT TOP (950) o.name, CASE o.type WHEN 'V' THEN 'VIEW' WHEN 'P' THEN 'PROCEDURE' WHEN 'TR' THEN 'TRIGGER'
 WHEN 'FN' THEN 'FUNCTION' WHEN 'IF' THEN 'FUNCTION' WHEN 'TF' THEN 'FUNCTION' ELSE o.type_desc END AS [type],
 m.definition,m.uses_ansi_nulls AS [ANSI_NULLS],m.uses_quoted_identifier AS [QUOTED_IDENTIFIER],m.is_schema_bound AS [Schema binding]
FROM sys.objects o JOIN sys.sql_modules m ON o.object_id=m.object_id
WHERE o.schema_id=SCHEMA_ID({schema}) AND o.is_ms_shipped=0 ORDER BY o.name"#
        }
        Roles => {
            r#"SELECT TOP (950) p.name AS [Principal],p.type_desc AS [Tipo],p.authentication_type_desc AS [Autenticação],
 p.default_schema_name AS [Schema padrão],p.is_fixed_role AS [Papel fixo],p.create_date AS [Criação],p.modify_date AS [Alteração],
 USER_NAME(p.owning_principal_id) AS [Proprietário], p.principal_id, p.sid
FROM sys.database_principals p WHERE p.type IN ('S','U','G','E','X','R','A','C','K') ORDER BY p.name"#
        }
        Grants => {
            r#"SELECT TOP (950) p.name AS grantee,r.name AS granted_role,p.type_desc AS [Tipo de membro], r.is_fixed_role AS [Papel fixo],
 p.principal_id AS [ID do membro],p.sid AS [SID do membro],r.principal_id AS [ID do papel],r.sid AS [SID do papel]
FROM sys.database_role_members m JOIN sys.database_principals r ON r.principal_id=m.role_principal_id
JOIN sys.database_principals p ON p.principal_id=m.member_principal_id ORDER BY p.name,r.name"#
        }
        Access => {
            r#"SELECT TOP (950) SCHEMA_NAME(o.schema_id) AS schema_name,o.name AS table_name,USER_NAME(p.grantee_principal_id) AS grantee,
 p.permission_name AS privilege, p.state_desc AS [Efeito], USER_NAME(p.grantor_principal_id) AS grantor,
 COL_NAME(p.major_id,p.minor_id) AS column_name, o.type_desc AS [Tipo de objeto], p.minor_id AS [ID da coluna],
 p.major_id AS [ID do objeto],p.grantee_principal_id,p.grantor_principal_id,u.sid AS [SID do beneficiário]
FROM sys.database_permissions p JOIN sys.objects o ON p.major_id=o.object_id
LEFT JOIN sys.database_principals u ON p.grantee_principal_id=u.principal_id
WHERE p.class=1 AND o.schema_id=SCHEMA_ID({schema}) AND o.is_ms_shipped=0
ORDER BY o.name,grantee,p.permission_name,p.minor_id,p.grantor_principal_id"#
        }
        DefaultAccess => {
            r#"SELECT TOP (950) p.class_desc AS [Escopo],CASE p.class WHEN 3 THEN SCHEMA_NAME(p.major_id) WHEN 0 THEN DB_NAME() END AS [Alvo],
 USER_NAME(p.grantee_principal_id) AS grantee,p.permission_name AS privilege,p.state_desc AS [Efeito],USER_NAME(p.grantor_principal_id) AS grantor
FROM sys.database_permissions p WHERE p.class=0 OR (p.class=3 AND p.major_id=SCHEMA_ID({schema}))
ORDER BY p.class,grantee,p.permission_name"#
        }
        Space => {
            r#"SELECT DB_NAME() AS datname,f.type_desc AS [Tipo de arquivo],g.name AS [Filegroup],
 SUM(CONVERT(bigint,f.size))*8192 AS bytes,SUM(CONVERT(bigint,FILEPROPERTY(f.name,'SpaceUsed')))*8192 AS used_bytes,
 SUM(CONVERT(bigint,f.size)-FILEPROPERTY(f.name,'SpaceUsed'))*8192 AS [Livre (B)],
 CONVERT(decimal(6,2),100.0*SUM(CONVERT(bigint,FILEPROPERTY(f.name,'SpaceUsed')))/NULLIF(SUM(CONVERT(bigint,f.size)),0)) AS pct,
 COUNT(*) AS [Arquivos]
FROM sys.database_files f LEFT JOIN sys.filegroups g ON g.data_space_id=f.data_space_id
GROUP BY f.type_desc,g.name ORDER BY f.type_desc,g.name"#
        }
        Files => {
            r#"SELECT TOP (950) f.name AS [Nome lógico],f.physical_name AS file_name,f.type_desc AS [Tipo],f.state_desc AS state,
 g.name AS [Filegroup], CONVERT(bigint,f.size)*8192 AS bytes,CONVERT(bigint,FILEPROPERTY(f.name,'SpaceUsed'))*8192 AS used_bytes,
 CASE WHEN f.max_size>0 THEN CONVERT(bigint,f.max_size)*8192 END AS max_bytes,
 CASE WHEN f.growth=0 OR f.max_size=0 THEN 'OFF' WHEN f.is_percent_growth=1 THEN CONCAT(f.growth,'%')
 ELSE CONCAT(CONVERT(bigint,f.growth)*8,' KiB') END AS [Crescimento], f.is_read_only AS [Somente leitura]
FROM sys.database_files f LEFT JOIN sys.filegroups g ON f.data_space_id=g.data_space_id ORDER BY f.file_id"#
        }
        Tables => {
            r#"SELECT TOP (950) SCHEMA_NAME(t.schema_id) AS schema_name,t.name AS table_name,p.used_pages*8192 AS [Bytes],
 p.num_rows AS num_rows,p.reserved_pages*8192 AS [Reservado (B)],s.last_analyzed,t.temporal_type_desc AS [Temporal],
 t.is_memory_optimized AS [Em memória],t.is_tracked_by_cdc AS [CDC],t.create_date AS [Criação],t.modify_date AS [Alteração], t.object_id
FROM sys.tables t OUTER APPLY (SELECT SUM(used_page_count) AS used_pages,SUM(reserved_page_count) AS reserved_pages,
 SUM(CASE WHEN index_id IN (0,1) THEN row_count ELSE 0 END) AS num_rows FROM sys.dm_db_partition_stats WHERE object_id=t.object_id) p
OUTER APPLY (SELECT MAX(STATS_DATE(x.object_id,x.stats_id)) AS last_analyzed FROM sys.stats x WHERE x.object_id=t.object_id) s
WHERE t.schema_id=SCHEMA_ID({schema}) ORDER BY p.used_pages DESC,t.name"#
        }
        Indexes => {
            r#"SELECT TOP (950) SCHEMA_NAME(t.schema_id) AS schema_name,i.name AS index_name,t.name AS table_name,i.type_desc AS index_type,
 i.is_unique AS indisunique,i.is_primary_key AS indisprimary,i.is_disabled AS [Desabilitado],k.keys_list AS [Colunas],
 k.included AS [Incluídas],i.filter_definition AS [Filtro],i.fill_factor AS [Fill factor],u.user_seeks AS [Buscas],
 u.user_scans AS [Varreduras],u.user_lookups AS [Consultas à linha],u.user_updates AS [Atualizações],
 STATS_DATE(i.object_id,i.index_id) AS last_analyzed,i.object_id,i.index_id,i.allow_page_locks AS [Bloqueios de página],t.modify_date AS [Tabela alterada]
FROM sys.indexes i JOIN sys.tables t ON t.object_id=i.object_id
LEFT JOIN sys.dm_db_index_usage_stats u ON u.database_id=DB_ID() AND u.object_id=i.object_id AND u.index_id=i.index_id
OUTER APPLY (SELECT STRING_AGG(CASE WHEN x.is_included_column=0 THEN CONVERT(nvarchar(max),QUOTENAME(c.name))+CASE WHEN x.is_descending_key=1 THEN ' DESC' ELSE '' END END,N', ')
 WITHIN GROUP (ORDER BY x.key_ordinal,x.index_column_id) AS keys_list,
 STRING_AGG(CASE WHEN x.is_included_column=1 THEN CONVERT(nvarchar(max),QUOTENAME(c.name)) END,N', ')
 WITHIN GROUP (ORDER BY x.key_ordinal,x.index_column_id) AS included
 FROM sys.index_columns x JOIN sys.columns c ON x.object_id=c.object_id AND x.column_id=c.column_id
 WHERE x.object_id=i.object_id AND x.index_id=i.index_id) k
WHERE t.schema_id=SCHEMA_ID({schema}) AND i.index_id>0 AND i.is_hypothetical=0 ORDER BY t.name,i.name"#
        }
        Partitions => {
            r#"SELECT TOP (950) SCHEMA_NAME(t.schema_id) AS schema_name,t.name AS table_name,p.partition_number AS [Partição],
 i.name AS index_name,ps.name AS [Esquema de partição],f.name AS [Função de partição],CASE WHEN f.boundary_value_on_right=1 THEN 'RIGHT' ELSE 'LEFT' END AS [Intervalo],
 CONVERT(nvarchar(256),lo.[value]) AS [Limite inferior],CONVERT(nvarchar(256),hi.[value]) AS [Limite superior],
 p.rows AS num_rows,p.data_compression_desc AS [Compressão],d.used_page_count*8192 AS bytes
FROM sys.tables t JOIN sys.indexes i ON i.object_id=t.object_id JOIN sys.partitions p ON p.object_id=i.object_id AND p.index_id=i.index_id
JOIN sys.partition_schemes ps ON ps.data_space_id=i.data_space_id JOIN sys.partition_functions f ON f.function_id=ps.function_id
LEFT JOIN sys.partition_range_values lo ON lo.function_id=f.function_id AND lo.boundary_id=p.partition_number-1
LEFT JOIN sys.partition_range_values hi ON hi.function_id=f.function_id AND hi.boundary_id=p.partition_number
LEFT JOIN sys.dm_db_partition_stats d ON d.partition_id=p.partition_id
WHERE t.schema_id=SCHEMA_ID({schema}) ORDER BY t.name,i.name,p.partition_number"#
        }
        Replica => {
            r#"SELECT TOP (950) g.name AS [Grupo Always On],r.replica_server_name AS [Réplica],s.role_desc AS [Papel],
 s.connected_state_desc AS [Conexão],s.synchronization_health_desc AS [Sincronização],r.availability_mode_desc AS [Disponibilidade],
 r.failover_mode_desc AS [Failover],s.last_connect_error_number AS [Último erro],s.last_connect_error_timestamp AS [Data do erro]
FROM sys.availability_groups g JOIN sys.availability_replicas r ON r.group_id=g.group_id
LEFT JOIN sys.dm_hadr_availability_replica_states s ON s.replica_id=r.replica_id ORDER BY g.name,r.replica_server_name"#
        }
        Slots => {
            r#"SELECT TOP (950) name AS datname,recovery_model_desc AS [Modelo de recuperação],log_reuse_wait_desc AS [Retenção do log],
 is_published AS [Publicação transacional],is_merge_published AS [Publicação merge],is_subscribed AS [Assinatura],
 is_cdc_enabled AS [CDC], is_auto_shrink_on AS [Auto shrink],state_desc AS state
FROM sys.databases ORDER BY name"#
        }
        Backups => {
            r#"SELECT TOP (950) database_name AS datname, backup_start_date AS start_time, backup_finish_date AS [Conclusão],
 CASE type WHEN 'D' THEN 'Completo' WHEN 'I' THEN 'Diferencial' WHEN 'L' THEN 'Log' WHEN 'F' THEN 'Arquivo' ELSE type END AS [Tipo],
 user_name AS username,CONVERT(bigint,backup_size) AS bytes,CONVERT(bigint,compressed_backup_size) AS [Comprimido (B)],
 is_copy_only AS [COPY_ONLY],has_backup_checksums AS [Checksum],is_damaged AS [Danificado], first_lsn,last_lsn,recovery_model
FROM msdb.dbo.backupset WHERE database_name=DB_NAME() ORDER BY backup_finish_date DESC"#
        }
        Jobs => {
            r#"SELECT TOP (950) j.name AS [Job],s.name AS [Agenda],SUSER_SNAME(j.owner_sid) AS [Proprietário],j.job_id AS [ID],
 CASE WHEN j.enabled=0 THEN 'DISABLED' WHEN s.enabled=1 THEN 'ENABLED' WHEN s.enabled=0 THEN 'PAUSED' ELSE 'MANUAL' END AS state,
 CASE WHEN a.next_run_date>0 THEN STUFF(STUFF(CONVERT(varchar(8),a.next_run_date),5,0,'-'),8,0,'-')+' '+
 STUFF(STUFF(RIGHT('000000'+CONVERT(varchar(6),a.next_run_time),6),3,0,':'),6,0,':') END AS [Próxima execução],
 'Servidor' AS [Relógio],j.description,s.freq_type AS [Frequência],s.freq_interval AS [Intervalo]
FROM msdb.dbo.sysjobs j LEFT JOIN msdb.dbo.sysjobschedules a ON a.job_id=j.job_id
LEFT JOIN msdb.dbo.sysschedules s ON a.schedule_id=s.schedule_id ORDER BY j.name,s.name"#
        }
        Runs => {
            r#"SELECT TOP (950) j.name AS [Job],h.instance_id AS [Execução],SUSER_SNAME(j.owner_sid) AS [Proprietário],j.job_id AS [ID],
 CASE h.run_status WHEN 0 THEN 'FAILED' WHEN 1 THEN 'SUCCEEDED' WHEN 2 THEN 'RETRY' WHEN 3 THEN 'CANCELED' WHEN 4 THEN 'RUNNING' END AS state,
 STUFF(STUFF(CONVERT(varchar(8),h.run_date),5,0,'-'),8,0,'-')+' '+
 STUFF(STUFF(RIGHT('000000'+CONVERT(varchar(6),h.run_time),6),3,0,':'),6,0,':') AS start_time, 'Servidor' AS [Relógio],
 (h.run_duration/10000)*3600+(h.run_duration/100%100)*60+(h.run_duration%100) AS elapsed_seconds,h.sql_message_id AS [Código],h.message AS [Mensagem]
FROM msdb.dbo.sysjobhistory h JOIN msdb.dbo.sysjobs j ON j.job_id=h.job_id WHERE h.step_id=0 ORDER BY h.instance_id DESC"#
        }
        Audit => {
            r#"SELECT TOP (950) a.name AS [Auditoria], a.type_desc AS [Destino],a.is_state_enabled AS [Habilitada],a.on_failure_desc AS [Em caso de falha],
 a.queue_delay AS [Fila (ms)],s.status_desc AS state,s.status_time AS [Último estado],s.audit_file_path AS file_name,
 a.create_date AS [Criação],a.modify_date AS [Alteração]
FROM sys.server_audits a LEFT JOIN sys.dm_server_audit_status s ON s.audit_id=a.audit_id ORDER BY a.name"#
        }
        Inventory => {
            r#"SELECT CONVERT(nvarchar(128),SERVERPROPERTY('ServerName')) AS instance_name,DB_NAME() AS datname,
 ORIGINAL_LOGIN() AS [Login original],SUSER_SNAME() AS [Login efetivo],USER_NAME() AS username,
 SCHEMA_NAME() AS [Schema padrão],{schema} AS [Schema do workspace],@@SPID AS [SPID],
 CONVERT(nvarchar(128),SERVERPROPERTY('ProductVersion')) AS version,CONVERT(nvarchar(128),SERVERPROPERTY('Edition')) AS [Edição],
 CONVERT(nvarchar(128),SERVERPROPERTY('Collation')) AS [Collation do servidor], d.collation_name AS [Collation do banco],
 d.compatibility_level AS [Compatibilidade],d.is_read_only AS [Somente leitura],d.is_read_committed_snapshot_on AS [RCSI],
 d.snapshot_isolation_state_desc AS [Snapshot isolation],d.is_query_store_on AS [Query Store],d.recovery_model_desc AS [Recuperação]
FROM sys.databases d WHERE d.database_id=DB_ID()"#
        }
        Rac | Ash | Awr | Addm | SqlMonitor => return None,
    })
}

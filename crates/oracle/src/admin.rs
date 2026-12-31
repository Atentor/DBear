use database::admin::Report;

pub fn report(kind: Report) -> Option<&'static str> {
    Some(match kind {
        Report::Health => {
            r#"SELECT to_char(sysdate,'YYYY-MM-DD HH24:MI:SS') AS "Coleta",to_char(i.startup_time,'YYYY-MM-DD HH24:MI:SS') AS "Início",
 (SELECT count(*) FROM sys.v_$session WHERE type='USER' AND status='ACTIVE' AND sid<>sys_context('USERENV','SID')) AS "Ativas",
 (SELECT count(*) FROM sys.v_$session WHERE type='USER' AND status='INACTIVE' AND taddr IS NOT NULL) AS "Ociosas em transação",
 (SELECT count(*) FROM sys.v_$session WHERE blocking_session_status='VALID') AS "Bloqueadas",
 (SELECT count(*) FROM sys.v_$session WHERE type='USER') AS "Sessões",
 (SELECT sum(value) FROM sys.v_$sysstat WHERE name IN ('user commits','user rollbacks')) AS "Transações",
 (SELECT value FROM sys.v_$sysstat WHERE name='physical reads') AS "Leituras",
 (SELECT value FROM sys.v_$sysstat WHERE name='physical writes') AS "Gravações",
 (SELECT value FROM sys.v_$sysstat WHERE name='redo size') AS "Redo (B)",i.instance_name AS "Instância"
 FROM sys.v_$instance i"#
        }
        Report::Top => {
            r#"SELECT * FROM (SELECT sys_context('USERENV','DB_NAME') AS "Banco",sys_context('USERENV','INSTANCE') AS "Instância",sql_id AS "SQL ID",executions AS "Execuções",round(elapsed_time/1000,3) AS "Tempo total (ms)",disk_reads AS "Leituras",rows_processed AS "Linhas",substr(sql_text,1,1000) AS "SQL",plan_hash_value AS "Plano", (SELECT startup_time FROM sys.v_$instance) AS "Início" FROM sys.v_$sqlstats ORDER BY elapsed_time DESC) WHERE rownum<=300"#
        }
        Report::Tx => {
            r#"SELECT s.sid,s.serial#,s.username,s.status,t.start_time,t.used_ublk,t.used_urec,s.sql_id,s.event FROM sys.v_$transaction t JOIN sys.v_$session s ON t.addr=s.taddr ORDER BY t.start_time"#
        }
        Report::Wait => {
            r#"SELECT wait_class,event,count(*) AS "Sessões",max(seconds_in_wait) AS "Maior espera (s)" FROM sys.v_$session WHERE type='USER' AND state='WAITING' AND wait_class<>'Idle' GROUP BY wait_class,event ORDER BY count(*) DESC"#
        }
        Report::Progress => {
            r#"SELECT sid,serial#,opname,target,sofar,totalwork,units,elapsed_seconds,time_remaining FROM sys.v_$session_longops WHERE totalwork>0 AND sofar<totalwork ORDER BY start_time"#
        }
        Report::Structure => {
            r#"SELECT c.table_name AS "Tabela",c.column_name AS "Coluna",c.data_type AS "Tipo",c.nullable AS "Aceita NULL",c.default_length AS "Padrão",c.data_length,c.data_precision,c.data_scale,c.char_used,c.char_length,c.column_id,c.virtual_column,
 (SELECT LISTAGG(p.table_name,chr(31)) WITHIN GROUP (ORDER BY p.table_name)
 FROM sys.all_constraints k JOIN sys.all_constraints p ON p.owner=k.r_owner AND p.constraint_name=k.r_constraint_name
 WHERE k.owner=c.owner AND k.table_name=c.table_name AND k.constraint_type='R' AND p.owner=c.owner AND p.table_name<>c.table_name) AS "Referências locais",
 c.data_default FROM sys.all_tab_cols c JOIN sys.all_tables t ON t.owner=c.owner AND t.table_name=c.table_name WHERE c.owner=sys_context('USERENV','CURRENT_SCHEMA') AND c.hidden_column='NO' ORDER BY c.table_name,c.column_id"#
        }
        Report::Constraints => {
            r#"SELECT k.table_name,k.constraint_name,NVL(n.position,0) AS "Posição",n.column_name,k.constraint_type,k.status,k.validated,k.r_owner,k.r_constraint_name,k.delete_rule FROM sys.all_constraints k LEFT JOIN sys.all_cons_columns n ON n.owner=k.owner AND n.constraint_name=k.constraint_name WHERE k.owner=sys_context('USERENV','CURRENT_SCHEMA') ORDER BY 1,2,3"#
        }
        Report::Dependencies => {
            r#"SELECT d.type AS "Tipo", d.name AS "Objeto",d.dependency_type AS "Vínculo", NVL(d.referenced_owner,'?') AS "Schema alvo", d.referenced_name AS "Referência",d.referenced_type AS "Tipo alvo",d.referenced_link_name AS "DB link"
 FROM sys.all_dependencies d WHERE d.owner=sys_context('USERENV','CURRENT_SCHEMA')
 UNION SELECT 'FK',k.table_name,k.constraint_name,p.owner,p.table_name,'TABLE',NULL
 FROM sys.all_constraints k JOIN sys.all_constraints p ON p.owner=k.r_owner AND p.constraint_name=k.r_constraint_name
 WHERE k.owner=sys_context('USERENV','CURRENT_SCHEMA') AND k.constraint_type='R' ORDER BY 1,2,3,4,5,6"#
        }
        Report::Code => {
            r#"SELECT name,type,line,text FROM sys.all_source WHERE owner=sys_context('USERENV','CURRENT_SCHEMA') ORDER BY name,type,line"#
        }
        Report::Settings => {
            r#"SELECT p.name,p.display_value,p.isses_modifiable,p.issys_modifiable,p.isdefault,p.isinstance_modifiable,p.description,
 (SELECT LISTAGG(s.sid||'='||s.display_value,' | ') WITHIN GROUP(ORDER BY s.sid,s.ordinal)
  FROM sys.v_$spparameter s WHERE s.isspecified='TRUE' AND s.name=p.name) AS spfile
 FROM sys.v_$system_parameter p WHERE p.name NOT LIKE '\_%' ESCAPE '\'
 AND NOT regexp_like(p.name,'(password|secret|credential|token|passphrase)','i') ORDER BY p.name"#
        }
        Report::Spfile => {
            r#"SELECT sid,name,display_value,ordinal,update_comment FROM sys.v_$spparameter WHERE isspecified='TRUE' AND NOT regexp_like(name,'(password|secret|credential|token|passphrase)','i') ORDER BY name,sid"#
        }
        Report::Roles => {
            r#"SELECT username,account_status,expiry_date,lock_date,default_tablespace,temporary_tablespace,profile,created FROM sys.dba_users ORDER BY username"#
        }
        Report::Grants => {
            r#"SELECT connect_by_root grantee AS origem,granted_role,admin_option,default_role,sys_connect_by_path(granted_role,' / ') AS caminho FROM sys.dba_role_privs START WITH grantee IN (SELECT username FROM sys.all_users) CONNECT BY NOCYCLE PRIOR granted_role=grantee AND level<16"#
        }
        Report::Access => {
            r#"SELECT table_schema,table_name,grantee,privilege,grantable,grantor FROM sys.all_tab_privs WHERE table_schema=sys_context('USERENV','CURRENT_SCHEMA') ORDER BY table_name,grantee,privilege"#
        }
        Report::DefaultAccess => {
            r#"SELECT grantee,privilege,admin_option FROM sys.dba_sys_privs ORDER BY grantee,privilege"#
        }
        Report::Space => {
            r#"SELECT m.tablespace_name,m.used_space*t.block_size AS used_bytes,m.tablespace_size*t.block_size AS max_bytes,round(m.used_percent,2) AS pct,t.status,t.contents,t.bigfile FROM sys.dba_tablespace_usage_metrics m JOIN sys.dba_tablespaces t ON t.tablespace_name=m.tablespace_name ORDER BY 4 DESC"#
        }
        Report::Files => {
            r#"SELECT tablespace_name,file_name,bytes,maxbytes,autoextensible,status FROM sys.dba_data_files UNION ALL SELECT tablespace_name,file_name,bytes,maxbytes,autoextensible,status FROM sys.dba_temp_files"#
        }
        Report::Tables => {
            r#"SELECT owner,table_name,blocks,num_rows,avg_row_len,last_analyzed,partitioned,tablespace_name FROM sys.all_tables WHERE owner=sys_context('USERENV','CURRENT_SCHEMA') ORDER BY blocks DESC NULLS LAST"#
        }
        Report::Indexes => {
            r#"SELECT owner,index_name,table_name,status,uniqueness,index_type,distinct_keys,blevel,last_analyzed,tablespace_name,partitioned,table_owner FROM sys.all_indexes WHERE owner=sys_context('USERENV','CURRENT_SCHEMA') ORDER BY status,index_name"#
        }
        Report::Partitions => {
            r#"SELECT table_owner,table_name,partition_name,partition_position,tablespace_name,num_rows,blocks,last_analyzed FROM sys.all_tab_partitions WHERE table_owner=sys_context('USERENV','CURRENT_SCHEMA') ORDER BY table_name,partition_position"#
        }
        Report::Replica => {
            r#"SELECT d.name,d.database_role,d.open_mode,d.protection_mode,d.switchover_status,s.name AS metric,s.value,s.unit,s.time_computed,s.datum_time FROM sys.v_$database d LEFT JOIN sys.v_$dataguard_stats s ON 1=1"#
        }
        Report::Slots => {
            r#"SELECT dest_id,status,target,destination,error FROM sys.v_$archive_dest WHERE status<>'INACTIVE'"#
        }
        Report::Backups => {
            r#"SELECT session_key,input_type,status,start_time,end_time,input_bytes,output_bytes,elapsed_seconds FROM sys.v_$rman_backup_job_details ORDER BY start_time DESC"#
        }
        Report::Jobs => {
            r#"SELECT job_name AS "Job", job_type AS "Tipo", owner AS "Proprietário",
       job_class AS "Classe", state AS "Estado",
       TO_CHAR(next_run_date,'YYYY-MM-DD HH24:MI:SS') AS "Próxima",
       TO_CHAR(COALESCE(next_run_date,start_date,last_start_date),'TZR TZH:TZM') AS "Fuso",
       repeat_interval AS "Agenda", failure_count AS "Falhas",
       TO_CHAR(last_start_date,'YYYY-MM-DD HH24:MI:SS TZH:TZM') AS "Último início",
       last_run_duration AS "Duração", enabled AS "Habilitado", run_count AS "Execuções",
       program_owner AS "Dono do programa", program_name AS "Programa",
       schedule_owner AS "Dono da agenda", schedule_name AS "Agenda nomeada",
       TO_CHAR(end_date,'YYYY-MM-DD HH24:MI:SS TZH:TZM') AS "Fim da agenda"
FROM sys.all_scheduler_jobs ORDER BY next_run_date NULLS LAST,owner,job_name"#
        }
        Report::Runs => {
            r#"SELECT * FROM (
    SELECT job_name AS "Job", log_id AS "Execução", owner AS "Proprietário",
           instance_id AS "Instância", status AS "Estado",
           TO_CHAR(actual_start_date,'YYYY-MM-DD HH24:MI:SS') AS "Início",
           TO_CHAR(actual_start_date,'TZR TZH:TZM') AS "Fuso",
           run_duration AS "Duração", error# AS "Erro",
           TO_CHAR(req_start_date,'YYYY-MM-DD HH24:MI:SS TZH:TZM') AS "Início solicitado",
           TO_CHAR(log_date,'YYYY-MM-DD HH24:MI:SS TZH:TZM') AS "Registro",
           cpu_used AS "CPU", job_subname AS "Etapa", session_id AS "Sessão",
           additional_info AS "Informações adicionais"
    FROM sys.all_scheduler_job_run_details ORDER BY log_date DESC,log_id DESC
) WHERE rownum<=500"#
        }
        Report::Audit => {
            r#"SELECT * FROM (SELECT event_timestamp,dbusername,action_name,object_schema,object_name,return_code FROM audsys.unified_audit_trail ORDER BY event_timestamp DESC) WHERE rownum<=500"#
        }
        Report::Inventory => {
            r#"SELECT sys_context('USERENV','SERVER_HOST') AS host,sys_context('USERENV','INSTANCE_NAME') AS instance_name,sys_context('USERENV','SERVICE_NAME') AS service_name,sys_context('USERENV','SESSION_USER') AS login,sys_context('USERENV','CURRENT_SCHEMA') AS schema_name,sessiontimezone FROM sys.dual"#
        }
        Report::Rac => {
            r#"SELECT inst_id,instance_name,host_name,version,status,startup_time,archiver,logins,database_status FROM sys.gv_$instance ORDER BY inst_id"#
        }
        Report::Ash => {
            r#"SELECT * FROM (SELECT sample_time,session_id,session_serial#,sql_id,session_state,event,wait_class FROM sys.v_$active_session_history ORDER BY sample_time DESC) WHERE rownum<=500"#
        }
        Report::Awr => {
            r#"SELECT * FROM (SELECT snap_id,dbid,instance_number,begin_interval_time,end_interval_time,error_count FROM sys.dba_hist_snapshot ORDER BY snap_id DESC) WHERE rownum<=250"#
        }
        Report::Addm => {
            r#"SELECT * FROM (SELECT task_id,finding_name,type,impact,message FROM sys.dba_addm_findings ORDER BY task_id DESC) WHERE rownum<=250"#
        }
        Report::SqlMonitor => {
            r#"SELECT * FROM (SELECT sql_id,sql_exec_id,sql_exec_start,status,elapsed_time,cpu_time,buffer_gets,disk_reads FROM sys.v_$sql_monitor ORDER BY sql_exec_start DESC) WHERE rownum<=500"#
        }
    })
}

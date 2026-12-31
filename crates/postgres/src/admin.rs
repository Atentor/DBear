use database::admin::Report;

pub const SETTINGS_LIMITED: &str = r#"WITH overrides AS (
 SELECT split_part(v,'=',1) AS param, jsonb_agg(jsonb_build_array(s.setdatabase,s.setrole,v) ORDER BY s.setdatabase,s.setrole) AS values
 FROM pg_catalog.pg_db_role_setting s CROSS JOIN LATERAL unnest(s.setconfig) v
 GROUP BY 1
)
SELECT name,setting,unit,context,source,pending_restart,boot_val,reset_val,min_val,max_val,enumvals,vartype,short_desc,
 o.values AS "Banco e papel",'Sem acesso' AS "Arquivos"
 FROM pg_catalog.pg_settings p LEFT JOIN overrides o ON o.param=p.name
 WHERE name !~* '(password|secret|credential|conninfo|token|passphrase|archive_command|restore_command)' ORDER BY name"#;

pub const EXTENSION: &str = "SELECT n.nspname FROM pg_catalog.pg_extension e JOIN pg_catalog.pg_namespace n ON n.oid=e.extnamespace WHERE e.extname='pg_stat_statements'";
pub fn report(kind: Report) -> Option<&'static str> {
    Some(match kind {
        Report::Health => {
            r#"WITH activity AS (
    SELECT count(*) FILTER (WHERE state IS NULL OR state='disabled') AS unobserved,
           count(*) FILTER (WHERE state='active' AND pid<>pg_backend_pid()) AS active,
           count(*) FILTER (WHERE state LIKE 'idle in transaction%') AS idle_in_tx,
           count(*) FILTER (WHERE wait_event_type='Lock') AS blocked
    FROM pg_catalog.pg_stat_activity WHERE datname=current_database()
)
SELECT now() AS "Coleta",pg_postmaster_start_time() AS "Início",
 CASE WHEN a.unobserved=0 THEN a.active END AS "Ativas",
 CASE WHEN a.unobserved=0 THEN a.idle_in_tx END AS "Ociosas em transação",
 CASE WHEN a.unobserved=0 THEN a.blocked END AS "Bloqueadas",
 numbackends AS "Sessões", xact_commit+xact_rollback AS "Transações",blks_read AS "Leituras",temp_bytes AS "Temporários (B)",deadlocks AS "Deadlocks",stats_reset AS "Último reset", current_setting('max_connections') AS "Limite do servidor",blks_hit AS "Blocos em cache",tup_inserted AS "Inseridas",tup_updated AS "Alteradas",tup_deleted AS "Excluídas",
 CASE WHEN a.unobserved=0 THEN 'Completa' ELSE 'Parcial · sessões sem estado disponível' END AS "Cobertura da atividade"
FROM pg_catalog.pg_stat_database CROSS JOIN activity a WHERE datname=current_database()"#
        }
        Report::Top => {
            r#"SELECT dbid AS "Banco ID",userid AS "Usuário ID",queryid AS "Consulta ID",calls AS "Execuções",round(total_exec_time::numeric,3) AS "Tempo total (ms)", shared_blks_read AS "Leituras",rows AS "Linhas",left(query,1500) AS "SQL", toplevel AS "Principal",coalesce(to_jsonb(s)->>'stats_since',pg_postmaster_start_time()::text) AS "Início" FROM {extension}.pg_stat_statements s WHERE dbid=(SELECT oid FROM pg_catalog.pg_database WHERE datname=current_database()) AND queryid IS NOT NULL ORDER BY total_exec_time DESC LIMIT 300"#
        }
        Report::Tx => {
            r#"SELECT pid,usename,application_name,state,xact_start,now()-xact_start AS "Duração",wait_event_type,wait_event,backend_xid,backend_xmin FROM pg_catalog.pg_stat_activity WHERE xact_start IS NOT NULL AND pid<>pg_backend_pid() ORDER BY xact_start"#
        }
        Report::Wait => {
            r#"SELECT datname,wait_event_type,wait_event,state,count(*) AS "Sessões",min(query_start) AS "Consulta mais antiga" FROM pg_catalog.pg_stat_activity WHERE pid<>pg_backend_pid() AND wait_event IS NOT NULL AND state IS DISTINCT FROM 'idle' GROUP BY datname, wait_event_type,wait_event,state ORDER BY count(*) DESC"#
        }
        Report::Progress => {
            r#"SELECT 'VACUUM' AS "Operação", pid, datname,relid,phase AS "Fase",heap_blks_scanned AS "Blocos lidos", heap_blks_total AS "Blocos totais" FROM pg_catalog.pg_stat_progress_vacuum UNION ALL SELECT 'INDEX',pid,datname,relid,phase,blocks_done,blocks_total FROM pg_catalog.pg_stat_progress_create_index UNION ALL SELECT 'ANALYZE',pid,datname,relid,phase,sample_blks_scanned,sample_blks_total FROM pg_catalog.pg_stat_progress_analyze UNION ALL SELECT 'CLUSTER',pid,datname,relid,phase,heap_blks_scanned,heap_blks_total FROM pg_catalog.pg_stat_progress_cluster"#
        }
        Report::Structure => {
            r#"SELECT c.relname AS "Tabela",a.attname AS "Coluna",pg_catalog.format_type(a.atttypid,a.atttypmod) AS "Tipo",CASE WHEN a.attnotnull THEN 'N' ELSE 'Y' END AS "Aceita NULL",pg_catalog.pg_get_expr(d.adbin,d.adrelid) AS "Padrão",a.attidentity,a.attgenerated,a.attnum,
 (SELECT string_agg(DISTINCT p.relname::text,chr(31) ORDER BY p.relname::text)
  FROM pg_catalog.pg_constraint k JOIN pg_catalog.pg_class p ON p.oid=k.confrelid
  WHERE k.conrelid=c.oid AND k.contype='f' AND p.relnamespace=c.relnamespace AND p.oid<>c.oid) AS "Referências locais"
 FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace JOIN pg_catalog.pg_attribute a ON a.attrelid=c.oid LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid=c.oid AND d.adnum=a.attnum WHERE n.nspname=current_schema() AND c.relkind IN ('r','p') AND a.attnum>0 AND NOT a.attisdropped ORDER BY c.relname,a.attnum LIMIT 950"#
        }
        Report::Constraints => {
            r#"SELECT c.relname,k.conname,k.contype,k.convalidated,pg_catalog.pg_get_constraintdef(k.oid) FROM pg_catalog.pg_constraint k JOIN pg_catalog.pg_class c ON c.oid=k.conrelid WHERE k.connamespace=current_schema()::regnamespace ORDER BY 1,2 LIMIT 950"#
        }
        Report::Dependencies => {
            r#"SELECT 'FK' AS "Tipo", t.relname AS "Objeto",k.conname AS "Vínculo",n.nspname AS "Schema alvo",p.relname AS "Referência",'TABLE' AS "Tipo alvo"
 FROM pg_catalog.pg_constraint k JOIN pg_catalog.pg_class t ON t.oid=k.conrelid
 JOIN pg_catalog.pg_class p ON p.oid=k.confrelid JOIN pg_catalog.pg_namespace n ON n.oid=p.relnamespace
 WHERE k.contype='f' AND k.connamespace=current_schema()::regnamespace
 UNION SELECT 'VIEW',v.relname,'_RETURN',n.nspname,p.relname,p.relkind::text
 FROM pg_catalog.pg_rewrite r JOIN pg_catalog.pg_class v ON v.oid=r.ev_class
 JOIN pg_catalog.pg_depend d ON d.objid=r.oid AND d.classid='pg_catalog.pg_rewrite'::regclass AND d.refclassid='pg_catalog.pg_class'::regclass
 JOIN pg_catalog.pg_class p ON p.oid=d.refobjid JOIN pg_catalog.pg_namespace n ON n.oid=p.relnamespace
 WHERE v.relkind IN ('v','m') AND v.relnamespace=current_schema()::regnamespace AND p.oid<>v.oid
 UNION SELECT 'TRIGGER',t.relname,g.tgname,n.nspname,p.proname,'FUNCTION'
 FROM pg_catalog.pg_trigger g JOIN pg_catalog.pg_class t ON t.oid=g.tgrelid
 JOIN pg_catalog.pg_proc p ON p.oid=g.tgfoid JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace
 WHERE NOT g.tgisinternal AND t.relnamespace=current_schema()::regnamespace
 ORDER BY 1,2,3,4,5,6 LIMIT 950"#
        }
        Report::Code => {
            r#"SELECT p.proname,pg_catalog.pg_get_function_identity_arguments(p.oid) AS args,pg_catalog.pg_get_functiondef(p.oid) AS definition FROM pg_catalog.pg_proc p WHERE p.pronamespace=current_schema()::regnamespace AND p.prokind IN ('f','p') UNION ALL SELECT viewname,'VIEW',definition FROM pg_catalog.pg_views WHERE schemaname=current_schema() ORDER BY 1,2 LIMIT 950"#
        }
        Report::Settings => {
            r#"WITH overrides AS (
 SELECT split_part(v,'=',1) AS param, jsonb_agg(jsonb_build_array(s.setdatabase,s.setrole,v) ORDER BY s.setdatabase,s.setrole) AS values
 FROM pg_catalog.pg_db_role_setting s CROSS JOIN LATERAL unnest(s.setconfig) v
 GROUP BY 1
), config AS (
 SELECT name AS param,jsonb_agg(jsonb_build_array(sourcefile,sourceline,setting,applied) ORDER BY seqno) AS values
 FROM pg_catalog.pg_show_all_file_settings() GROUP BY 1
)
SELECT name,setting,unit,context,source,pending_restart,boot_val,reset_val,min_val,max_val,enumvals,vartype,short_desc,
 o.values AS "Banco e papel",f.values AS "Arquivos"
 FROM pg_catalog.pg_settings p LEFT JOIN overrides o ON o.param=p.name LEFT JOIN config f ON f.param=p.name
 WHERE name !~* '(password|secret|credential|conninfo|token|passphrase|archive_command|restore_command)' ORDER BY name"#
        }
        Report::Spfile => {
            r#"SELECT coalesce(d.datname,'*') AS "Banco",coalesce(r.rolname,'*') AS "Papel",CASE WHEN split_part(v,'=',1) ~* '(password|secret|credential|conninfo|token|passphrase|archive_command|restore_command)' THEN '[oculto]' ELSE v END AS "Configuração" FROM pg_catalog.pg_db_role_setting s LEFT JOIN pg_catalog.pg_database d ON d.oid=s.setdatabase LEFT JOIN pg_catalog.pg_roles r ON r.oid=s.setrole CROSS JOIN LATERAL unnest(setconfig) v ORDER BY 1,2"#
        }
        Report::Roles => {
            r#"SELECT rolname,rolcanlogin,rolsuper,rolinherit,rolcreatedb,rolcreaterole,rolreplication,rolbypassrls,rolconnlimit,rolvaliduntil FROM pg_catalog.pg_roles ORDER BY rolname"#
        }
        Report::Grants => {
            r#"WITH RECURSIVE paths(member,roleid,chain) AS (SELECT member,roleid,ARRAY[member,roleid] FROM pg_catalog.pg_auth_members UNION ALL SELECT p.member,m.roleid,p.chain||m.roleid FROM paths p JOIN pg_catalog.pg_auth_members m ON p.roleid=m.member WHERE NOT m.roleid=ANY(p.chain) AND cardinality(p.chain)<16) SELECT pg_catalog.pg_get_userbyid(member) AS "Membro",pg_catalog.pg_get_userbyid(roleid) AS "Papel",pg_catalog.pg_has_role(member,roleid,'USAGE') AS "Uso imediato",array_to_string(ARRAY(SELECT pg_catalog.pg_get_userbyid(x) FROM unnest(chain) x),' → ') AS "Caminho" FROM paths LIMIT 950"#
        }
        Report::Access => {
            r#"SELECT n.nspname AS "Schema",c.relname AS "Objeto",CASE WHEN a.grantee=0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(a.grantee) END AS "Beneficiário",a.privilege_type,a.is_grantable,pg_catalog.pg_get_userbyid(c.relowner) AS "Proprietário", c.relrowsecurity AS "RLS" FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON c.relnamespace=n.oid CROSS JOIN LATERAL pg_catalog.aclexplode(coalesce(c.relacl,pg_catalog.acldefault('r',c.relowner))) a WHERE n.nspname=current_schema() AND c.relkind IN ('r','p','v','m','f') ORDER BY 2,3,4 LIMIT 950"#
        }
        Report::DefaultAccess => {
            r#"SELECT schemaname,tablename,policyname,permissive,roles,cmd,qual,with_check FROM pg_catalog.pg_policies WHERE schemaname=current_schema() ORDER BY tablename,policyname"#
        }
        Report::Space => {
            r#"SELECT datname,pg_catalog.pg_database_size(oid) AS "Bytes",age(datfrozenxid) AS "Idade XID",datconnlimit AS "Conexões permitidas",pg_catalog.pg_get_userbyid(datdba) AS "Proprietário" FROM pg_catalog.pg_database WHERE datallowconn AND has_database_privilege(oid,'CONNECT') ORDER BY 2 DESC"#
        }
        Report::Files => {
            r#"SELECT spcname,pg_catalog.pg_get_userbyid(spcowner) AS "Proprietário",pg_catalog.pg_tablespace_location(oid) AS "Local",spcoptions FROM pg_catalog.pg_tablespace ORDER BY 1"#
        }
        Report::Tables => {
            r#"SELECT s.schemaname,s.relname,pg_catalog.pg_total_relation_size(s.relid) AS "Bytes",s.n_live_tup,s.n_dead_tup,s.n_mod_since_analyze,s.last_vacuum,s.last_autovacuum,s.last_analyze,s.last_autoanalyze,s.seq_scan,s.idx_scan,age(c.relfrozenxid) AS "Idade XID",c.reloptions FROM pg_catalog.pg_stat_user_tables s JOIN pg_catalog.pg_class c ON c.oid=s.relid WHERE s.schemaname=current_schema() ORDER BY 3 DESC LIMIT 950"#
        }
        Report::Indexes => {
            r#"SELECT s.schemaname,s.indexrelname,s.relname,pg_catalog.pg_relation_size(s.indexrelid) AS "Bytes",s.idx_scan,s.idx_tup_read,s.idx_tup_fetch,i.indisunique,i.indisprimary,i.indisvalid,i.indisready,pg_catalog.pg_get_indexdef(s.indexrelid) AS "Definição",d.stats_reset FROM pg_catalog.pg_stat_user_indexes s JOIN pg_catalog.pg_index i ON i.indexrelid=s.indexrelid JOIN pg_catalog.pg_stat_database d ON d.datname=current_database() WHERE s.schemaname=current_schema() ORDER BY i.indisvalid,4 DESC LIMIT 950"#
        }
        Report::Partitions => {
            r#"SELECT n.nspname, c.relname, pn.nspname AS "Schema pai",p.relname AS "Tabela pai",pg_catalog.pg_get_expr(c.relpartbound,c.oid) AS "Intervalo",pg_catalog.pg_total_relation_size(c.oid) AS "Bytes" FROM pg_catalog.pg_inherits i JOIN pg_catalog.pg_class c ON c.oid=i.inhrelid JOIN pg_catalog.pg_class p ON p.oid=i.inhparent JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace JOIN pg_catalog.pg_namespace pn ON pn.oid=p.relnamespace WHERE c.relispartition AND n.nspname=current_schema() ORDER BY 3,4,2"#
        }
        Report::Replica => {
            r#"SELECT pg_is_in_recovery() AS "Em recuperação",s.application_name,s.client_addr,s.state,s.sync_state,s.sent_lsn,s.write_lsn,s.flush_lsn,s.replay_lsn,s.write_lag,s.flush_lag,s.replay_lag,pg_catalog.pg_wal_lsn_diff(s.sent_lsn,s.replay_lsn) AS "Pendente (B)",pg_last_xact_replay_timestamp() AS "Última aplicação local" FROM (SELECT 1) h LEFT JOIN pg_catalog.pg_stat_replication s ON true"#
        }
        Report::Slots => {
            r#"SELECT slot_name,slot_type,database,active,active_pid,restart_lsn,confirmed_flush_lsn,pg_catalog.pg_wal_lsn_diff(CASE WHEN pg_catalog.pg_is_in_recovery() THEN pg_catalog.pg_last_wal_replay_lsn() ELSE pg_catalog.pg_current_wal_lsn() END,restart_lsn) AS "Retido (B)" FROM pg_catalog.pg_replication_slots ORDER BY 8 DESC NULLS LAST"#
        }
        Report::Backups => {
            r#"SELECT current_setting('archive_mode') AS "Modo",archived_count,last_archived_wal,last_archived_time,failed_count,last_failed_wal,last_failed_time,stats_reset FROM pg_catalog.pg_stat_archiver"#
        }
        Report::Jobs => {
            r#"WITH clock AS (
    SELECT nullif(pg_catalog.current_setting('cron.timezone',true),'') AS zone,
           pg_catalog.current_setting('cron.launch_active_jobs',true) AS launch
)
SELECT j.jobid AS "ID", pg_catalog.to_jsonb(j)->>'jobname' AS "Job",
       j.username AS "Usuário", j.database AS "Banco",
       CASE WHEN NOT j.active THEN 'INACTIVE' WHEN c.launch='off' THEN 'PAUSED' ELSE 'ACTIVE' END AS "Estado",
       pg_catalog.to_char(pg_catalog.statement_timestamp() AT TIME ZONE coalesce(c.zone,'GMT'),'YYYY-MM-DD HH24:MI:SS') AS "Relógio do agendador",
       coalesce(c.zone,'GMT (presumido)') AS "Fuso", j.schedule AS "Agenda",
       j.nodename AS "Host", j.nodeport AS "Porta",
       pg_catalog.current_setting('cron.log_run',true) AS "Registrar execuções"
FROM cron.job j CROSS JOIN clock c ORDER BY j.database,j.username,j.jobid"#
        }
        Report::Runs => {
            r#"WITH clock AS (
    SELECT nullif(pg_catalog.current_setting('cron.timezone',true),'') AS zone
)
SELECT r.jobid AS "ID", r.runid AS "Execução", r.username AS "Usuário", r.database AS "Banco",
       r.status AS "Estado",
       pg_catalog.to_char(r.start_time AT TIME ZONE coalesce(c.zone,'GMT'),'YYYY-MM-DD HH24:MI:SS') AS "Início",
       coalesce(c.zone,'GMT (presumido)') AS "Fuso", (r.end_time-r.start_time)::text AS "Duração",
       r.job_pid AS "PID",
       pg_catalog.to_char(r.end_time AT TIME ZONE coalesce(c.zone,'GMT'),'YYYY-MM-DD HH24:MI:SS') AS "Fim",
       r.start_time AS "Início com fuso", r.end_time AS "Fim com fuso"
FROM cron.job_run_details r CROSS JOIN clock c
ORDER BY r.start_time DESC NULLS LAST,r.runid DESC LIMIT 500"#
        }
        Report::Audit => {
            r#"SELECT name,setting,unit,source FROM pg_catalog.pg_settings WHERE name LIKE 'log_%' OR name LIKE 'pgaudit.%' ORDER BY name"#
        }
        Report::Inventory => {
            r#"SELECT version(),pg_catalog.inet_server_addr(),pg_catalog.inet_server_port(),current_database(),session_user,current_user,current_schema(),current_setting('transaction_read_only'),pg_catalog.pg_is_in_recovery(),pg_catalog.pg_postmaster_start_time()"#
        }
        _ => return None,
    })
}

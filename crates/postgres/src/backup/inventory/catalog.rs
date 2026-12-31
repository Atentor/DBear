use super::*;

// Keep the same login, certificate checks and search_path as DBear. This is
// a short, read-only transaction on a private connection, never the editor.
impl Plan {
    pub(super) fn snapshot(
        &self,
        password: &str,
        cancel: &Receiver<()>,
        entries: Option<&[String]>,
    ) -> Result<Snapshot, String> {
        check_cancelled(cancel)?;
        let cfg = crate::config(&self.profile, password.into(), "DBear backup")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        runtime.block_on(async {
            let inspect = async {
                match self.profile.tls {
                    TlsMode::VerifyFull => self.fetch(cfg,crate::tls::verify_full(self.profile.ca_file.trim())?,entries).await,
                    TlsMode::Require => self.fetch(cfg,crate::tls::require()?,entries).await,
                    TlsMode::Disable => self.fetch(cfg,NoTls,entries).await,
                }
            };
            tokio::select! {
                value = tokio::time::timeout(Duration::from_secs(45),inspect) =>
                    value.map_err(|_| "Tempo esgotado ao conferir o catálogo.".to_string())?,
                _ = async { while check_cancelled(cancel).is_ok() {tokio::time::sleep(Duration::from_millis(100)).await;} } =>
                    Err("Backup cancelado durante a conferência.".into()),
            }
        })
    }

    async fn fetch<T: MakeTlsConnect<Socket>>(
        &self,
        cfg: tokio_postgres::Config,
        tls: T,
        entries: Option<&[String]>,
    ) -> Result<Snapshot, String> {
        let (client, connection) = cfg.connect(tls).await.map_err(crate::describe)?;
        tokio::select! {
            result=self.load(&client,entries) => result,
            _=connection => Err("A conexão de conferência foi encerrada.".into()),
        }
    }

    async fn load(&self, client: &Client, entries: Option<&[String]>) -> Result<Snapshot, String> {
        crate::workspace_context(client, &self.profile).await?;
        client.batch_execute("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL statement_timeout = '12s'; SET LOCAL lock_timeout = '2s'; SET LOCAL search_path = pg_catalog").await.map_err(crate::describe)?;
        let identity = client.query_one("SELECT current_setting('server_version_num')::int/10000,
              format('PostgreSQL %s · %s · %s · OID %s',current_setting('server_version'),session_user,current_database(),oid)
              FROM pg_database WHERE datname=current_database()", &[]).await.map_err(crate::describe)?;
        let mut snapshot = Snapshot {
            major: identity.get::<_, i32>(0) as u32,
            identity: identity.get(1),
            ..Default::default()
        };
        let schemas = self.selection.schemas();
        let names = self.selection.tables();
        for row in client
            .query(OBJECTS, &[&schemas, &names])
            .await
            .map_err(crate::describe)?
        {
            if snapshot.objects.len() >= MAX_ITEMS {
                return Err("Mais de 100.000 objetos no catálogo. Reduza a seleção.".into());
            }
            let kind: &str = row.get(0);
            let schema: &str = row.get(1);
            let name: &str = row.get(2);
            snapshot.objects.insert(
                format!("{kind} {schema} {name}"),
                Object {
                    oid: row.get(3),
                    owner: row.get(4),
                    valid: row.get(5),
                    table: (kind == "TABLE").then(|| (schema.to_owned(), name.to_owned())),
                },
            );
        }
        for row in client
            .query(DEPENDENCIES, &[&schemas, &names])
            .await
            .map_err(crate::describe)?
        {
            snapshot.dependencies.push(row.get(0));
        }
        if let Some(entries) = entries {
            let (mut samples, mut nonempty) = (0, 0);
            for (schema, table) in entries
                .iter()
                .filter(|entry| entry.starts_with("TABLE DATA "))
                .filter_map(|entry| snapshot.lookup(entry)?.0.table.as_ref())
                .take(10)
            {
                // Read presence only, never user data. ONLY avoids following
                // unreviewed children or partition foreign tables.
                let sql = format!(
                    "SELECT EXISTS (SELECT FROM ONLY {}.{} LIMIT 1)",
                    quoted(schema),
                    quoted(table)
                );
                let exists: bool = client
                    .query_one(&sql, &[])
                    .await
                    .map_err(crate::describe)?
                    .get(0);
                samples += 1;
                nonempty += usize::from(exists);
            }
            snapshot.samples = samples;
            snapshot.nonempty = nonempty;
        }
        client
            .batch_execute("ROLLBACK")
            .await
            .map_err(crate::describe)?;
        Ok(snapshot)
    }
}

const OBJECTS:&str = "
WITH selected AS (
 SELECT c.oid,c.relname::text AS name,n.nspname::text AS ns,c.relkind,pg_get_userbyid(c.relowner)::text AS owner
 FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
 WHERE c.relkind IN ('r','p','v','m','S','i','I')
 AND (cardinality($1::text[])=0 OR n.nspname::text=ANY($1))
 AND (cardinality($2::text[])=0 OR c.relname::text=ANY($2))
 AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_(toast|temp)'
)
SELECT CASE s.relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' WHEN 'S' THEN 'SEQUENCE'
       WHEN 'i' THEN 'INDEX' WHEN 'I' THEN 'INDEX' ELSE 'TABLE' END, s.ns,s.name,s.oid,s.owner,
       coalesce(i.indisvalid,true)
FROM selected s LEFT JOIN pg_index i ON i.indexrelid=s.oid
UNION ALL
SELECT CASE WHEN k.contype='f' THEN 'FK CONSTRAINT' ELSE 'CONSTRAINT' END,
       s.ns,s.name||' '||k.conname,k.oid,s.owner,k.convalidated
FROM pg_constraint k JOIN selected s ON s.oid=k.conrelid
LIMIT 100001";

const DEPENDENCIES:&str="
WITH links AS (
 SELECT conrelid AS origin, confrelid AS dest FROM pg_constraint WHERE contype='f'
 UNION ALL
 SELECT r.ev_class, d.refobjid FROM pg_rewrite r
 JOIN pg_depend d ON d.classid='pg_rewrite'::regclass AND d.objid=r.oid AND d.refclassid='pg_class'::regclass
)
SELECT DISTINCT format('%I.%I → %I.%I',ns.nspname,c.relname,nd.nspname,t.relname)
FROM links l JOIN pg_class c ON c.oid=l.origin JOIN pg_namespace ns ON ns.oid=c.relnamespace
JOIN pg_class t ON t.oid=l.dest JOIN pg_namespace nd ON nd.oid=t.relnamespace
WHERE (cardinality($1::text[])=0 OR ns.nspname::text=ANY($1))
AND (cardinality($2::text[])=0 OR c.relname::text=ANY($2))
AND NOT ((cardinality($1)=0 OR nd.nspname::text=ANY($1)) AND (cardinality($2)=0 OR t.relname::text=ANY($2)))
AND nd.nspname NOT IN ('pg_catalog','information_schema')
ORDER BY 1 LIMIT 1000";

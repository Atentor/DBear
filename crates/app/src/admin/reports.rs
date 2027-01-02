use database::Engine;
pub use database::admin::Report;
/// Presentation only. Keep field positions and the original names used by
/// comparisons and the SQL preview, including server-specific fields.
pub(super) fn label_columns(report: Report, columns: &mut [String]) {
    for field in columns {
        let name = match field.to_ascii_lowercase().as_str() {
            "schemaname" | "nspname" | "owner" | "schema_name" | "table_schema" => "Schema",
            "table_owner" if report == Report::Partitions => "Schema",
            "table_owner" => "Schema da tabela",
            "table_name" if report == Report::Access => "Objeto",
            "relname" if report == Report::Partitions => "Partição",
            "table_name" | "relname" | "tablename" => "Tabela",
            "partition_name" => "Partição",
            "partition_position" | "attnum" | "column_id" => "Posição",
            "indexrelname" | "index_name" => "Índice",
            "conname" | "constraint_name" => "Constraint",
            "constraint_type" | "contype" | "type" | "index_type" | "vartype" => "Tipo",
            "validated" | "convalidated" => "Validada",
            "pg_get_constraintdef" | "definition" => "Definição",
            "column_name" => "Coluna",
            "proname" => "Rotina",
            "args" => "Argumentos",
            "line" => "Linha",
            "text" => "Texto",
            "data_length" => "Bytes",
            "data_precision" => "Precisão",
            "data_scale" => "Escala",
            "virtual_column" => "Virtual",
            "attidentity" => "Identidade",
            "attgenerated" => "Gerada",
            "n_live_tup" => "Linhas vivas",
            "n_dead_tup" => "Linhas mortas",
            "n_mod_since_analyze" => "Alterações desde ANALYZE",
            "last_vacuum" => "Último VACUUM",
            "last_autovacuum" => "Último autovacuum",
            "last_analyze" => "Último ANALYZE",
            "last_autoanalyze" => "Último autoanalyze",
            "last_analyzed" => "Última análise",
            "blocks" => "Blocos",
            "num_rows" => "Linhas estimadas",
            "avg_row_len" => "Média por linha (B)",
            "partitioned" => "Particionada",
            "seq_scan" => "Varreduras sequenciais",
            "idx_scan" => "Varreduras por índice",
            "idx_tup_read" => "Entradas lidas",
            "idx_tup_fetch" => "Linhas obtidas",
            "indisunique" => "Único",
            "indisprimary" => "Chave primária",
            "indisvalid" => "Válido",
            "indisready" => "Pronto para escrita",
            "stats_reset" => "Último reset",
            "uniqueness" => "Unicidade",
            "distinct_keys" => "Chaves distintas",
            "spcname" | "tablespace_name" => "Tablespace",
            "file_name" => "Arquivo",
            "bytes" => "Bytes",
            "used_bytes" => "Usado (B)",
            "max_bytes" | "maxbytes" => "Limite (B)",
            "pct" => "Uso (%)",
            "autoextensible" => "Extensão automática",
            "name" if matches!(report, Report::Settings | Report::Spfile | Report::Audit) => {
                "Parâmetro"
            }
            "name" => "Nome",
            "short_desc" | "description" => "Descrição",
            "setting" | "display_value" => "Valor",
            "unit" | "units" => "Unidade",
            "context" => "Contexto",
            "source" => "Origem",
            "pending_restart" => "Reinício pendente",
            "min_val" => "Mínimo",
            "max_val" => "Máximo",
            "boot_val" => "Padrão original",
            "reset_val" => "Valor após RESET",
            "enumvals" => "Valores aceitos",
            "rolname" => "Papel",
            "rolcanlogin" => "Login",
            "rolsuper" => "Superusuário",
            "rolinherit" => "Herda privilégios",
            "rolcreatedb" => "Cria bancos",
            "rolcreaterole" => "Cria papéis",
            "rolconnlimit" => "Limite de conexões",
            "rolvaliduntil" | "expiry_date" => "Validade",
            "grantee" | "origem" => "Beneficiário",
            "grantor" => "Concedente",
            "granted_role" => "Papel",
            "privilege" | "privilege_type" => "Privilégio",
            "grantable" | "is_grantable" => "Pode conceder",
            "policyname" => "Política",
            "pid" => "PID",
            "usename" | "username" => "Usuário",
            "application_name" => "Aplicação",
            "state" | "status" | "account_status" => "Estado",
            "xact_start" | "start_time" => "Início",
            "wait_event" | "event" => "Evento",
            "wait_event_type" | "wait_class" => "Tipo de espera",
            "datname" | "current_database" | "database" => "Banco",
            "opname" => "Operação",
            "elapsed_seconds" => "Duração (s)",
            "time_remaining" => "Restante (s)",
            "sofar" => "Concluído",
            "totalwork" => "Total",
            "instance_name" => "Instância",
            "service_name" => "Serviço",
            "version" => "Versão",
            _ => continue,
        };
        name.clone_into(field);
    }
}

#[test]
fn object_headers_distinguish_owners_and_preserve_unknown_fields() {
    let mut pg = [
        "schemaname",
        "indexrelname",
        "relname",
        "Bytes",
        "Δ bytes",
        "idx_scan",
    ]
    .map(String::from);
    label_columns(Report::Indexes, &mut pg);
    assert_eq!(
        pg,
        [
            "Schema",
            "Índice",
            "Tabela",
            "Bytes",
            "Δ bytes",
            "Varreduras por índice"
        ]
    );
    let mut oracle = ["OWNER", "INDEX_NAME", "TABLE_NAME", "TABLE_OWNER", "SQL"].map(String::from);
    label_columns(Report::Indexes, &mut oracle);
    assert_eq!(
        oracle,
        ["Schema", "Índice", "Tabela", "Schema da tabela", "SQL"]
    );
}

pub trait ReportView: Sized + Copy {
    fn title(self) -> &'static str;
    fn list(engine: Engine) -> impl Iterator<Item = Self>;
    fn repeatable(self) -> bool;
    fn sql(self, engine: Engine, ns: Option<&str>) -> Result<String, String>;
}
impl ReportView for Report {
    fn title(self) -> &'static str {
        match self {
            Self::Health => "Saúde e atividade",
            Self::Top => "Top SQL",
            Self::Tx => "Transações abertas",
            Self::Wait => "Esperas",
            Self::Progress => "Progresso de operações",
            Self::Structure => "Comparar · colunas",
            Self::Constraints => "Comparar · constraints",
            Self::Dependencies => "Comparar · dependências",
            Self::Code => "Comparar · código",
            Self::Settings => "Parâmetros",
            Self::Spfile => "Parâmetros persistidos",
            Self::Roles => "Usuários e papéis",
            Self::Grants => "Associações de papéis",
            Self::Access => "Permissões por objeto",
            Self::DefaultAccess => "Privilégios e políticas",
            Self::Space => "Armazenamento",
            Self::Files => "Tablespaces e arquivos",
            Self::Tables => "Tabelas e estatísticas",
            Self::Indexes => "Índices",
            Self::Partitions => "Partições",
            Self::Replica => "Replicação",
            Self::Slots => "Retenção e transporte",
            Self::Backups => "Recuperação",
            Self::Jobs => "Agendamentos",
            Self::Runs => "Histórico de jobs",
            Self::Audit => "Auditoria do servidor",
            Self::Inventory => "Inventário",
            Self::Rac => "Instâncias RAC",
            Self::Ash => "ASH · Diagnostics Pack",
            Self::Awr => "AWR · Diagnostics Pack",
            Self::Addm => "ADDM · Diagnostics Pack",
            Self::SqlMonitor => "SQL Monitor · Tuning Pack",
        }
    }
    fn list(engine: Engine) -> impl Iterator<Item = Self> {
        Self::ALL.iter().copied().filter(move |r| match engine {
            Engine::Oracle => true,
            Engine::PostgreSql => restgo_postgres::admin::report(*r).is_some(),
            Engine::MySql => dbear_mysql::admin::report(*r).is_some(),
            Engine::SqlServer => dbear_mssql::admin::report(*r).is_some(),
        })
    }
    fn repeatable(self) -> bool {
        matches!(
            self,
            Self::Health
                | Self::Top
                | Self::Tx
                | Self::Wait
                | Self::Progress
                | Self::Replica
                | Self::Slots
                | Self::Runs
        )
    }
    fn sql(self, engine: Engine, ns: Option<&str>) -> Result<String, String> {
        let sql = match engine {
            Engine::MySql => dbear_mysql::admin::report(self),
            Engine::SqlServer => dbear_mssql::admin::report(self),
            Engine::Oracle => dbear_oracle::admin::report(self),
            Engine::PostgreSql => restgo_postgres::admin::report(self),
        }
        .ok_or("Consulta indisponível neste banco.")?;
        if engine == Engine::SqlServer && sql.contains("{schema}") {
            let schema = ns
                .filter(|s| !s.is_empty() && !s.contains('\0'))
                .ok_or("Selecione o schema do workspace SQL Server.")?;
            return Ok(sql.replace("{schema}", &database::mssql_sql::literal(schema)));
        }
        if self == Self::Top && engine == Engine::PostgreSql {
            return Ok(match ns {
                Some(name) => sql.replace("{extension}", &super::actions::ident(name)),
                None => restgo_postgres::admin::EXTENSION.into(),
            });
        }
        Ok(sql.to_owned())
    }
}

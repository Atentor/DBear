//! PostgreSQL 18 metadata. Only the catalog OID is substituted into queries.
//! Identifiers for generated DDL are quoted by PostgreSQL, never copied from the UI.
use database::{DbObject, ObjectKind};

fn query(obj: &DbObject, sql: &str) -> String {
    sql.trim()
        .replace("$oid", &format!("{}::pg_catalog.oid", obj.oid))
}

pub(super) fn summary(obj: &DbObject) -> String {
    query(obj, SUMMARY)
}

pub(super) fn sections(obj: &DbObject) -> Vec<(&'static str, String)> {
    let table = obj.kind == ObjectKind::Table;
    let foreign = obj.kind == ObjectKind::ForeignTable;
    let materialized = obj.kind == ObjectKind::MaterializedView;
    let mut sections = Vec::new();
    let mut add = |name, sql| sections.push((name, query(obj, sql)));
    add("Colunas", COLUMNS);
    if table || foreign {
        add("Restrições", CONSTRAINTS);
    }
    if table {
        add("Chaves estrangeiras", FOREIGN_KEYS);
    }
    if table || materialized {
        add("Índices", INDEXES);
    }
    add("Dependências", DEPENDENCIES);
    add("Referências", REFERENCES);
    if table || foreign {
        add("Partições", PARTITIONS);
    }
    if !materialized {
        add("Triggers", TRIGGERS);
        add("Regras", RULES);
    }
    if table {
        add("Políticas", POLICIES);
    }
    if table || materialized {
        add("Estatísticas", STATISTICS);
    }
    add("Permissões", PRIVILEGES);
    add(
        "DDL",
        if table || foreign {
            TABLE_DDL
        } else {
            VIEW_DDL
        },
    );
    sections
}

const SUMMARY: &str = r#"
SELECT c.relname AS "Nome", pg_catalog.pg_get_userbyid(c.relowner) AS "Proprietário",
       CASE WHEN c.relkind IN ('r','p','m') THEN ts.spcname END AS "Tablespace",
       c.oid AS "OID",
       CASE WHEN c.relkind NOT IN ('r','p') THEN 'Não aplicável'
            WHEN NOT c.relrowsecurity THEN 'Desativado'
            WHEN c.relforcerowsecurity THEN 'Forçado' ELSE 'Ativado' END AS "RLS",
       coalesce(nullif(pg_catalog.concat_ws(' · ',
           CASE WHEN c.relispartition THEN pg_catalog.pg_get_expr(c.relpartbound, c.oid) END,
           CASE WHEN c.relkind = 'p' THEN pg_catalog.pg_get_partkeydef(c.oid) END), ''), 'Não') AS "Particionamento",
       pg_catalog.obj_description(c.oid, 'pg_class') AS "Comentário",
       pg_catalog.array_to_string(c.reloptions || f.ftoptions, ', ') AS "Opções"
FROM pg_catalog.pg_class c
LEFT JOIN pg_catalog.pg_foreign_table f ON f.ftrelid = c.oid
LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = coalesce(nullif(c.reltablespace, 0),
    (SELECT dattablespace FROM pg_catalog.pg_database WHERE datname = pg_catalog.current_database()))
WHERE c.oid = $oid;"#;

const COLUMNS: &str = r##"
SELECT a.attname AS "Nome",
       pg_catalog.format_type(a.atttypid, a.atttypmod) AS "Tipo",
       CASE WHEN EXISTS (SELECT FROM pg_catalog.pg_constraint k
                         WHERE k.conrelid = a.attrelid AND k.contype = 'p'
                           AND a.attnum = ANY(k.conkey)) THEN 'Sim' ELSE 'Não' END AS "PK",
       CASE WHEN a.attnotnull THEN 'Não' ELSE 'Sim' END AS "Aceita nulo",
       CASE WHEN a.attgenerated = '' THEN pg_catalog.pg_get_expr(d.adbin, d.adrelid) END AS "Padrão",
       CASE a.attidentity WHEN 'a' THEN 'ALWAYS' WHEN 'd' THEN 'BY DEFAULT' END AS "Identidade",
       CASE a.attgenerated WHEN 's' THEN 'STORED' WHEN 'v' THEN 'VIRTUAL' END AS "Gerada",
       CASE WHEN a.attgenerated <> '' THEN pg_catalog.pg_get_expr(d.adbin, d.adrelid) END AS "Expressão",
       pg_catalog.col_description(a.attrelid, a.attnum) AS "Comentário", a.attnum AS "Posição"
FROM pg_catalog.pg_attribute a
LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
WHERE a.attrelid = $oid AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum;"##;

const CONSTRAINTS: &str = r#"
SELECT k.conname AS "Nome",
       CASE k.contype WHEN 'p' THEN 'Chave primária' WHEN 'u' THEN 'Única'
            WHEN 'c' THEN 'CHECK' WHEN 'x' THEN 'Exclusão' WHEN 'n' THEN 'NOT NULL' END AS "Tipo",
       pg_catalog.pg_get_constraintdef(k.oid) AS "Definição",
       CASE WHEN k.convalidated THEN 'Sim' ELSE 'Não' END AS "Validada",
       CASE WHEN pg_catalog.to_jsonb(k)->>'conenforced' = 'false' THEN 'Não' ELSE 'Sim' END AS "Aplicada",
       pg_catalog.obj_description(k.oid, 'pg_constraint') AS "Comentário"
FROM pg_catalog.pg_constraint k
WHERE k.conrelid = $oid AND k.contype <> 'f' ORDER BY k.contype = 'p' DESC, k.conname;"#;

const FOREIGN_KEYS: &str = r#"
SELECT k.conname AS "Nome", n.nspname AS "Esquema de destino", c.relname AS "Tabela de destino",
       pg_catalog.pg_get_constraintdef(k.oid) AS "Definição",
       CASE WHEN k.convalidated THEN 'Sim' ELSE 'Não' END AS "Validada",
       pg_catalog.obj_description(k.oid, 'pg_constraint') AS "Comentário"
FROM pg_catalog.pg_constraint k
JOIN pg_catalog.pg_class c ON c.oid = k.confrelid
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
WHERE k.conrelid = $oid AND k.contype = 'f' ORDER BY k.conname;"#;

const INDEXES: &str = r#"
SELECT c.relname AS "Nome", am.amname AS "Método",
       CASE WHEN i.indisunique THEN 'Sim' ELSE 'Não' END AS "Único",
       CASE WHEN i.indisprimary THEN 'Sim' ELSE 'Não' END AS "PK",
       CASE WHEN i.indisvalid THEN 'Sim' ELSE 'Não' END AS "Válido",
       pg_catalog.pg_size_pretty(pg_catalog.pg_relation_size(c.oid)) AS "Tamanho",
       pg_catalog.pg_get_indexdef(c.oid) AS "Definição",
       pg_catalog.obj_description(c.oid, 'pg_class') AS "Comentário"
FROM pg_catalog.pg_index i
JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
JOIN pg_catalog.pg_am am ON am.oid = c.relam
WHERE i.indrelid = $oid ORDER BY i.indisprimary DESC, c.relname;"#;

// A view's dependencies belong to its rewrite rule. Table defaults, constraints
// and triggers also own dependency edges independently of their parent.
const DEPENDENCIES: &str = r#"
SELECT DISTINCT pg_catalog.pg_describe_object(d.refclassid, d.refobjid, d.refobjsubid) AS "Depende de",
       pg_catalog.pg_describe_object(d.classid, d.objid, d.objsubid) AS "Origem"
FROM pg_catalog.pg_depend d
WHERE (d.classid = 'pg_catalog.pg_class'::pg_catalog.regclass AND d.objid = $oid
    OR d.classid = 'pg_catalog.pg_rewrite'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_rewrite WHERE ev_class = $oid)
    OR d.classid = 'pg_catalog.pg_attrdef'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_attrdef WHERE adrelid = $oid)
    OR d.classid = 'pg_catalog.pg_constraint'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_constraint WHERE conrelid = $oid)
    OR d.classid = 'pg_catalog.pg_trigger'::pg_catalog.regclass AND d.objid IN
        (SELECT oid FROM pg_catalog.pg_trigger WHERE tgrelid = $oid AND NOT tgisinternal))
  AND NOT (d.refclassid = 'pg_catalog.pg_class'::pg_catalog.regclass AND d.refobjid = $oid)
ORDER BY 1, 2;"#;

const REFERENCES: &str = r#"
SELECT DISTINCT CASE WHEN r.rulename = '_RETURN'
            THEN pg_catalog.pg_describe_object(d.refclassid, r.ev_class, 0)
            ELSE pg_catalog.pg_describe_object(d.classid, d.objid, d.objsubid) END AS "Objeto dependente",
       a.attname AS "Coluna referenciada", pg_catalog.pg_get_constraintdef(k.oid) AS "Chave estrangeira"
FROM pg_catalog.pg_depend d
LEFT JOIN pg_catalog.pg_rewrite r ON d.classid = 'pg_catalog.pg_rewrite'::pg_catalog.regclass AND r.oid = d.objid
LEFT JOIN pg_catalog.pg_constraint k ON d.classid = 'pg_catalog.pg_constraint'::pg_catalog.regclass
       AND k.oid = d.objid AND k.contype = 'f'
LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = d.refobjid AND a.attnum = d.refobjsubid
WHERE d.refclassid = 'pg_catalog.pg_class'::pg_catalog.regclass AND d.refobjid = $oid
  AND d.deptype IN ('n','P','S') AND r.ev_class IS DISTINCT FROM $oid
ORDER BY 1, 2;"#;

const PARTITIONS: &str = r#"
SELECT i.inhparent::pg_catalog.regclass AS "Tabela pai", c.oid::pg_catalog.regclass AS "Partição",
       pg_catalog.pg_get_expr(c.relpartbound, c.oid) AS "Limite",
       pg_catalog.pg_get_partkeydef(i.inhparent) AS "Chave de particionamento"
FROM pg_catalog.pg_inherits i JOIN pg_catalog.pg_class c ON c.oid = i.inhrelid
WHERE c.relispartition AND (i.inhparent = $oid OR i.inhrelid = $oid) ORDER BY c.relname;"#;

const TRIGGERS: &str = r#"
SELECT t.tgname AS "Nome", t.tgfoid::pg_catalog.regprocedure AS "Função",
       CASE t.tgenabled WHEN 'D' THEN 'Desativado' WHEN 'R' THEN 'Réplica'
            WHEN 'A' THEN 'Sempre' ELSE 'Origem' END AS "Execução",
       pg_catalog.pg_get_triggerdef(t.oid) AS "Definição",
       pg_catalog.obj_description(t.oid, 'pg_trigger') AS "Comentário"
FROM pg_catalog.pg_trigger t WHERE t.tgrelid = $oid AND NOT t.tgisinternal ORDER BY t.tgname;"#;

const RULES: &str = r#"
SELECT r.rulename AS "Nome", pg_catalog.pg_get_ruledef(r.oid) AS "Definição",
       pg_catalog.obj_description(r.oid, 'pg_rewrite') AS "Comentário"
FROM pg_catalog.pg_rewrite r WHERE r.ev_class = $oid AND r.rulename <> '_RETURN' ORDER BY r.rulename;"#;

const POLICIES: &str = r#"
SELECT p.polname AS "Nome", CASE WHEN p.polpermissive THEN 'Permissiva' ELSE 'Restritiva' END AS "Tipo",
       CASE p.polcmd WHEN 'r' THEN 'SELECT' WHEN 'a' THEN 'INSERT' WHEN 'w' THEN 'UPDATE'
            WHEN 'd' THEN 'DELETE' ELSE 'ALL' END AS "Comando",
       pg_catalog.array_to_string(ARRAY(SELECT CASE WHEN role_id = 0 THEN 'PUBLIC'
           ELSE pg_catalog.pg_get_userbyid(role_id) END FROM pg_catalog.unnest(p.polroles) role_id), ', ') AS "Papéis",
       pg_catalog.pg_get_expr(p.polqual, p.polrelid) AS "USING",
       pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) AS "WITH CHECK"
FROM pg_catalog.pg_policy p WHERE p.polrelid = $oid ORDER BY p.polname;"#;

const STATISTICS: &str = r#"
SELECT pg_catalog.pg_size_pretty(pg_catalog.pg_total_relation_size(s.relid)) AS "Tamanho total",
       pg_catalog.pg_size_pretty(pg_catalog.pg_indexes_size(s.relid)) AS "Índices",
       s.n_live_tup AS "Linhas vivas (est.)", s.n_dead_tup AS "Linhas mortas (est.)",
       s.seq_scan AS "Leituras sequenciais", s.idx_scan AS "Leituras por índice",
       s.n_tup_ins AS "Inserções", s.n_tup_upd AS "Atualizações", s.n_tup_del AS "Exclusões",
       s.last_vacuum AS "Último VACUUM", s.last_autovacuum AS "Último autovacuum",
       s.last_analyze AS "Último ANALYZE", s.last_autoanalyze AS "Último autoanalyze"
FROM pg_catalog.pg_stat_all_tables s WHERE s.relid = $oid;"#;

const PRIVILEGES: &str = r#"
SELECT CASE WHEN p.grantee = 0 THEN 'PUBLIC' ELSE pg_catalog.pg_get_userbyid(p.grantee) END AS "Papel",
       p.privilege_type AS "Permissão", acl.col AS "Coluna",
       pg_catalog.pg_get_userbyid(p.grantor) AS "Concedida por",
       CASE WHEN p.is_grantable THEN 'Sim' ELSE 'Não' END AS "Pode conceder"
FROM (SELECT NULL::text AS col, coalesce(relacl, pg_catalog.acldefault('r', relowner)) AS grants
      FROM pg_catalog.pg_class WHERE oid = $oid
      UNION ALL SELECT attname, attacl FROM pg_catalog.pg_attribute
      WHERE attrelid = $oid AND attnum > 0 AND NOT attisdropped AND attacl IS NOT NULL) acl
CROSS JOIN LATERAL pg_catalog.aclexplode(acl.grants) p
ORDER BY 1, 3, 2;"#;

const VIEW_DDL: &str = r#"
SELECT pg_catalog.concat(
    'CREATE ', CASE WHEN c.relpersistence = 't' THEN 'TEMPORARY ' END,
    CASE WHEN c.relkind = 'm' THEN 'MATERIALIZED ' END,
    pg_catalog.format('VIEW %I.%I', n.nspname, c.relname),
    CASE WHEN am.oid IS NOT NULL THEN pg_catalog.format(' USING %I', am.amname) END,
    (SELECT ' WITH (' || pg_catalog.string_agg(pg_catalog.format('%I = %L', option_name, option_value), ', ') || ')'
     FROM pg_catalog.pg_options_to_table(c.reloptions)),
    CASE WHEN ts.oid IS NOT NULL THEN pg_catalog.format(' TABLESPACE %I', ts.spcname) END,
    E' AS\n', pg_catalog.rtrim(pg_catalog.pg_get_viewdef(c.oid, false), E'; \n\r\t'),
    CASE WHEN c.relkind = 'm' AND NOT c.relispopulated THEN E'\nWITH NO DATA' END,
    E';\n\n-- A definição não inclui índices, regras adicionais, permissões nem comentários.'
) AS "DDL"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam
LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = c.reltablespace
WHERE c.oid = $oid AND c.relkind IN ('v','m');"#;

// Structural reconstruction, not a backup. The expressions deparsed by
// PostgreSQL use the current search_path. Typed tables, inherited overrides,
// sequence settings and separately managed objects need independent review.
const TABLE_DDL: &str = r#"
SELECT pg_catalog.concat(
    'CREATE ', CASE c.relpersistence WHEN 't' THEN 'TEMPORARY ' WHEN 'u' THEN 'UNLOGGED ' END,
    CASE WHEN c.relkind = 'f' THEN 'FOREIGN ' END,
    pg_catalog.format('TABLE %I.%I', n.nspname, c.relname),
    CASE WHEN c.relispartition THEN
        pg_catalog.format(' PARTITION OF %s %s', parents.names, pg_catalog.pg_get_expr(c.relpartbound, c.oid))
    ELSE pg_catalog.concat(E' (\n',
        pg_catalog.concat_ws(E',\n',
            (SELECT pg_catalog.string_agg(pg_catalog.concat(
                 pg_catalog.format('    %I %s', a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod)),
                 (SELECT ' OPTIONS (' || pg_catalog.string_agg(pg_catalog.format('%I %L', option_name, option_value), ', ') || ')'
                  FROM pg_catalog.pg_options_to_table(a.attfdwoptions)),
                 CASE WHEN a.attcollation <> t.typcollation
                      THEN pg_catalog.format(' COLLATE %I.%I', cn.nspname, coll.collname) END,
                 CASE WHEN a.attidentity = 'a' THEN ' GENERATED ALWAYS AS IDENTITY'
                      WHEN a.attidentity = 'd' THEN ' GENERATED BY DEFAULT AS IDENTITY'
                      WHEN a.attgenerated <> '' THEN pg_catalog.format(' GENERATED ALWAYS AS (%s) %s',
                           pg_catalog.pg_get_expr(d.adbin, d.adrelid),
                           CASE a.attgenerated WHEN 'v' THEN 'VIRTUAL' ELSE 'STORED' END)
                      WHEN d.oid IS NOT NULL THEN ' DEFAULT ' || pg_catalog.pg_get_expr(d.adbin, d.adrelid) END
             ), E',\n' ORDER BY a.attnum)
             FROM pg_catalog.pg_attribute a
             JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
             LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
             LEFT JOIN pg_catalog.pg_collation coll ON coll.oid = a.attcollation
             LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid = coll.collnamespace
             WHERE a.attrelid = c.oid AND a.attnum > 0 AND a.attislocal AND NOT a.attisdropped),
            -- PostgreSQL 18 includes named NOT NULL constraints in pg_constraint.
            (SELECT pg_catalog.string_agg(pg_catalog.format('    CONSTRAINT %I %s',
                    k.conname, pg_catalog.pg_get_constraintdef(k.oid)), E',\n' ORDER BY k.oid)
             FROM pg_catalog.pg_constraint k
             WHERE k.conrelid = c.oid AND k.conislocal AND k.contype IN ('n','p','u','f','x','c'))
        ), E'\n)', ' INHERITS (' || parents.names || ')')
    END,
    CASE WHEN c.relkind = 'p' THEN ' PARTITION BY ' || pg_catalog.pg_get_partkeydef(c.oid) END,
    CASE WHEN am.oid IS NOT NULL THEN pg_catalog.format(' USING %I', am.amname) END,
    (SELECT ' WITH (' || pg_catalog.string_agg(pg_catalog.format('%I = %L', option_name, option_value), ', ') || ')'
     FROM pg_catalog.pg_options_to_table(c.reloptions)),
    CASE WHEN ts.oid IS NOT NULL THEN pg_catalog.format(' TABLESPACE %I', ts.spcname) END,
    CASE WHEN srv.oid IS NOT NULL THEN pg_catalog.format(' SERVER %I', srv.srvname) END,
    (SELECT ' OPTIONS (' || pg_catalog.string_agg(pg_catalog.format('%I %L', option_name, option_value), ', ') || ')'
     FROM pg_catalog.pg_options_to_table(f.ftoptions)),
    E';\n\n-- Reconstrução parcial. Confira sequências, herança, partições e tipos antes de executar.',
    E'\n-- Índices independentes, triggers, políticas, permissões e comentários ficam fora deste CREATE.'
) AS "DDL"
FROM pg_catalog.pg_class c
JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam
LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = c.reltablespace
LEFT JOIN pg_catalog.pg_foreign_table f ON f.ftrelid = c.oid
LEFT JOIN pg_catalog.pg_foreign_server srv ON srv.oid = f.ftserver
CROSS JOIN LATERAL (
    SELECT pg_catalog.string_agg(pg_catalog.format('%I.%I', pn.nspname, p.relname), ', ' ORDER BY i.inhseqno) AS names
    FROM pg_catalog.pg_inherits i JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
    JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace WHERE i.inhrelid = c.oid
) parents
WHERE c.oid = $oid AND c.relkind IN ('r','p','f');"#;

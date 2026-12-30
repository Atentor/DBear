-- Parameters: schema, requested kinds, relation oid, include details,
-- include administration sections, include the designer's type registry,
-- exact object name, whether it must be visible without qualification.
WITH schemas AS (
    SELECT oid, nspname FROM pg_catalog.pg_namespace
    WHERE nspname::text = $1 AND pg_catalog.has_schema_privilege(oid, 'USAGE')
), objects AS (
    SELECT c.relnamespace AS namespace, c.oid AS relation,
           c.relname::text AS name, c.relkind::text AS kind, c.oid AS object_oid,
           NULL::text AS routine_name, NULL::text AS routine_args, false AS is_domain, false AS ordered_set,
           NULL::text AS return_type
      FROM pg_catalog.pg_class c JOIN schemas s ON s.oid = c.relnamespace
     WHERE c.relkind IN ('r','p','v','m','f','S','i','I')
       AND ($2::text[] IS NULL OR c.relkind::text = ANY($2))
       AND ($3::oid IS NULL OR c.oid = $3)
       AND ($7::text IS NULL OR c.relname = $7::text::name)
       AND (NOT $8::boolean OR pg_catalog.pg_table_is_visible(c.oid))
    UNION ALL
    SELECT p.pronamespace, NULL::oid,
           pg_catalog.quote_ident(p.proname) || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
           CASE p.prokind WHEN 'p' THEN 'procedure' WHEN 'a' THEN 'aggregate' ELSE 'function' END,
           p.oid, p.proname::text,
           -- proargtypes contains only inputs, including INOUT. The single-list
           -- identity also handles ordered sets with a shared variadic argument.
           CASE WHEN p.pronargs = 0 THEN CASE WHEN p.prokind = 'a' THEN '*' ELSE '' END
                ELSE (
                    SELECT pg_catalog.string_agg(
                        -- %I quotes each identifier independently of search_path.
                        -- Explicit IN prevents ambiguity with OUT overloads of procedures.
                        pg_catalog.format('%s%I.%I%s',
                            CASE WHEN p.provariadic <> 0 AND arg.pos = p.pronargs THEN 'VARIADIC '
                                 WHEN p.prokind = 'p' THEN 'IN ' ELSE '' END,
                            ns.nspname, coalesce(elem.typname, t.typname),
                            CASE WHEN elem.oid IS NULL THEN '' ELSE '[]' END),
                        ', ' ORDER BY arg.pos)
                      FROM pg_catalog.unnest(p.proargtypes) WITH ORDINALITY AS arg(type_oid, pos)
                      JOIN pg_catalog.pg_type t ON t.oid = arg.type_oid
                      LEFT JOIN pg_catalog.pg_type elem ON elem.oid = t.typelem AND elem.typarray = t.oid
                      JOIN pg_catalog.pg_namespace ns ON ns.oid = coalesce(elem.typnamespace, t.typnamespace)
                    HAVING pg_catalog.count(*) = p.pronargs
                ) END,
           false, coalesce(agg.aggkind IN ('o', 'h'), false), pg_catalog.format_type(p.prorettype, NULL)
      FROM pg_catalog.pg_proc p JOIN schemas s ON s.oid = p.pronamespace
      LEFT JOIN pg_catalog.pg_aggregate agg ON agg.aggfnoid = p.oid
     WHERE ($2 IS NULL OR (CASE p.prokind WHEN 'p' THEN 'procedure' WHEN 'a' THEN 'aggregate' ELSE 'function' END) = ANY($2))
       AND ($3 IS NULL OR p.oid = $3)
       AND ($7 IS NULL OR p.proname = $7::text::name)
       AND (NOT $8 OR pg_catalog.pg_function_is_visible(p.oid))
    UNION ALL
    SELECT t.typnamespace, NULL::oid, t.typname::text, 'type', t.oid, NULL, NULL, t.typtype = 'd', false, NULL
      FROM pg_catalog.pg_type t JOIN schemas s ON s.oid = t.typnamespace
      LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
     WHERE (t.typrelid = 0 OR c.relkind = 'c') AND t.typisdefined
       AND ($2 IS NULL OR 'type' = ANY($2)) AND ($3 IS NULL OR t.oid = $3)
       AND ($7 IS NULL OR t.typname = $7::text::name)
       AND (NOT $8 OR pg_catalog.pg_type_is_visible(t.oid))
       AND NOT (t.typcategory = 'A' AND t.typelem <> 0 AND t.typlen = -1)
), details(rel, section, item) AS (
    SELECT conrelid, CASE contype WHEN 'f' THEN 'Chaves estrangeiras' ELSE 'Restrições' END, conname::text
      FROM pg_catalog.pg_constraint WHERE conrelid <> 0
    UNION ALL SELECT confrelid, 'Referências', conrelid::regclass::text || ' · ' || conname
      FROM pg_catalog.pg_constraint WHERE contype = 'f' AND connamespace IN (SELECT oid FROM schemas)
    UNION ALL SELECT i.indrelid, 'Índices', c.relname FROM pg_catalog.pg_index i
      JOIN pg_catalog.pg_class c ON c.oid = i.indexrelid
    UNION ALL SELECT tgrelid, 'Triggers', tgname FROM pg_catalog.pg_trigger WHERE NOT tgisinternal
    UNION ALL SELECT polrelid, 'Políticas', polname FROM pg_catalog.pg_policy
    UNION ALL SELECT ev_class, 'Regras', rulename FROM pg_catalog.pg_rewrite WHERE rulename <> '_RETURN'
), sections(section, item) AS (
    SELECT 'Triggers de evento', evtname::text FROM pg_catalog.pg_event_trigger
    UNION ALL SELECT 'Publicações', pubname FROM pg_catalog.pg_publication
    UNION ALL SELECT DISTINCT 'Assinaturas', subname FROM pg_catalog.pg_stat_subscription
    UNION ALL SELECT 'Extensões', extname || ' · ' || extversion FROM pg_catalog.pg_extension
    UNION ALL SELECT 'Extensões disponíveis', name FROM pg_catalog.pg_available_extensions WHERE installed_version IS NULL
    UNION ALL SELECT 'Modelos de banco', datname FROM pg_catalog.pg_database WHERE datistemplate
    UNION ALL SELECT 'Espaços de tabelas', spcname FROM pg_catalog.pg_tablespace
    UNION ALL SELECT 'Servidores estrangeiros', srvname FROM pg_catalog.pg_foreign_server
    UNION ALL SELECT 'Papéis', rolname FROM pg_catalog.pg_roles
    UNION ALL SELECT 'Sessões', pid::text || ' · ' || coalesce(usename, '') || ' · ' || coalesce(state, '—')
        FROM pg_catalog.pg_stat_activity WHERE datname = current_database()
    UNION ALL SELECT 'Bloqueios', pid::text || ' · ' || mode || ' · ' || count(*)::text
        FROM pg_catalog.pg_locks WHERE database = (SELECT oid FROM pg_catalog.pg_database WHERE datname = current_database())
          AND pid IS NOT NULL GROUP BY pid, mode
    UNION ALL SELECT 'Banco', 'Codificação · ' || pg_catalog.pg_encoding_to_char(encoding)
        FROM pg_catalog.pg_database WHERE datname = current_database()
    UNION ALL SELECT 'Banco', 'Collation · ' || datcollate FROM pg_catalog.pg_database WHERE datname = current_database()
    UNION ALL SELECT 'Banco', 'Proprietário · ' || pg_catalog.pg_get_userbyid(datdba)
        FROM pg_catalog.pg_database WHERE datname = current_database()
    UNION ALL SELECT 'Servidor', 'PostgreSQL · ' || pg_catalog.current_setting('server_version')
    UNION ALL SELECT 'server_version_num', pg_catalog.current_setting('server_version_num')
    UNION ALL SELECT 'Servidor', 'Usuário · ' || current_user
    UNION ALL SELECT 'Servidor', 'Fuso horário · ' || pg_catalog.current_setting('TimeZone')
), rows AS (
    -- One base row per object, including empty tables. Compute sizes only once.
    SELECT s.nspname::text AS schema_name, o.kind, o.name, NULL::text AS item,
           NULL::text AS typ, NULL::boolean AS nullable, NULL::boolean AS pk, NULL::text AS section,
           CASE WHEN $4::boolean AND o.kind IN ('r','m','i') THEN pg_catalog.pg_total_relation_size(o.relation) END AS size,
           0 AS pos, o.object_oid, o.routine_name, o.routine_args, o.is_domain, o.ordered_set, o.return_type,
           NULL::oid AS type_oid, NULL::text AS identity_kind, NULL::text AS generated_kind,
           NULL::text AS default_sql, NULL::text AS column_comment
      FROM schemas s LEFT JOIN objects o ON o.namespace = s.oid
    UNION ALL
    SELECT s.nspname, o.kind, o.name, a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod),
           NOT a.attnotnull, EXISTS (SELECT FROM pg_catalog.pg_constraint k
             WHERE k.conrelid = a.attrelid AND k.contype = 'p' AND a.attnum = ANY(k.conkey)),
           NULL, NULL, a.attnum, o.object_oid, NULL, NULL, NULL, NULL, NULL,
           a.atttypid, a.attidentity::text,
           CASE WHEN d.oid IS NOT NULL THEN pg_catalog.to_jsonb(a)->>'attgenerated' END,
           pg_catalog.pg_get_expr(d.adbin, d.adrelid), pg_catalog.col_description(a.attrelid, a.attnum)
      FROM objects o JOIN schemas s ON s.oid = o.namespace
      JOIN pg_catalog.pg_attribute a ON a.attrelid = o.relation AND a.attnum > 0 AND NOT a.attisdropped
      LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
     WHERE $4 AND o.kind IN ('r','p','v','m','f')
    UNION ALL
    SELECT s.nspname, o.kind, o.name, d.item, NULL, NULL, NULL, d.section, NULL, 10000,
           o.object_oid, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL
      FROM objects o JOIN schemas s ON s.oid = o.namespace JOIN details d ON d.rel = o.relation
     WHERE $4
    UNION ALL
    SELECT NULL, section, item, NULL, NULL, NULL, NULL, NULL, NULL, 0,
           NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL FROM sections WHERE $5::boolean
    UNION ALL
    -- The editor includes pg_catalog without adding its objects to the tree.
    -- Explicit composites are useful, implicit per-table row types are not.
    SELECT NULL, 'field_type', n.nspname, t.typname, NULL, NULL, NULL, NULL, NULL, 0,
           NULL, NULL, NULL, NULL, NULL, NULL, t.oid, NULL, NULL, NULL, NULL
      FROM pg_catalog.pg_type t
      JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
      LEFT JOIN pg_catalog.pg_class c ON c.oid = t.typrelid
     WHERE $6::boolean AND t.typisdefined AND t.typtype <> 'p' AND (t.typrelid = 0 OR c.relkind = 'c')
       AND pg_catalog.has_type_privilege(t.oid, 'USAGE')
       AND NOT EXISTS (SELECT FROM pg_catalog.pg_type e WHERE e.oid = t.typelem AND e.typarray = t.oid)
       AND (t.typnamespace IN (SELECT oid FROM schemas)
            OR (n.nspname = 'pg_catalog'
                AND t.typname NOT IN ('aclitem','char','cid','gtsvector','int2vector','oidvector',
                                      'pg_dependencies','pg_mcv_list','pg_ndistinct','pg_node_tree')
                AND t.typname NOT LIKE 'pg!_brin!_%' ESCAPE '!'))
)
SELECT rows.*, pg_catalog.pg_get_userbyid(rel.relowner)::text AS owner_name,
       pg_catalog.obj_description(rel.oid,'pg_class') AS table_comment,
       sp.spcname::text AS table_space, rel.relrowsecurity, rel.relforcerowsecurity,
       tn.nspname::text AS type_schema, coalesce(elem.typname, typ.typname)::text AS type_name,
       elem.oid IS NOT NULL AS is_array, typ.typarray <> 0 AS has_array,
       CASE WHEN rows.kind = 'field_type' AND typ.typtype = 'e' THEN
           ARRAY(SELECT e.enumlabel::text FROM pg_catalog.pg_enum e
                  WHERE e.enumtypid = typ.oid ORDER BY e.enumsortorder)
       END AS enum_labels
  FROM rows
  LEFT JOIN pg_catalog.pg_class rel ON rows.pos=0 AND rows.kind IN ('r','p')
      AND rows.object_oid=rel.oid AND rows.schema_name IS NOT NULL
  LEFT JOIN pg_catalog.pg_tablespace sp ON sp.oid=rel.reltablespace
  LEFT JOIN pg_catalog.pg_type typ ON typ.oid = rows.type_oid
  LEFT JOIN pg_catalog.pg_type elem ON elem.oid = typ.typelem AND elem.typarray = typ.oid
  LEFT JOIN pg_catalog.pg_namespace tn ON tn.oid = coalesce(elem.typnamespace, typ.typnamespace)
ORDER BY (schema_name = 'public') DESC, schema_name COLLATE "C",
         kind COLLATE "C", name COLLATE "C", object_oid, pos, section COLLATE "C", item COLLATE "C"

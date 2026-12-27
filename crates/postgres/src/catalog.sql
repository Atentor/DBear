WITH schemas AS (
    SELECT n.oid, n.nspname
      FROM pg_catalog.pg_namespace n
     WHERE n.nspname NOT LIKE 'pg!_%' ESCAPE '!'
       AND n.nspname <> 'information_schema'
       AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
), objects AS (
    SELECT c.relnamespace AS namespace, c.oid AS relation,
           c.relname::text AS name, c.relkind::text AS kind
      FROM pg_catalog.pg_class c
      JOIN schemas s ON s.oid = c.relnamespace
     WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
    UNION ALL
    SELECT p.pronamespace, NULL::oid,
           p.proname || '(' || pg_catalog.pg_get_function_identity_arguments(p.oid) || ')',
           CASE p.prokind WHEN 'p' THEN 'procedure' ELSE 'function' END
      FROM pg_catalog.pg_proc p
      JOIN schemas s ON s.oid = p.pronamespace
     WHERE p.prokind IN ('f', 'w', 'p')
)
SELECT s.nspname::text, o.kind, o.name, a.attname::text,
       pg_catalog.format_type(a.atttypid, a.atttypmod),
       NOT a.attnotnull,
       EXISTS (
           SELECT FROM pg_catalog.pg_constraint k
            WHERE k.conrelid = a.attrelid AND k.contype = 'p'
              AND a.attnum = ANY(k.conkey)
       )
  FROM schemas s
  LEFT JOIN objects o ON o.namespace = s.oid
  LEFT JOIN pg_catalog.pg_attribute a
         ON a.attrelid = o.relation AND a.attnum > 0 AND NOT a.attisdropped
 ORDER BY (s.nspname = 'public') DESC, s.nspname,
          o.kind COLLATE "C", o.name COLLATE "C", a.attnum

relations AS (
    SELECT c.*, t.depth, pg_catalog.format('%I.%I', n.nspname, c.relname) AS qname,
           CASE c.relkind WHEN 'm' THEN 'MATERIALIZED VIEW' WHEN 'v' THEN 'VIEW'
                WHEN 'f' THEN 'FOREIGN TABLE' ELSE 'TABLE' END AS kind,
           (SELECT ' WITH (' || pg_catalog.string_agg(pg_catalog.format('%s%I = %L', prefix, option_name, option_value),
                    ', ' ORDER BY prefix, option_name) || ')'
            FROM (VALUES ('', c.reloptions), ('toast.', toast.reloptions)) opts(prefix, options)
            CROSS JOIN LATERAL pg_catalog.pg_options_to_table(opts.options)) AS options_sql
    FROM tree t JOIN pg_catalog.pg_class c ON c.oid = t.oid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    LEFT JOIN pg_catalog.pg_class toast ON toast.oid = c.reltoastrelid
    WHERE c.relnamespace = ctx.namespace
      AND NOT EXISTS (
          SELECT FROM pg_catalog.pg_inherits i JOIN pg_catalog.pg_class parent ON parent.oid = i.inhparent
          WHERE i.inhrelid = c.oid AND c.relispartition AND parent.relnamespace <> ctx.namespace
      )
      AND c.relkind IN ('r','p','f','v','m')
)

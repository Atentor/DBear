definitions AS (
    SELECT c.oid, pg_catalog.concat(
        'CREATE ', CASE c.relpersistence WHEN 't' THEN 'TEMPORARY ' WHEN 'u' THEN 'UNLOGGED ' END,
        c.kind, ' ', c.qname,
        CASE WHEN c.relispartition AND NOT c.needs_attach THEN ' PARTITION OF ' || parents.names END,
        CASE WHEN cols.fields IS NOT NULL THEN E' (\n' || cols.fields || E'\n)'
             WHEN NOT c.relispartition THEN ' ()' END,
        CASE WHEN NOT c.relispartition THEN ' INHERITS (' || parents.names || ')'
             WHEN NOT c.needs_attach THEN ' ' || pg_catalog.pg_get_expr(c.relpartbound, c.oid) END,
        CASE WHEN c.relkind = 'p' THEN ' PARTITION BY ' || pg_catalog.pg_get_partkeydef(c.oid) END,
        CASE WHEN am.oid IS NOT NULL THEN pg_catalog.format(' USING %I', am.amname) END,
        c.options_sql,
        CASE WHEN ts.oid IS NOT NULL THEN pg_catalog.format(' TABLESPACE %I', ts.spcname) END,
        CASE WHEN srv.oid IS NOT NULL THEN pg_catalog.format(' SERVER %I', srv.srvname) END,
        (SELECT ' OPTIONS (' || pg_catalog.string_agg(pg_catalog.format('%I %L', option_name, option_value), ', ') || ')'
         FROM pg_catalog.pg_options_to_table(f.ftoptions)),
        ';', E'\n' || cols.changes,
        -- Bind the composite type after CREATE. CREATE TABLE ... OF rejects
        -- identity and generated columns that ALTER TABLE ... OF accepts.
        CASE WHEN c.reloftype <> 0 THEN pg_catalog.format(E'\nALTER TABLE %s OF %I.%I;',
                 c.qname, tn.nspname, typ.typname) END,
        CASE WHEN c.needs_attach THEN pg_catalog.format(E'\nALTER TABLE ONLY %s ATTACH PARTITION %s %s;',
                 parents.names, c.qname, pg_catalog.pg_get_expr(c.relpartbound, c.oid)) END
    ) AS ddl
    FROM column_sources c
    LEFT JOIN column_lists cols ON cols.attrelid = c.oid
    LEFT JOIN pg_catalog.pg_type typ ON typ.oid = c.reloftype
    LEFT JOIN pg_catalog.pg_namespace tn ON tn.oid = typ.typnamespace
    LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam
    LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = c.reltablespace
    LEFT JOIN pg_catalog.pg_foreign_table f ON f.ftrelid = c.oid
    LEFT JOIN pg_catalog.pg_foreign_server srv ON srv.oid = f.ftserver
    CROSS JOIN LATERAL (
        SELECT pg_catalog.string_agg(pg_catalog.format('%I.%I', pn.nspname, p.relname), ', ' ORDER BY i.inhseqno) AS names
        FROM pg_catalog.pg_inherits i JOIN pg_catalog.pg_class p ON p.oid = i.inhparent
        JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace WHERE i.inhrelid = c.oid
    ) parents
)

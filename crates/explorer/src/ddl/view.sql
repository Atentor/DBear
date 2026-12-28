definitions AS (
    SELECT c.oid, pg_catalog.concat(
        'CREATE ', CASE WHEN c.relpersistence = 't' THEN 'TEMPORARY ' END, c.kind, ' ', c.qname,
        CASE WHEN am.oid IS NOT NULL THEN pg_catalog.format(' USING %I', am.amname) END,
        c.options_sql,
        CASE WHEN ts.oid IS NOT NULL THEN pg_catalog.format(' TABLESPACE %I', ts.spcname) END,
        E' AS\n', pg_catalog.rtrim(pg_catalog.pg_get_viewdef(c.oid, false), E'; \n\r\t'),
        CASE WHEN c.relkind = 'm' THEN CASE WHEN c.relispopulated THEN E'\nWITH DATA' ELSE E'\nWITH NO DATA' END END, ';',
        E'\n' || cols.changes,
        (SELECT pg_catalog.string_agg(pg_catalog.format(E'\nALTER VIEW %s ALTER COLUMN %I SET DEFAULT %s;',
                    c.qname, a.attname, pg_catalog.pg_get_expr(d.adbin, d.adrelid)), '' ORDER BY a.attnum)
         FROM pg_catalog.pg_attrdef d JOIN pg_catalog.pg_attribute a ON a.attrelid = d.adrelid AND a.attnum = d.adnum
         WHERE d.adrelid = c.oid)
    ) AS ddl
    FROM relations c
    LEFT JOIN column_lists cols ON cols.attrelid = c.oid
    LEFT JOIN pg_catalog.pg_am am ON am.oid = c.relam
    LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = c.reltablespace
    WHERE c.relkind IN ('v','m')
)

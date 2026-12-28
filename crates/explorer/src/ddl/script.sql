-- First define the tables, then their constraints and indexes. Attach indexes
-- from the leaves up before creating any FK that might reference them.
statements(phase, depth, name, ddl) AS (
    SELECT 0, 0, qname, creation FROM sequence_defs WHERE deptype = 'a'
    UNION ALL
    SELECT 10, c.depth, c.qname, d.ddl FROM relations c JOIN definitions d ON d.oid = c.oid
    UNION ALL
    SELECT e.phase, c.depth, c.qname || '.' || e.name,
           CASE WHEN e.phase = 15 THEN e.comment_ddl ELSE e.ddl END
    FROM relations c JOIN extras e ON e.relid = c.oid
    UNION ALL
    SELECT CASE WHEN constraint_oid IS NOT NULL THEN 30 ELSE 31 END, depth, qname, ddl FROM index_defs
    UNION ALL
    SELECT 40, -depth, qname, attach FROM index_defs
    UNION ALL
    SELECT 50, depth, qname, settings FROM index_defs
    UNION ALL
    SELECT 75, c.depth, c.qname, pg_catalog.concat_ws(E'\n',
        CASE c.relreplident WHEN 'f' THEN 'ALTER TABLE ' || c.qname || ' REPLICA IDENTITY FULL;'
                            WHEN 'n' THEN 'ALTER TABLE ' || c.qname || ' REPLICA IDENTITY NOTHING;' END,
        CASE WHEN c.relrowsecurity THEN 'ALTER TABLE ' || c.qname || ' ENABLE ROW LEVEL SECURITY;' END,
        CASE WHEN c.relforcerowsecurity THEN 'ALTER TABLE ' || c.qname || ' FORCE ROW LEVEL SECURITY;' END
    ) FROM relations c WHERE c.relkind IN ('r','p')
    UNION ALL
    SELECT 80, c.depth, c.qname, pg_catalog.concat_ws(E'\n',
        pg_catalog.format('ALTER %s %s OWNER TO %I;', c.kind, c.qname, pg_catalog.pg_get_userbyid(c.relowner)),
        CASE WHEN pg_catalog.obj_description(c.oid,'pg_class') IS NOT NULL THEN
            pg_catalog.format('COMMENT ON %s %s IS %L;', c.kind, c.qname, pg_catalog.obj_description(c.oid,'pg_class')) END
    ) FROM relations c
    UNION ALL
    SELECT 81, 0, qname, metadata FROM sequence_defs
    UNION ALL
    SELECT 90, 0, identity, ddl FROM privileges
    UNION ALL
    SELECT 91, c.depth, c.qname, pg_catalog.string_agg(nullif(a.ddl,''), E'\n' ORDER BY a.attnum)
    FROM column_metadata a JOIN relations c ON c.oid = a.relid GROUP BY c.depth, c.qname
), sections AS (
    SELECT phase, pg_catalog.string_agg(ddl, E'\n' ORDER BY depth, name) AS ddl
    FROM statements WHERE ddl <> '' GROUP BY phase
)
SELECT pg_catalog.string_agg(ddl, E'\n\n' ORDER BY phase) AS "DDL" FROM sections

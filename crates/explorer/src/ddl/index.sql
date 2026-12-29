-- A unique, primary or exclusion constraint creates its backing index.
-- A foreign key can point at that same index but never owns it.
index_tree(oid, depth) AS (
    SELECT root.oid, 0 FROM ($index_roots) root
    UNION ALL
    SELECT h.inhrelid, t.depth + 1 FROM index_tree t
    JOIN pg_catalog.pg_inherits h ON h.inhparent = t.oid
    JOIN pg_catalog.pg_class child ON child.oid = h.inhrelid AND child.relnamespace = ctx.namespace
), indexes AS (
    SELECT t.depth, i.*, c.relname, c.reloptions, ts.spcname,
           pg_catalog.format('%I.%I', n.nspname, c.relname) AS qname,
           pg_catalog.obj_description(c.oid,'pg_class') AS description,
           k.oid AS constraint_oid, k.conname, pg_catalog.obj_description(k.oid,'pg_constraint') AS constraint_comment,
           h.inhparent
    FROM index_tree t
    JOIN pg_catalog.pg_index i ON i.indexrelid = t.oid
    JOIN pg_catalog.pg_class c ON c.oid = t.oid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    LEFT JOIN pg_catalog.pg_tablespace ts ON ts.oid = c.reltablespace
    LEFT JOIN pg_catalog.pg_constraint k ON k.conindid = t.oid AND k.conrelid = i.indrelid AND k.contype IN ('p','u','x')
    LEFT JOIN pg_catalog.pg_inherits h ON h.inhrelid = t.oid
), index_defs AS (
    SELECT i.depth, i.qname, i.indexrelid, i.constraint_oid,
        pg_catalog.concat_ws(E'\n',
            CASE WHEN i.constraint_oid IS NOT NULL THEN
                pg_catalog.format('ALTER TABLE ONLY %s ADD CONSTRAINT %I %s;',
                    i.indrelid::pg_catalog.regclass, i.conname, pg_catalog.pg_get_constraintdef(i.constraint_oid))
            ELSE pg_catalog.pg_get_indexdef(i.indexrelid) || ';' END,
            CASE WHEN i.constraint_oid IS NOT NULL AND NOT i.indisexclusion AND i.reloptions IS NOT NULL THEN
                (SELECT pg_catalog.format('ALTER INDEX %s SET (%s);', i.qname,
                     pg_catalog.string_agg(pg_catalog.format('%I = %L', option_name, option_value), ', ' ORDER BY option_name))
                 FROM pg_catalog.pg_options_to_table(i.reloptions)) END,
            CASE WHEN i.spcname IS NOT NULL THEN
                pg_catalog.format('ALTER INDEX %s SET TABLESPACE %I;', i.qname, i.spcname) END,
            (SELECT pg_catalog.string_agg(pg_catalog.format('ALTER INDEX %s ALTER COLUMN %s SET STATISTICS %s;',
                     i.qname, a.attnum, a.attstattarget), E'\n' ORDER BY a.attnum)
             FROM pg_catalog.pg_attribute a WHERE a.attrelid = i.indexrelid AND a.attstattarget >= 0),
            CASE WHEN i.description IS NOT NULL THEN
                pg_catalog.format('COMMENT ON INDEX %s IS %L;', i.qname, i.description) END,
            CASE WHEN i.constraint_comment IS NOT NULL THEN
                pg_catalog.format('COMMENT ON CONSTRAINT %I ON %s IS %L;',
                    i.conname, i.indrelid::pg_catalog.regclass, i.constraint_comment) END
        ) AS ddl,
        CASE WHEN EXISTS (SELECT FROM pg_catalog.pg_class parent WHERE parent.oid = i.inhparent AND parent.relnamespace = ctx.namespace) THEN
            pg_catalog.format('ALTER INDEX %s ATTACH PARTITION %s;', i.inhparent::pg_catalog.regclass, i.qname) END AS attach,
        pg_catalog.concat_ws(E'\n',
            CASE WHEN i.indisclustered THEN
                pg_catalog.format('ALTER TABLE %s CLUSTER ON %I;', i.indrelid::pg_catalog.regclass, i.relname) END,
            CASE WHEN i.indisreplident THEN
                pg_catalog.format('ALTER TABLE %s REPLICA IDENTITY USING INDEX %I;', i.indrelid::pg_catalog.regclass, i.relname) END
        ) AS settings
    FROM indexes i
)

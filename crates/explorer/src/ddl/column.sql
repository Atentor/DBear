SELECT pg_catalog.concat_ws(E'\n',
           CASE WHEN s.deptype = 'a' THEN s.creation END,
           pg_catalog.format('ALTER %s %s ADD COLUMN %s;', c.kind, c.qname, a.definition),
           nullif(a.alterations, ''),
           (SELECT e.comment_ddl FROM extras e WHERE e.relid = c.oid AND e.phase = 15 AND e.attnum = a.attnum),
           nullif(s.metadata, ''), p.ddl, nullif(m.ddl, '')
       ) AS "DDL"
FROM relations c
JOIN column_defs a ON a.attrelid = c.oid
JOIN column_metadata m ON m.relid = c.oid AND m.attnum = a.attnum
LEFT JOIN sequence_defs s ON s.parent_oid = c.oid AND s.attnum = a.attnum
LEFT JOIN privileges p ON p.identity = s.qname AND p.kind = 'SEQUENCE'
WHERE c.depth = 0 AND a.attname = $name

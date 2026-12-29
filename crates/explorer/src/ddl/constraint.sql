-- A foreign key referencing a partitioned table can also have child
-- constraints on the referencing table. Follow the actual catalog edge.
WITH RECURSIVE lineage AS (
    SELECT k.* FROM pg_catalog.pg_constraint k WHERE $constraint_filter
    UNION ALL
    SELECT p.* FROM lineage k
    LEFT JOIN pg_catalog.pg_inherits h ON h.inhrelid = k.conrelid AND k.conparentid = 0
    JOIN pg_catalog.pg_constraint p ON p.oid = k.conparentid
        OR (p.conrelid = h.inhparent AND p.contype = k.contype AND p.conname = k.conname)
    WHERE k.conparentid <> 0 OR NOT k.conislocal
)
SELECT oid FROM lineage WHERE connamespace = original.namespace AND conislocal AND conparentid = 0 ORDER BY oid LIMIT 1

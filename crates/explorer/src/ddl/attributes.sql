-- PARTITION OF copies column order and inherited NOT NULL constraints. If a
-- partition in this tree differs, create it separately before attaching it.
column_sources AS (
    SELECT c.*, c.relispartition AND c.depth > 0 AND EXISTS (
        SELECT FROM pg_catalog.pg_inherits i
        JOIN pg_catalog.pg_attribute a ON a.attrelid = i.inhrelid AND a.attnum > 0 AND NOT a.attisdropped
        JOIN pg_catalog.pg_attribute pa ON pa.attrelid = i.inhparent AND pa.attname = a.attname
        LEFT JOIN pg_catalog.pg_constraint nn ON nn.conrelid = a.attrelid AND nn.contype = 'n' AND nn.conkey[1] = a.attnum
        LEFT JOIN pg_catalog.pg_constraint pn ON pn.conrelid = pa.attrelid AND pn.contype = 'n' AND pn.conkey[1] = pa.attnum
        WHERE i.inhrelid = c.oid AND (a.attnum <> pa.attnum
           OR (NOT nn.conislocal AND (NOT nn.convalidated OR nn.conname <> pn.conname)))
    ) AS needs_attach
    FROM relations c WHERE c.relkind IN ('r','p','f','m')
),
table_columns AS (
    SELECT a.attrelid, a.attnum, a.attname, a.attislocal OR c.needs_attach AS attislocal,
           a.attidentity, a.attgenerated, a.attstattarget, c.relispartition AND NOT c.needs_attach AS relispartition,
           pg_catalog.format('ALTER %s %s%s ALTER COLUMN %I', c.kind,
               CASE WHEN c.relkind <> 'm' THEN 'ONLY ' END, c.qname, a.attname) AS alter_col,
           pg_catalog.format('%I %s%s', a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod),
               pg_catalog.repeat('[]', a.attndims - 1)) AS name_type,
           (SELECT ' OPTIONS (' || pg_catalog.string_agg(pg_catalog.format('%I %L', option_name, option_value), ', ') || ')'
            FROM pg_catalog.pg_options_to_table(a.attfdwoptions)) AS fdw,
           CASE WHEN a.attcollation <> t.typcollation
                THEN pg_catalog.format(' COLLATE %I.%I', cn.nspname, coll.collname) END AS collate_sql,
           CASE WHEN seq.oid IS NOT NULL THEN pg_catalog.format(
                    ' GENERATED %s AS IDENTITY (SEQUENCE NAME %s%s %s)',
                    CASE a.attidentity WHEN 'a' THEN 'ALWAYS' ELSE 'BY DEFAULT' END, seq.qname,
                    CASE WHEN seq.persistence <> c.relpersistence
                         THEN CASE seq.persistence WHEN 'u' THEN ' UNLOGGED' ELSE ' LOGGED' END END, seq.options)
                WHEN a.attgenerated <> '' THEN pg_catalog.format(' GENERATED ALWAYS AS (%s) %s',
                    pg_catalog.pg_get_expr(d.adbin, d.adrelid),
                    CASE a.attgenerated WHEN 'v' THEN 'VIRTUAL' ELSE 'STORED' END)
                WHEN d.oid IS NOT NULL THEN ' DEFAULT ' || pg_catalog.pg_get_expr(d.adbin, d.adrelid)
                WHEN parent.expr IS NOT NULL THEN ' DEFAULT NULL' END AS value_sql,
           pg_catalog.pg_get_expr(d.adbin, d.adrelid) AS expr, parent.expr AS inherited_expr,
           -- PostgreSQL 18 stores NOT NULL names in pg_constraint. Older
           -- servers only expose pg_attribute.attnotnull.
           CASE WHEN a.attnotnull AND coalesce(nn.convalidated, true) THEN pg_catalog.concat(
                    CASE WHEN nn.oid IS NOT NULL THEN pg_catalog.format(' CONSTRAINT %I', nn.conname) END,
                    ' NOT NULL', CASE WHEN nn.connoinherit THEN ' NO INHERIT' END) END AS not_null,
           coalesce(nn.conislocal OR nn.conname <> parent.nn_name, NOT coalesce(parent.required, false)) AS local_nn,
           CASE WHEN nn.convalidated THEN pg_catalog.format('CONSTRAINT %I %s', nn.conname,
                    pg_catalog.pg_get_constraintdef(nn.oid))
                WHEN nn.oid IS NOT NULL AND (nn.conislocal OR c.needs_attach) THEN
                    pg_catalog.format('ALTER %s %s ADD CONSTRAINT %I %s;',
                        c.kind, c.qname, nn.conname, pg_catalog.pg_get_constraintdef(nn.oid)) END AS nn_sql,
           CASE WHEN a.attstorage <> coalesce(parent.storage, t.typstorage)
                THEN CASE a.attstorage WHEN 'p' THEN 'PLAIN' WHEN 'e' THEN 'EXTERNAL'
                          WHEN 'm' THEN 'MAIN' WHEN 'x' THEN 'EXTENDED' END END AS storage,
           CASE WHEN a.attcompression <> coalesce(parent.compression, '')
                THEN CASE a.attcompression WHEN 'p' THEN 'pglz' WHEN 'l' THEN 'lz4' ELSE 'DEFAULT' END END AS compression,
           (SELECT pg_catalog.string_agg(pg_catalog.format('%I = %L', option_name, option_value), ', ')
            FROM pg_catalog.pg_options_to_table(a.attoptions)
            WHERE option_name IN ('n_distinct','n_distinct_inherited')) AS column_options
    FROM column_sources c
    JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
    JOIN pg_catalog.pg_type t ON t.oid = a.atttypid
    LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
    LEFT JOIN pg_catalog.pg_collation coll ON coll.oid = a.attcollation
    LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid = coll.collnamespace
    LEFT JOIN pg_catalog.pg_constraint nn ON nn.conrelid = a.attrelid AND nn.contype = 'n' AND nn.conkey[1] = a.attnum
    LEFT JOIN sequences seq ON seq.parent_oid = a.attrelid AND seq.attnum = a.attnum AND seq.deptype = 'i'
    LEFT JOIN LATERAL (
        SELECT pa.attstorage AS storage, pa.attcompression AS compression,
               pa.attnotnull AS required, pn.conname AS nn_name, pg_catalog.pg_get_expr(pd.adbin, pd.adrelid) AS expr
        FROM pg_catalog.pg_inherits i
        JOIN pg_catalog.pg_attribute pa ON pa.attrelid = i.inhparent AND pa.attname = a.attname AND NOT pa.attisdropped
        LEFT JOIN pg_catalog.pg_attrdef pd ON pd.adrelid = pa.attrelid AND pd.adnum = pa.attnum
        LEFT JOIN pg_catalog.pg_constraint pn ON pn.conrelid = pa.attrelid AND pn.contype = 'n' AND pn.conkey[1] = pa.attnum
        WHERE a.attinhcount > 0 AND NOT c.needs_attach AND i.inhrelid = a.attrelid
        ORDER BY pd.oid IS NULL, i.inhseqno LIMIT 1
    ) parent ON true
),
column_defs AS (
    SELECT attrelid, attnum, attname,
           pg_catalog.concat(name_type, fdw, collate_sql, value_sql, not_null) AS definition,
           CASE WHEN relispartition THEN
                    CASE WHEN expr IS DISTINCT FROM inherited_expr OR (local_nn AND not_null IS NOT NULL)
                         THEN pg_catalog.concat(pg_catalog.quote_ident(attname), ' WITH OPTIONS',
                              CASE WHEN expr IS DISTINCT FROM inherited_expr THEN value_sql END,
                              CASE WHEN local_nn THEN not_null END) END
                WHEN attislocal THEN pg_catalog.concat(name_type, fdw, collate_sql, value_sql,
                    CASE WHEN local_nn THEN not_null END)
                WHEN local_nn AND not_null IS NOT NULL THEN nn_sql END AS table_entry,
           pg_catalog.concat_ws(E'\n',
               CASE WHEN not_null IS NULL THEN nn_sql
                    WHEN NOT attislocal AND NOT relispartition AND local_nn AND nn_sql IS NULL
                         THEN alter_col || ' SET NOT NULL;' END,
               CASE WHEN NOT attislocal AND NOT relispartition THEN
                    CASE WHEN attidentity <> '' THEN alter_col || ' ADD' || value_sql || ';'
                         WHEN expr IS DISTINCT FROM inherited_expr THEN alter_col ||
                              CASE WHEN attgenerated <> '' THEN ' SET EXPRESSION AS (' || expr || ');'
                                   WHEN expr IS NULL THEN ' DROP DEFAULT;'
                                   ELSE ' SET DEFAULT ' || expr || ';' END END END,
               CASE WHEN NOT attislocal OR relispartition THEN alter_col || fdw || ';' END,
               alter_col || ' SET STORAGE ' || storage || ';',
               alter_col || ' SET COMPRESSION ' || compression || ';',
               CASE WHEN attstattarget >= 0 THEN alter_col || ' SET STATISTICS ' || attstattarget || ';' END,
               alter_col || ' SET (' || column_options || ');'
           ) AS alterations
    FROM table_columns
),
column_lists AS (
    SELECT attrelid, pg_catalog.string_agg('    ' || table_entry, E',\n' ORDER BY attnum) AS fields,
           pg_catalog.string_agg(nullif(alterations, ''), E'\n' ORDER BY attnum) AS changes
    FROM column_defs GROUP BY attrelid
)

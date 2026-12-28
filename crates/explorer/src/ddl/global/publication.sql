SELECT pg_catalog.concat_ws(E'\n',
    pg_catalog.format('CREATE PUBLICATION %I%s WITH (publish = %L, publish_via_partition_root = %s%s);',
        p.pubname, CASE WHEN p.puballtables THEN ' FOR ALL TABLES' END,
        pg_catalog.concat_ws(', ', CASE WHEN p.pubinsert THEN 'insert' END,
            CASE WHEN p.pubupdate THEN 'update' END, CASE WHEN p.pubdelete THEN 'delete' END,
            CASE WHEN p.pubtruncate THEN 'truncate' END),
        p.pubviaroot::text, CASE WHEN pg_catalog.to_jsonb(p)->>'pubgencols' = 's'
                                THEN ', publish_generated_columns = stored' END),
    (SELECT pg_catalog.string_agg(pg_catalog.format(
        'ALTER PUBLICATION %I ADD TABLE ONLY %I.%I%s%s;', p.pubname, n.nspname, t.relname,
        (SELECT ' (' || pg_catalog.string_agg(pg_catalog.quote_ident(a.attname), ', ' ORDER BY col.pos) || ')'
         FROM pg_catalog.unnest(r.prattrs) WITH ORDINALITY col(attnum, pos)
         JOIN pg_catalog.pg_attribute a ON a.attrelid = r.prrelid AND a.attnum = col.attnum),
        ' WHERE (' || pg_catalog.pg_get_expr(r.prqual, r.prrelid) || ')'
    ), E'\n' ORDER BY n.nspname, t.relname)
     FROM pg_catalog.pg_publication_rel r
     JOIN pg_catalog.pg_class t ON t.oid = r.prrelid
     JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
     WHERE r.prpubid = p.oid),
    (SELECT pg_catalog.string_agg(pg_catalog.format(
        'ALTER PUBLICATION %I ADD TABLES IN SCHEMA %I;', p.pubname, n.nspname
    ), E'\n' ORDER BY n.nspname)
     FROM pg_catalog.pg_publication_namespace s
     JOIN pg_catalog.pg_namespace n ON n.oid = s.pnnspid
     WHERE s.pnpubid = p.oid),
    pg_catalog.format('ALTER PUBLICATION %I OWNER TO %I;', p.pubname,
                      pg_catalog.pg_get_userbyid(p.pubowner)),
    CASE WHEN pg_catalog.obj_description(p.oid, 'pg_publication') IS NOT NULL THEN
        pg_catalog.format('COMMENT ON PUBLICATION %I IS %L;', p.pubname,
                          pg_catalog.obj_description(p.oid, 'pg_publication')) END
) AS "DDL"
FROM pg_catalog.pg_publication p
WHERE p.pubname = $name;

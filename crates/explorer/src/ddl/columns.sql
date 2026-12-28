column_metadata AS (
    SELECT c.oid AS relid, a.attname, a.attnum,
           pg_catalog.concat_ws(E'\n',
               CASE WHEN pg_catalog.col_description(c.oid,a.attnum) IS NOT NULL THEN
                   pg_catalog.format('COMMENT ON COLUMN %s.%I IS %L;', c.qname, a.attname,
                        pg_catalog.col_description(c.oid,a.attnum)) END,
               (SELECT pg_catalog.string_agg(pg_catalog.format('GRANT %s (%I) ON TABLE %s TO %s%s;',
                           p.privilege_type, a.attname, c.qname,
                           CASE WHEN p.grantee = 0 THEN 'PUBLIC'
                                ELSE pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(p.grantee)) END,
                           CASE WHEN p.is_grantable THEN ' WITH GRANT OPTION' END),
                           E'\n' ORDER BY p.grantee, p.privilege_type, p.is_grantable)
                FROM pg_catalog.aclexplode(a.attacl) p)
           ) AS ddl
    FROM relations c JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid
    WHERE a.attnum > 0 AND NOT a.attisdropped
)

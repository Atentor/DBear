objects AS (
    SELECT pg_catalog.concat_ws(E'\n',
        pg_catalog.format('CREATE TABLESPACE %I OWNER %I LOCATION %L%s;',
            t.spcname, pg_catalog.pg_get_userbyid(t.spcowner),
            pg_catalog.pg_tablespace_location(t.oid),
            (SELECT ' WITH (' || pg_catalog.string_agg(
                pg_catalog.format('%I = %L', option_name, option_value), ', ' ORDER BY option_name) || ')'
             FROM pg_catalog.pg_options_to_table(t.spcoptions))),
        CASE WHEN pg_catalog.shobj_description(t.oid, 'pg_tablespace') IS NOT NULL THEN
            pg_catalog.format('COMMENT ON TABLESPACE %I IS %L;', t.spcname,
                              pg_catalog.shobj_description(t.oid, 'pg_tablespace')) END
    ) AS ddl, 'TABLESPACE' AS kind, pg_catalog.quote_ident(t.spcname) AS identity,
       t.spcowner AS owner_id, t.spcacl AS acl, 't'::pg_catalog."char" AS acl_type, 0::oid AS namespace_id
    FROM pg_catalog.pg_tablespace t
    WHERE t.spcname = $name
)

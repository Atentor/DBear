SELECT pg_catalog.concat_ws(E'\n',
    -- CREATE EXTENSION assigns ownership to the installing role.
    pg_catalog.format('-- Execute como %s para preservar o proprietário.',
                      pg_catalog.regexp_replace(pg_catalog.quote_ident(
                          pg_catalog.pg_get_userbyid(e.extowner)), E'[\r\n]', ' ', 'g')),
    pg_catalog.format('CREATE EXTENSION %I WITH SCHEMA %I VERSION %L;',
                      e.extname, n.nspname, e.extversion),
    pg_catalog.format('COMMENT ON EXTENSION %I IS %L;', e.extname,
                      pg_catalog.obj_description(e.oid, 'pg_extension'))
) AS "DDL"
FROM pg_catalog.pg_extension e
JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
WHERE e.extname || ' · ' || e.extversion = $name;

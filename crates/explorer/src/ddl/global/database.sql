objects AS (
    SELECT pg_catalog.concat_ws(E'\n',
        CASE WHEN EXISTS (SELECT FROM settings WHERE setdatabase = d.oid AND ddl IS NULL)
             THEN '-- Parâmetros personalizados ou potencialmente privados foram omitidos.' END,
        pg_catalog.concat(
            pg_catalog.format('CREATE DATABASE %I WITH OWNER %I TEMPLATE template0',
                              d.datname, pg_catalog.pg_get_userbyid(d.datdba)),
            pg_catalog.format(E'\n    ENCODING %L LC_COLLATE %L LC_CTYPE %L',
                              pg_catalog.pg_encoding_to_char(d.encoding), d.datcollate, d.datctype),
            CASE d.datlocprovider
                WHEN 'b' THEN pg_catalog.format(' LOCALE_PROVIDER builtin BUILTIN_LOCALE %L',
                                               pg_catalog.to_jsonb(d)->>'datlocale')
                WHEN 'i' THEN pg_catalog.format(' LOCALE_PROVIDER icu ICU_LOCALE %L%s',
                    coalesce(pg_catalog.to_jsonb(d)->>'datlocale', pg_catalog.to_jsonb(d)->>'daticulocale'),
                    CASE WHEN pg_catalog.to_jsonb(d)->>'daticurules' IS NOT NULL THEN
                         pg_catalog.format(' ICU_RULES %L', pg_catalog.to_jsonb(d)->>'daticurules') END)
                ELSE ' LOCALE_PROVIDER libc' END,
            pg_catalog.format(E'\n    TABLESPACE %I ALLOW_CONNECTIONS %s CONNECTION LIMIT %s IS_TEMPLATE %s;',
                              t.spcname, d.datallowconn::text, d.datconnlimit, d.datistemplate::text)),
        CASE WHEN pg_catalog.shobj_description(d.oid, 'pg_database') IS NOT NULL THEN
            pg_catalog.format('COMMENT ON DATABASE %I IS %L;', d.datname,
                              pg_catalog.shobj_description(d.oid, 'pg_database')) END,
        (SELECT pg_catalog.string_agg(ddl, E'\n' ORDER BY setrole, option_name)
         FROM settings WHERE setdatabase = d.oid)
    ) AS ddl, 'DATABASE' AS kind, pg_catalog.quote_ident(d.datname) AS identity,
       d.datdba AS owner_id, d.datacl AS acl, 'd'::pg_catalog."char" AS acl_type, 0::oid AS namespace_id
    FROM pg_catalog.pg_database d
    JOIN pg_catalog.pg_tablespace t ON t.oid = d.dattablespace
    WHERE d.datname = $name
)

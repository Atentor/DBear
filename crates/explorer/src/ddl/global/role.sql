SELECT pg_catalog.concat_ws(E'\n',
    CASE WHEN r.rolcanlogin THEN '-- Configure a senha separadamente se o login exigir uma.' END,
    CASE WHEN EXISTS (SELECT FROM settings WHERE setrole = r.oid AND ddl IS NULL)
         THEN '-- Parâmetros personalizados ou potencialmente privados foram omitidos.' END,
    pg_catalog.format('CREATE ROLE %I WITH %s %s %s %s %s %s %s CONNECTION LIMIT %s%s;',
        r.rolname, CASE WHEN r.rolsuper THEN 'SUPERUSER' ELSE 'NOSUPERUSER' END,
        CASE WHEN r.rolinherit THEN 'INHERIT' ELSE 'NOINHERIT' END,
        CASE WHEN r.rolcreaterole THEN 'CREATEROLE' ELSE 'NOCREATEROLE' END,
        CASE WHEN r.rolcreatedb THEN 'CREATEDB' ELSE 'NOCREATEDB' END,
        CASE WHEN r.rolcanlogin THEN 'LOGIN' ELSE 'NOLOGIN' END,
        CASE WHEN r.rolreplication THEN 'REPLICATION' ELSE 'NOREPLICATION' END,
        CASE WHEN r.rolbypassrls THEN 'BYPASSRLS' ELSE 'NOBYPASSRLS' END,
        r.rolconnlimit,
        -- PostgreSQL's JSON timestamp output is independent of the session's DateStyle.
        CASE WHEN r.rolvaliduntil IS NOT NULL THEN
            pg_catalog.format(' VALID UNTIL %L', pg_catalog.to_jsonb(r.rolvaliduntil) #>> '{}') END),
    CASE WHEN pg_catalog.shobj_description(r.oid, 'pg_authid') IS NOT NULL THEN
        pg_catalog.format('COMMENT ON ROLE %I IS %L;', r.rolname,
                          pg_catalog.shobj_description(r.oid, 'pg_authid')) END,
    (SELECT pg_catalog.string_agg(ddl, E'\n' ORDER BY setdatabase, option_name)
     FROM settings WHERE setrole = r.oid),
    (SELECT pg_catalog.string_agg(pg_catalog.format('GRANT %I TO %I%s;',
        pg_catalog.pg_get_userbyid(m.roleid), pg_catalog.pg_get_userbyid(m.member),
        CASE WHEN pg_catalog.to_jsonb(m) ? 'inherit_option' THEN
            pg_catalog.format(' WITH ADMIN %s, INHERIT %s, SET %s GRANTED BY %I',
                m.admin_option::text, pg_catalog.to_jsonb(m)->>'inherit_option',
                pg_catalog.to_jsonb(m)->>'set_option', pg_catalog.pg_get_userbyid(m.grantor))
            WHEN m.admin_option THEN ' WITH ADMIN OPTION' END
    ), E'\n' ORDER BY m.admin_option DESC, m.roleid, m.member, m.grantor)
     FROM pg_catalog.pg_auth_members m WHERE r.oid IN (m.member, m.roleid))
) AS "DDL"
FROM pg_catalog.pg_roles r
WHERE r.rolname = $name;

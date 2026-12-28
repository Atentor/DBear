objects AS (
    SELECT pg_catalog.concat_ws(E'\n',
        pg_catalog.format('CREATE SCHEMA %I AUTHORIZATION %I;',
                          n.nspname, pg_catalog.pg_get_userbyid(n.nspowner)),
        CASE WHEN pg_catalog.obj_description(n.oid, 'pg_namespace') IS NOT NULL THEN
            pg_catalog.format('COMMENT ON SCHEMA %I IS %L;', n.nspname,
                              pg_catalog.obj_description(n.oid, 'pg_namespace')) END,
        (SELECT pg_catalog.string_agg(pg_catalog.format(
            'ALTER DEFAULT PRIVILEGES FOR ROLE %I IN SCHEMA %I GRANT %s ON %s TO %s%s;',
            pg_catalog.pg_get_userbyid(d.defaclrole), n.nspname, p.privilege_type,
            CASE d.defaclobjtype WHEN 'r' THEN 'TABLES' WHEN 'S' THEN 'SEQUENCES'
                 WHEN 'f' THEN 'FUNCTIONS' WHEN 'T' THEN 'TYPES' END,
            CASE WHEN p.grantee = 0 THEN 'PUBLIC'
                 ELSE pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(p.grantee)) END,
            CASE WHEN p.is_grantable THEN ' WITH GRANT OPTION' END
        ), E'\n' ORDER BY d.defaclrole, d.defaclobjtype, p.grantee, p.privilege_type)
         FROM pg_catalog.pg_default_acl d
         CROSS JOIN LATERAL pg_catalog.aclexplode(d.defaclacl) p
         WHERE d.defaclnamespace = n.oid)
    ) AS ddl, 'SCHEMA' AS kind, pg_catalog.quote_ident(n.nspname) AS identity,
       n.nspowner AS owner_id, n.nspacl AS acl, 'n'::pg_catalog."char" AS acl_type, 0::oid AS namespace_id
    FROM pg_catalog.pg_namespace n
    WHERE n.nspname = $name
)

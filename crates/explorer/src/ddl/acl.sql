-- Compare against PostgreSQL's built-in privileges. A NULL ACL means the
-- defaults, whereas an empty ACL revokes even the owner's ordinary rights.
privileges AS (
    SELECT o.kind, o.identity, p.ddl
    FROM objects o
    CROSS JOIN LATERAL (
        WITH defaults AS (
            SELECT grantee, privilege_type, is_grantable
            FROM pg_catalog.aclexplode(pg_catalog.acldefault(o.acl_type, o.owner_id))
        ), custom AS (
            -- CREATE can also grant rights from ALTER DEFAULT PRIVILEGES.
            -- Revoke those explicitly when the source object revoked them.
            SELECT d.defaclnamespace, d.defaclacl
            FROM pg_catalog.pg_default_acl d
            WHERE d.defaclrole IN (o.owner_id, (SELECT oid FROM pg_catalog.pg_roles WHERE rolname = current_user))
              AND d.defaclnamespace IN (0, o.namespace_id)
              AND d.defaclobjtype = CASE o.acl_type WHEN 's' THEN 'S' ELSE o.acl_type END
              AND o.acl_type IN ('s','r','T','f','n')
        ), possible AS (
            TABLE defaults
            UNION
            SELECT p.grantee, p.privilege_type, p.is_grantable
            FROM custom d CROSS JOIN LATERAL pg_catalog.aclexplode(d.defaclacl) p
        ), actual AS (
            SELECT grantee, privilege_type, pg_catalog.bool_or(is_grantable) AS is_grantable
            FROM pg_catalog.aclexplode(coalesce(o.acl, pg_catalog.acldefault(o.acl_type, o.owner_id)))
            GROUP BY grantee, privilege_type
        ), changes AS (
            SELECT false AS granting, * FROM (TABLE possible EXCEPT TABLE actual) removed
            UNION ALL
            SELECT true, * FROM actual a WHERE NOT EXISTS (SELECT FROM defaults d WHERE d = a)
                OR EXISTS (SELECT FROM custom WHERE defaclnamespace = 0)
                OR EXISTS (SELECT FROM possible p WHERE p.grantee = a.grantee
                           AND p.privilege_type = a.privilege_type AND p.is_grantable <> a.is_grantable)
        ), grouped AS (
            SELECT granting, grantee, is_grantable,
                   pg_catalog.string_agg(privilege_type, ', ' ORDER BY privilege_type) AS rights,
                   CASE WHEN grantee = 0 THEN 'PUBLIC'
                        ELSE pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(grantee)) END AS role
            FROM changes GROUP BY granting, grantee, is_grantable
        )
        SELECT pg_catalog.string_agg(pg_catalog.format('%s %s ON %s %s %s %s%s;',
                   CASE WHEN granting THEN 'GRANT' ELSE 'REVOKE' END, rights, o.kind, o.identity,
                   CASE WHEN granting THEN 'TO' ELSE 'FROM' END, role,
                   CASE WHEN granting AND is_grantable THEN ' WITH GRANT OPTION' END),
                   E'\n' ORDER BY granting, role, is_grantable) AS ddl
        FROM grouped
    ) p
    WHERE p.ddl IS NOT NULL
)

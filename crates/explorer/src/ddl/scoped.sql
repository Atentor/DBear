SELECT "DDL" FROM (
    -- Qualify references in pg_get_* even if the referenced object is visible
    -- on the editor's search_path. Save and restore inside one statement, also
    -- for a missing OID. An error rolls back the transaction-local change.
    WITH original AS MATERIALIZED (
        SELECT pg_catalog.current_setting('search_path') AS path,
               (SELECT oid FROM pg_catalog.pg_namespace WHERE nspname = $schema) AS namespace
    ), scope AS MATERIALIZED (
        SELECT path, namespace, $target AS object_oid, pg_catalog.set_config('search_path','pg_catalog',true)
        FROM original
    ), definition AS MATERIALIZED (
        SELECT ctx.path, q."DDL" FROM scope ctx LEFT JOIN LATERAL (
$body
        ) q ON true
    ), restored AS MATERIALIZED (
        SELECT "DDL", pg_catalog.set_config('search_path',path,true) FROM definition
    )
    SELECT "DDL" FROM restored WHERE "DDL" IS NOT NULL
) result;

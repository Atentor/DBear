objects AS (
    SELECT pg_catalog.concat_ws(E'\n',
        CASE WHEN opts.omitted
             THEN '-- Antes de executar, informe as opções omitidas por privacidade.' END,
        pg_catalog.format('CREATE SERVER %I%s%s FOREIGN DATA WRAPPER %I%s;', s.srvname,
            CASE WHEN s.srvtype IS NOT NULL THEN pg_catalog.format(' TYPE %L', s.srvtype) END,
            CASE WHEN s.srvversion IS NOT NULL THEN pg_catalog.format(' VERSION %L', s.srvversion) END,
            f.fdwname, ' OPTIONS (' || opts.ddl || ')'),
        pg_catalog.format('ALTER SERVER %I OWNER TO %I;', s.srvname,
                          pg_catalog.pg_get_userbyid(s.srvowner)),
        CASE WHEN pg_catalog.obj_description(s.oid, 'pg_foreign_server') IS NOT NULL THEN
            pg_catalog.format('COMMENT ON SERVER %I IS %L;', s.srvname,
                              pg_catalog.obj_description(s.oid, 'pg_foreign_server')) END
    ) AS ddl, 'FOREIGN SERVER' AS kind, pg_catalog.quote_ident(s.srvname) AS identity,
       s.srvowner AS owner_id, s.srvacl AS acl, 'S'::pg_catalog."char" AS acl_type, 0::oid AS namespace_id
    FROM pg_catalog.pg_foreign_server s
    JOIN pg_catalog.pg_foreign_data_wrapper f ON f.oid = s.srvfdw
    CROSS JOIN LATERAL (
        SELECT pg_catalog.string_agg(option_ddl, ', ' ORDER BY option_name) AS ddl,
               pg_catalog.count(*) <> pg_catalog.count(option_ddl) AS omitted
        FROM (
            -- Never copy arbitrary FDW options or libpq URIs / key-value strings.
            -- file_fdw takes no server options. User mappings are separate objects.
            SELECT option_name, CASE WHEN f.fdwname = 'postgres_fdw' AND (
                (option_name = 'dbname' AND option_value !~ '[/=@[:cntrl:]]')
                OR (option_name IN ('host', 'hostaddr') AND option_value ~ '^[[:alnum:]_.:,-]+$')
                OR (option_name IN (
                    'port', 'connect_timeout', 'keepalives', 'keepalives_idle', 'keepalives_interval',
                    'keepalives_count', 'tcp_user_timeout', 'sslmode', 'sslcompression', 'sslsni',
                    'sslnegotiation', 'sslcertmode', 'gssencmode', 'channel_binding', 'target_session_attrs',
                    'load_balance_hosts', 'use_remote_estimate', 'fdw_startup_cost', 'fdw_tuple_cost',
                    'updatable', 'truncatable', 'fetch_size', 'batch_size', 'async_capable',
                    'parallel_commit', 'parallel_abort', 'keep_connections'
                ) AND option_value ~ '^[[:alnum:]_.,+-]+$')
            ) THEN pg_catalog.format('%I %L', option_name, option_value) END AS option_ddl
            FROM pg_catalog.pg_options_to_table(s.srvoptions)
        ) options
    ) opts
    WHERE s.srvname = $name
)

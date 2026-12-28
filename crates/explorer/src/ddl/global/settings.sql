-- Only export typed built-in settings and known non-secret string parameters.
-- Extension and application settings can contain credentials.
settings AS (
    SELECT s.setdatabase, s.setrole, o.option_name,
        CASE WHEN pg_catalog.strpos(g.name, '.') = 0 AND g.context IN ('user', 'superuser')
             AND (g.vartype <> 'string' OR g.name IN (
                 'search_path', 'temp_tablespaces', 'TimeZone', 'DateStyle', 'client_encoding',
                 'lc_messages', 'lc_monetary', 'lc_numeric', 'lc_time', 'timezone_abbreviations',
                 'default_table_access_method', 'default_tablespace', 'default_text_search_config',
                 'createrole_self_grant', 'restrict_nonsystem_relation_kind'
             ))
        THEN pg_catalog.format('ALTER %s SET %I TO %s;',
            CASE WHEN s.setrole = 0 THEN pg_catalog.format('DATABASE %I', d.datname)
                 ELSE pg_catalog.format('ROLE %I%s', pg_catalog.pg_get_userbyid(s.setrole),
                     CASE WHEN s.setdatabase <> 0 THEN pg_catalog.format(' IN DATABASE %I', d.datname) END) END,
            g.name,
            -- A single quoted list would be interpreted as one schema or tablespace.
            CASE WHEN g.name IN ('search_path', 'temp_tablespaces') AND o.option_value <> '' THEN
                (SELECT pg_catalog.string_agg(pg_catalog.quote_literal(
                    coalesce(pg_catalog.replace(part[1], '""', '"'), part[2])), ', ' ORDER BY pos)
                 FROM pg_catalog.regexp_matches(o.option_value, '"((?:[^"]|"")*)"|([^",[:space:]]+)', 'g')
                      WITH ORDINALITY AS parts(part, pos))
                 ELSE pg_catalog.quote_literal(o.option_value) END)
        END AS ddl
    FROM pg_catalog.pg_db_role_setting s
    LEFT JOIN pg_catalog.pg_database d ON d.oid = s.setdatabase
    CROSS JOIN LATERAL pg_catalog.pg_options_to_table(s.setconfig) o
    LEFT JOIN pg_catalog.pg_settings g ON g.name = o.option_name
)

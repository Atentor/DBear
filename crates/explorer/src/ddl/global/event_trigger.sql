SELECT pg_catalog.concat_ws(E'\n',
    pg_catalog.format('CREATE EVENT TRIGGER %I ON %I%s EXECUTE FUNCTION %I.%I();',
        t.evtname, t.evtevent,
        (SELECT ' WHEN TAG IN (' || pg_catalog.string_agg(pg_catalog.quote_literal(tag), ', ' ORDER BY pos) || ')'
         FROM pg_catalog.unnest(t.evttags) WITH ORDINALITY AS tags(tag, pos)),
        n.nspname, p.proname),
    CASE WHEN t.evtenabled <> 'O' THEN
        pg_catalog.format('ALTER EVENT TRIGGER %I %s;', t.evtname,
            CASE t.evtenabled WHEN 'D' THEN 'DISABLE' WHEN 'R' THEN 'ENABLE REPLICA'
                 WHEN 'A' THEN 'ENABLE ALWAYS' END) END,
    pg_catalog.format('ALTER EVENT TRIGGER %I OWNER TO %I;', t.evtname,
                      pg_catalog.pg_get_userbyid(t.evtowner)),
    CASE WHEN pg_catalog.obj_description(t.oid, 'pg_event_trigger') IS NOT NULL THEN
        pg_catalog.format('COMMENT ON EVENT TRIGGER %I IS %L;', t.evtname,
                          pg_catalog.obj_description(t.oid, 'pg_event_trigger')) END
) AS "DDL"
FROM pg_catalog.pg_event_trigger t
JOIN pg_catalog.pg_proc p ON p.oid = t.evtfoid
JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
WHERE t.evtname = $name;

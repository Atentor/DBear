-- These definitions also serve the individual items in the explorer.
extras AS (
    SELECT c.oid AS relid, k.conname AS name, 'CONSTRAINT' AS kind,
           CASE k.contype WHEN 'f' THEN 60 WHEN 'n' THEN 15 ELSE 20 END AS phase,
           pg_catalog.concat_ws(E'\n',
               CASE WHEN k.conislocal AND k.conparentid = 0 THEN
                   pg_catalog.format('ALTER %s %s ADD CONSTRAINT %I %s;',
                        c.kind, c.qname, k.conname, pg_catalog.pg_get_constraintdef(k.oid)) END,
               CASE WHEN pg_catalog.obj_description(k.oid, 'pg_constraint') IS NOT NULL THEN
                   pg_catalog.format('COMMENT ON CONSTRAINT %I ON %s IS %L;', k.conname, c.qname,
                        pg_catalog.obj_description(k.oid, 'pg_constraint')) END
           ) AS ddl,
           CASE WHEN pg_catalog.obj_description(k.oid, 'pg_constraint') IS NOT NULL THEN
               pg_catalog.format('COMMENT ON CONSTRAINT %I ON %s IS %L;', k.conname, c.qname,
                   pg_catalog.obj_description(k.oid, 'pg_constraint')) END AS comment_ddl,
           k.conkey[1] AS attnum
    FROM relations c JOIN pg_catalog.pg_constraint k ON k.conrelid = c.oid
    WHERE k.contype IN ('f','c','n')
    UNION ALL
    SELECT c.oid, t.tgname, 'TRIGGER', 70,
           pg_catalog.concat_ws(E'\n',
               CASE WHEN t.tgparentid = 0 THEN pg_catalog.pg_get_triggerdef(t.oid) || ';' END,
               CASE WHEN t.tgenabled <> 'O' OR t.tgparentid <> 0 AND t.tgenabled <> parent.tgenabled THEN
                   pg_catalog.format('ALTER TABLE ONLY %s %s TRIGGER %I;', c.qname,
                       CASE t.tgenabled WHEN 'D' THEN 'DISABLE' WHEN 'A' THEN 'ENABLE ALWAYS'
                            WHEN 'R' THEN 'ENABLE REPLICA' ELSE 'ENABLE' END, t.tgname) END,
               CASE WHEN pg_catalog.obj_description(t.oid,'pg_trigger') IS NOT NULL THEN
                   pg_catalog.format('COMMENT ON TRIGGER %I ON %s IS %L;', t.tgname, c.qname,
                       pg_catalog.obj_description(t.oid,'pg_trigger')) END
           ), NULL, NULL
    FROM relations c JOIN pg_catalog.pg_trigger t ON t.tgrelid = c.oid
    LEFT JOIN pg_catalog.pg_trigger parent ON parent.oid = t.tgparentid
    WHERE NOT t.tgisinternal
    UNION ALL
    SELECT c.oid, r.rulename, 'RULE', 71,
           pg_catalog.concat_ws(E'\n',
               pg_catalog.pg_get_ruledef(r.oid),
               CASE WHEN r.ev_enabled <> 'O' THEN
                   pg_catalog.format('ALTER TABLE %s %s RULE %I;', c.qname,
                       CASE r.ev_enabled WHEN 'D' THEN 'DISABLE' WHEN 'A' THEN 'ENABLE ALWAYS'
                            WHEN 'R' THEN 'ENABLE REPLICA' END, r.rulename) END,
               CASE WHEN pg_catalog.obj_description(r.oid,'pg_rewrite') IS NOT NULL THEN
                   pg_catalog.format('COMMENT ON RULE %I ON %s IS %L;', r.rulename, c.qname,
                       pg_catalog.obj_description(r.oid,'pg_rewrite')) END
           ), NULL, NULL
    FROM relations c JOIN pg_catalog.pg_rewrite r ON r.ev_class = c.oid
    WHERE r.rulename <> '_RETURN'
    UNION ALL
    SELECT c.oid, p.polname, 'POLICY', 72,
           pg_catalog.concat(
               pg_catalog.format('CREATE POLICY %I ON %s AS %s FOR %s TO %s', p.polname, c.qname,
                   CASE WHEN p.polpermissive THEN 'PERMISSIVE' ELSE 'RESTRICTIVE' END,
                   CASE p.polcmd WHEN 'r' THEN 'SELECT' WHEN 'a' THEN 'INSERT' WHEN 'w' THEN 'UPDATE'
                        WHEN 'd' THEN 'DELETE' ELSE 'ALL' END,
                   (SELECT pg_catalog.string_agg(CASE WHEN id = 0 THEN 'PUBLIC'
                            ELSE pg_catalog.quote_ident(pg_catalog.pg_get_userbyid(id)) END, ', ' ORDER BY pos)
                    FROM pg_catalog.unnest(p.polroles) WITH ORDINALITY roles(id,pos))),
               ' USING (' || pg_catalog.pg_get_expr(p.polqual, p.polrelid) || ')',
               ' WITH CHECK (' || pg_catalog.pg_get_expr(p.polwithcheck, p.polrelid) || ')', ';',
               CASE WHEN pg_catalog.obj_description(p.oid,'pg_policy') IS NOT NULL THEN
                   pg_catalog.format(E'\nCOMMENT ON POLICY %I ON %s IS %L;', p.polname, c.qname,
                       pg_catalog.obj_description(p.oid,'pg_policy')) END
           ), NULL, NULL
    FROM relations c JOIN pg_catalog.pg_policy p ON p.polrelid = c.oid
    UNION ALL
    SELECT c.oid, s.stxname, 'STATISTICS', 73,
           pg_catalog.concat_ws(E'\n',
               pg_catalog.pg_get_statisticsobjdef(s.oid) || ';',
               CASE WHEN s.stxstattarget >= 0 THEN
                   pg_catalog.format('ALTER STATISTICS %I.%I SET STATISTICS %s;', n.nspname, s.stxname, s.stxstattarget) END,
               pg_catalog.format('ALTER STATISTICS %I.%I OWNER TO %I;', n.nspname, s.stxname, pg_catalog.pg_get_userbyid(s.stxowner)),
               CASE WHEN pg_catalog.obj_description(s.oid,'pg_statistic_ext') IS NOT NULL THEN
                   pg_catalog.format('COMMENT ON STATISTICS %I.%I IS %L;', n.nspname, s.stxname,
                       pg_catalog.obj_description(s.oid,'pg_statistic_ext')) END
           ), NULL, NULL
    FROM relations c JOIN pg_catalog.pg_statistic_ext s ON s.stxrelid = c.oid
    JOIN pg_catalog.pg_namespace n ON n.oid = s.stxnamespace
)

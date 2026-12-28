routine AS (
    SELECT p.*, pg_catalog.format('%I.%I', n.nspname, p.proname) AS qualified,
           CASE p.prokind WHEN 'p' THEN 'PROCEDURE' WHEN 'a' THEN 'AGGREGATE' ELSE 'FUNCTION' END AS kind,
           CASE WHEN p.prokind = 'a' AND p.pronargs = 0 THEN '*'
                ELSE pg_catalog.pg_get_function_identity_arguments(p.oid) END AS args,
           pg_catalog.obj_description(p.oid, 'pg_proc') AS description
    FROM pg_catalog.pg_proc p
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    WHERE p.oid = $oid
), aggregate_ddl AS (
    -- pg_get_functiondef does not accept aggregates. The identity arguments
    -- above preserve ORDER BY and the shared VARIADIC argument of ordered sets.
    SELECT pg_catalog.format(E'CREATE AGGREGATE %s(%s) (\n    %s\n);', p.qualified, p.args,
        pg_catalog.concat_ws(E',\n    ',
            'SFUNC = ' || (fn.names->>'sfunc'),
            'STYPE = ' || pg_catalog.format_type(a.aggtranstype, NULL),
            'SSPACE = ' || nullif(a.aggtransspace, 0),
            'FINALFUNC = ' || (fn.names->>'finalfunc'),
            CASE WHEN a.aggfinalextra THEN 'FINALFUNC_EXTRA' END,
            CASE WHEN a.aggfinalfn <> 0 THEN 'FINALFUNC_MODIFY = ' ||
                CASE a.aggfinalmodify WHEN 'r' THEN 'READ_ONLY' WHEN 's' THEN 'SHAREABLE' ELSE 'READ_WRITE' END END,
            'COMBINEFUNC = ' || (fn.names->>'combinefunc'),
            'SERIALFUNC = ' || (fn.names->>'serialfunc'),
            'DESERIALFUNC = ' || (fn.names->>'deserialfunc'),
            'INITCOND = ' || pg_catalog.quote_literal(a.agginitval),
            'MSFUNC = ' || (fn.names->>'msfunc'),
            'MINVFUNC = ' || (fn.names->>'minvfunc'),
            CASE WHEN a.aggmtranstype <> 0 THEN 'MSTYPE = ' || pg_catalog.format_type(a.aggmtranstype, NULL) END,
            'MSSPACE = ' || nullif(a.aggmtransspace, 0),
            'MFINALFUNC = ' || (fn.names->>'mfinalfunc'),
            CASE WHEN a.aggmfinalextra THEN 'MFINALFUNC_EXTRA' END,
            CASE WHEN a.aggmfinalfn <> 0 THEN 'MFINALFUNC_MODIFY = ' ||
                CASE a.aggmfinalmodify WHEN 'r' THEN 'READ_ONLY' WHEN 's' THEN 'SHAREABLE' ELSE 'READ_WRITE' END END,
            'MINITCOND = ' || pg_catalog.quote_literal(a.aggminitval),
            CASE WHEN op.oid IS NOT NULL THEN pg_catalog.format('SORTOP = OPERATOR(%I.%s)', ns.nspname, op.oprname) END,
            'PARALLEL = ' || CASE p.proparallel WHEN 's' THEN 'SAFE' WHEN 'r' THEN 'RESTRICTED' ELSE 'UNSAFE' END,
            CASE WHEN a.aggkind = 'h' THEN 'HYPOTHETICAL' END
        )) AS ddl
    FROM routine p
    JOIN pg_catalog.pg_aggregate a ON a.aggfnoid = p.oid
    LEFT JOIN pg_catalog.pg_operator op ON op.oid = a.aggsortop
    LEFT JOIN pg_catalog.pg_namespace ns ON ns.oid = op.oprnamespace
    CROSS JOIN LATERAL (
        -- An overloaded regproc can print as an OID. Resolve each by name.
        SELECT pg_catalog.jsonb_object_agg(v.option, pg_catalog.format('%I.%I', n.nspname, f.proname)) AS names
        FROM (VALUES ('sfunc', a.aggtransfn), ('finalfunc', a.aggfinalfn),
                     ('combinefunc', a.aggcombinefn), ('serialfunc', a.aggserialfn),
                     ('deserialfunc', a.aggdeserialfn), ('msfunc', a.aggmtransfn),
                     ('minvfunc', a.aggminvtransfn), ('mfinalfunc', a.aggmfinalfn)) v(option, func)
        JOIN pg_catalog.pg_proc f ON f.oid = v.func
        JOIN pg_catalog.pg_namespace n ON n.oid = f.pronamespace
    ) fn
), objects AS (
    SELECT pg_catalog.concat_ws(E'\n',
               CASE WHEN p.prokind = 'a' THEN a.ddl
                    ELSE pg_catalog.rtrim(pg_catalog.pg_get_functiondef(p.oid), E' \r\n\t') || ';' END,
               pg_catalog.format('ALTER %s %s(%s) OWNER TO %I;', p.kind, p.qualified, p.args, pg_catalog.pg_get_userbyid(p.proowner)),
               CASE WHEN p.description IS NOT NULL THEN
                   pg_catalog.format('COMMENT ON %s %s(%s) IS %L;', p.kind, p.qualified, p.args, p.description) END,
               (SELECT pg_catalog.string_agg(pg_catalog.format('ALTER %s %s(%s) DEPENDS ON EXTENSION %I;',
                        p.kind, p.qualified, p.args, e.extname), E'\n' ORDER BY e.extname)
                FROM pg_catalog.pg_depend d JOIN pg_catalog.pg_extension e ON e.oid = d.refobjid
                WHERE d.classid = 'pg_catalog.pg_proc'::pg_catalog.regclass AND d.objid = p.oid
                  AND d.refclassid = 'pg_catalog.pg_extension'::pg_catalog.regclass AND d.deptype = 'x')
           ) AS ddl,
           -- GRANT uses a function's flat input signature even for aggregates.
           CASE WHEN p.prokind = 'a' THEN 'FUNCTION' ELSE p.kind END AS kind,
           pg_catalog.format('%s(%s)', p.qualified, CASE WHEN p.prokind = 'a'
               THEN pg_catalog.oidvectortypes(p.proargtypes) ELSE p.args END) AS identity,
           p.proowner AS owner_id, p.proacl AS acl, 'f'::pg_catalog."char" AS acl_type, p.pronamespace AS namespace_id
    FROM routine p LEFT JOIN aggregate_ddl a ON true
)

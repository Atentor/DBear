-- PostgreSQL creates the multirange with its range. Both share one owner and ACL.
selected_type AS (
    SELECT t.*, pg_catalog.format('%I.%I', n.nspname, t.typname) AS qualified,
           CASE WHEN t.typtype = 'd' THEN 'DOMAIN' ELSE 'TYPE' END AS kind,
           pg_catalog.obj_description(t.oid, 'pg_type') AS description
    FROM pg_catalog.pg_type t
    JOIN pg_catalog.pg_namespace n ON n.oid = t.typnamespace
    WHERE t.oid = coalesce((SELECT rngtypid FROM pg_catalog.pg_range WHERE rngmultitypid = $oid), $oid)
), domain_ddl AS (
    SELECT pg_catalog.concat('CREATE DOMAIN ', t.qualified, ' AS ',
               pg_catalog.format_type(t.typbasetype, t.typtypmod), pg_catalog.repeat('[]', t.typndims - 1),
               CASE WHEN t.typcollation <> base.typcollation THEN pg_catalog.format(' COLLATE %I.%I', n.nspname, c.collname) END,
               E'\n    DEFAULT ' || pg_catalog.pg_get_expr(t.typdefaultbin, 0),
               -- Before PostgreSQL 18 NOT NULL was not in pg_constraint.
               CASE WHEN t.typnotnull AND NOT coalesce(k.has_not_null, false) THEN ' NOT NULL' END,
               k.validated, ';', k.unvalidated, k.comments) AS ddl
    FROM selected_type t
    JOIN pg_catalog.pg_type base ON base.oid = t.typbasetype
    LEFT JOIN pg_catalog.pg_collation c ON c.oid = t.typcollation
    LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
    CROSS JOIN LATERAL (
        SELECT pg_catalog.bool_or(k.contype = 'n') AS has_not_null,
               pg_catalog.string_agg(pg_catalog.format(E'\n    CONSTRAINT %I %s', k.conname,
                   pg_catalog.pg_get_constraintdef(k.oid)), '' ORDER BY k.oid) FILTER (WHERE k.convalidated) AS validated,
               pg_catalog.string_agg(pg_catalog.format(E'\nALTER DOMAIN %s ADD CONSTRAINT %I %s;', t.qualified,
                   k.conname, pg_catalog.pg_get_constraintdef(k.oid)), '' ORDER BY k.oid) FILTER (WHERE NOT k.convalidated) AS unvalidated,
               pg_catalog.string_agg(pg_catalog.format(E'\nCOMMENT ON CONSTRAINT %I ON DOMAIN %s IS %L;', k.conname,
                   t.qualified, d.description), '' ORDER BY k.oid) FILTER (WHERE d.description IS NOT NULL) AS comments
        FROM pg_catalog.pg_constraint k
        LEFT JOIN pg_catalog.pg_description d ON d.classoid = 'pg_catalog.pg_constraint'::pg_catalog.regclass
              AND d.objoid = k.oid AND d.objsubid = 0
        WHERE k.contypid = t.oid
    ) k
    WHERE t.typtype = 'd'
), composite_ddl AS (
    SELECT pg_catalog.format(E'CREATE TYPE %s AS (\n%s\n);%s', t.qualified,
               pg_catalog.string_agg(pg_catalog.format('    %I %s%s%s', a.attname,
                   pg_catalog.format_type(a.atttypid, a.atttypmod), pg_catalog.repeat('[]', a.attndims - 1),
                   CASE WHEN a.attcollation <> base.typcollation THEN pg_catalog.format(' COLLATE %I.%I', n.nspname, c.collname) END),
                   E',\n' ORDER BY a.attnum) FILTER (WHERE a.attnum IS NOT NULL),
               pg_catalog.string_agg(pg_catalog.format(E'\nCOMMENT ON COLUMN %s.%I IS %L;', t.qualified,
                   a.attname, d.description), '' ORDER BY a.attnum) FILTER (WHERE d.description IS NOT NULL)) AS ddl
    FROM selected_type t
    LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = t.typrelid AND a.attnum > 0 AND NOT a.attisdropped
    LEFT JOIN pg_catalog.pg_type base ON base.oid = a.atttypid
    LEFT JOIN pg_catalog.pg_collation c ON c.oid = a.attcollation
    LEFT JOIN pg_catalog.pg_namespace n ON n.oid = c.collnamespace
    LEFT JOIN pg_catalog.pg_description d ON d.classoid = 'pg_catalog.pg_class'::pg_catalog.regclass
          AND d.objoid = a.attrelid AND d.objsubid = a.attnum
    WHERE t.typtype = 'c'
    GROUP BY t.qualified
), support AS (
    -- Base type I/O and range canonicalization may refer back to a shell type.
    SELECT v.option, pg_catalog.format('%I.%I', n.nspname, p.proname) AS qualified,
           CASE WHEN p.prorettype = t.oid OR t.oid = ANY(p.proargtypes) THEN
               pg_catalog.rtrim(pg_catalog.pg_get_functiondef(p.oid), E' \r\n\t') || ';' END AS definition
    FROM selected_type t
    LEFT JOIN pg_catalog.pg_range r ON r.rngtypid = t.oid
    CROSS JOIN LATERAL (VALUES ('INPUT', t.typinput), ('OUTPUT', t.typoutput),
        ('RECEIVE', t.typreceive), ('SEND', t.typsend), ('TYPMOD_IN', t.typmodin),
        ('TYPMOD_OUT', t.typmodout), ('ANALYZE', t.typanalyze), ('SUBSCRIPT', t.typsubscript),
        ('CANONICAL', r.rngcanonical), ('SUBTYPE_DIFF', r.rngsubdiff)) v(option, func)
    JOIN pg_catalog.pg_proc p ON p.oid = v.func
    JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
    WHERE p.pronamespace = ctx.namespace AND t.typtype IN ('b','r')
      AND (t.typtype = 'r') = (v.option IN ('CANONICAL', 'SUBTYPE_DIFF'))
), range_ddl AS (
    SELECT pg_catalog.format(E'CREATE TYPE %s AS RANGE (\n    %s\n);', t.qualified,
               pg_catalog.concat_ws(E',\n    ',
                   'SUBTYPE = ' || pg_catalog.format_type(r.rngsubtype, NULL),
                   pg_catalog.format('SUBTYPE_OPCLASS = %I.%I', ns.nspname, op.opcname),
                   CASE WHEN c.oid IS NOT NULL THEN pg_catalog.format('COLLATION = %I.%I', cn.nspname, c.collname) END,
                   (SELECT pg_catalog.string_agg(option || ' = ' || qualified, E',\n    ' ORDER BY option) FROM support),
                   pg_catalog.format('MULTIRANGE_TYPE_NAME = %I.%I', mn.nspname, m.typname))) ||
           CASE WHEN pg_catalog.obj_description(m.oid, 'pg_type') IS NOT NULL THEN
               pg_catalog.format(E'\nCOMMENT ON TYPE %I.%I IS %L;', mn.nspname, m.typname,
                   pg_catalog.obj_description(m.oid, 'pg_type')) ELSE '' END AS ddl
    FROM selected_type t
    JOIN pg_catalog.pg_range r ON r.rngtypid = t.oid
    JOIN pg_catalog.pg_type m ON m.oid = r.rngmultitypid
    JOIN pg_catalog.pg_namespace mn ON mn.oid = m.typnamespace
    JOIN pg_catalog.pg_opclass op ON op.oid = r.rngsubopc
    JOIN pg_catalog.pg_namespace ns ON ns.oid = op.opcnamespace
    LEFT JOIN pg_catalog.pg_collation c ON c.oid = r.rngcollation
    LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid = c.collnamespace
), base_ddl AS (
    SELECT pg_catalog.format(E'CREATE TYPE %s (\n    %s\n);', t.qualified,
               pg_catalog.concat_ws(E',\n    ',
                   (SELECT pg_catalog.string_agg(option || ' = ' || qualified, E',\n    ' ORDER BY option) FROM support),
                   'INTERNALLENGTH = ' || CASE WHEN t.typlen = -1 THEN 'VARIABLE' ELSE t.typlen::text END,
                   CASE WHEN t.typbyval THEN 'PASSEDBYVALUE' END,
                   'ALIGNMENT = ' || CASE t.typalign WHEN 'c' THEN 'char' WHEN 's' THEN 'int2' WHEN 'i' THEN 'int4' ELSE 'double' END,
                   'STORAGE = ' || CASE t.typstorage WHEN 'p' THEN 'plain' WHEN 'e' THEN 'external' WHEN 'm' THEN 'main' ELSE 'extended' END,
                   'CATEGORY = ' || pg_catalog.quote_literal(t.typcategory::text),
                   'PREFERRED = ' || t.typispreferred::text,
                   'DEFAULT = ' || pg_catalog.quote_literal(t.typdefault),
                   CASE WHEN t.typelem <> 0 THEN 'ELEMENT = ' || pg_catalog.format_type(t.typelem, NULL) END,
                   'DELIMITER = ' || pg_catalog.quote_literal(t.typdelim::text),
                   'COLLATABLE = ' || (t.typcollation <> 0)::text)) AS ddl
    FROM selected_type t WHERE t.typtype = 'b'
), objects AS (
    SELECT pg_catalog.concat_ws(E'\n',
               (SELECT pg_catalog.format(E'CREATE TYPE %s;\n%s', t.qualified,
                       pg_catalog.string_agg(definition, E'\n' ORDER BY option))
                FROM support WHERE definition IS NOT NULL HAVING pg_catalog.count(*) > 0),
               CASE t.typtype
                   WHEN 'e' THEN pg_catalog.format('CREATE TYPE %s AS ENUM (%s);', t.qualified,
                       (SELECT pg_catalog.string_agg(pg_catalog.quote_literal(e.enumlabel::text), ', ' ORDER BY e.enumsortorder)
                        FROM pg_catalog.pg_enum e WHERE e.enumtypid = t.oid))
                   WHEN 'c' THEN (SELECT ddl FROM composite_ddl)
                   WHEN 'd' THEN (SELECT ddl FROM domain_ddl)
                   WHEN 'r' THEN (SELECT ddl FROM range_ddl)
                   WHEN 'b' THEN (SELECT ddl FROM base_ddl)
               END,
               pg_catalog.format('ALTER %s %s OWNER TO %I;', t.kind, t.qualified, pg_catalog.pg_get_userbyid(t.typowner)),
               CASE WHEN t.description IS NOT NULL THEN
                   pg_catalog.format('COMMENT ON %s %s IS %L;', t.kind, t.qualified, t.description) END
           ) AS ddl, 'TYPE'::text AS kind, t.qualified AS identity,
           t.typowner AS owner_id, t.typacl AS acl, 'T'::pg_catalog."char" AS acl_type, t.typnamespace AS namespace_id
    FROM selected_type t
)

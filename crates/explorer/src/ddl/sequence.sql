-- Only serial/identity sequences owned by this column belong to its DDL.
-- Shared nextval() sources are references, not objects to recreate.
sequences AS (
    SELECT s.oid, s.relpersistence AS persistence, s.relowner, s.relacl, s.relnamespace,
           pg_catalog.format('%I.%I', n.nspname, s.relname) AS qname,
           pg_catalog.format_type(seq.seqtypid, NULL) AS datatype,
           pg_catalog.format('INCREMENT BY %s MINVALUE %s MAXVALUE %s START WITH %s CACHE %s %sCYCLE',
               seq.seqincrement, seq.seqmin, seq.seqmax, seq.seqstart, seq.seqcache,
               CASE WHEN NOT seq.seqcycle THEN 'NO ' END) AS options,
           d.refobjid AS parent_oid, d.refobjsubid AS attnum, d.deptype,
           pg_catalog.obj_description(s.oid, 'pg_class') AS description
    FROM pg_catalog.pg_sequence seq
    JOIN pg_catalog.pg_class s ON s.oid = seq.seqrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = s.relnamespace
    LEFT JOIN pg_catalog.pg_depend d ON d.classid = 'pg_catalog.pg_class'::pg_catalog.regclass
         AND d.objid = s.oid AND d.refclassid = d.classid AND d.deptype IN ('a','i')
    WHERE $sequence_filter
), sequence_defs AS (
    SELECT s.*,
        CASE WHEN s.deptype = 'i' THEN
            pg_catalog.format('ALTER TABLE %s ALTER COLUMN %I ADD GENERATED %s AS IDENTITY (SEQUENCE NAME %s%s %s);',
                a.attrelid::pg_catalog.regclass, a.attname,
                CASE WHEN a.attidentity = 'a' THEN 'ALWAYS' ELSE 'BY DEFAULT' END, s.qname,
                CASE WHEN s.persistence <> c.relpersistence
                     THEN CASE WHEN s.persistence = 'u' THEN ' UNLOGGED' ELSE ' LOGGED' END END, s.options)
        ELSE pg_catalog.format('CREATE %sSEQUENCE %s AS %s %s;',
                CASE s.persistence WHEN 'u' THEN 'UNLOGGED ' WHEN 't' THEN 'TEMPORARY ' END,
                s.qname, s.datatype, s.options) END AS creation,
        pg_catalog.concat_ws(E'\n',
            CASE WHEN s.deptype IS DISTINCT FROM 'i' THEN
                pg_catalog.format('ALTER SEQUENCE %s OWNER TO %I;', s.qname, pg_catalog.pg_get_userbyid(s.relowner)) END,
            CASE WHEN s.deptype = 'a' THEN
                pg_catalog.format('ALTER SEQUENCE %s OWNED BY %s.%I;', s.qname, a.attrelid::pg_catalog.regclass, a.attname) END,
            CASE WHEN s.description IS NOT NULL THEN
                pg_catalog.format('COMMENT ON SEQUENCE %s IS %L;', s.qname, s.description) END
        ) AS metadata
    FROM sequences s
    LEFT JOIN pg_catalog.pg_class c ON c.oid = s.parent_oid
    LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = s.parent_oid AND a.attnum = s.attnum
)

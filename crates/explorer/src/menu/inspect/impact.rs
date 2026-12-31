use super::*;

// Keep both ends of each edge so shared dependencies stay visible. PostgreSQL
// records a view's references against its _RETURN rule, not the relation.
pub(super) fn postgres(schema: &str, obj: &DbObject, catalog: &str) -> String {
    let oid = crate::ddl::scoped_oid(schema, obj);
    let owner = literal(schema);
    format!(
        r#"WITH RECURSIVE impact(depth, parent_class, parent_id, cls, id) AS (
  SELECT 0, NULL::oid, NULL::oid, 'pg_catalog.{catalog}'::regclass::oid, {oid}
  UNION
  SELECT i.depth + 1, i.cls, i.id,
         CASE WHEN r.ev_class IS NULL THEN d.classid ELSE 'pg_catalog.pg_class'::regclass::oid END,
         coalesce(r.ev_class, d.objid)
  FROM impact i
  JOIN pg_catalog.pg_depend d ON d.refclassid = i.cls AND d.refobjid = i.id
  LEFT JOIN pg_catalog.pg_rewrite r ON d.classid = 'pg_catalog.pg_rewrite'::regclass
    AND d.objid = r.oid AND r.rulename = '_RETURN'
  WHERE i.depth < 5 AND (r.ev_class IS NULL OR i.cls <> 'pg_catalog.pg_class'::regclass OR i.id <> r.ev_class)
), edges AS (
  SELECT min(depth) AS depth, parent_class, parent_id, cls, id
  FROM impact WHERE depth > 0 GROUP BY parent_class, parent_id, cls, id
)
SELECT depth AS "Nível", pg_catalog.pg_describe_object(parent_class, parent_id, 0) AS "Origem",
       obj.type AS "Tipo", obj.identity AS "Dependente",
       CASE WHEN obj.schema IS NULL THEN 'Verificar' WHEN obj.schema = {owner} THEN 'Local' ELSE 'Externo' END AS "Escopo"
FROM edges CROSS JOIN LATERAL pg_catalog.pg_identify_object(cls, id, 0) obj
ORDER BY 1,2,3,4 LIMIT 500;"#
    )
}

pub(super) fn oracle(schema: &str, obj: &DbObject) -> String {
    let owner = schema.replace('\'', "''");
    let name = obj
        .routine_name
        .as_deref()
        .unwrap_or(&obj.name)
        .replace('\'', "''");
    let kind = object_kind(obj);
    format!(
        r#"SELECT DISTINCT depth AS "Nível", referenced_owner || '.' || referenced_name AS "Origem",
       type AS "Tipo", owner || '.' || name AS "Dependente",
       CASE WHEN owner = '{owner}' THEN 'Local' ELSE 'Externo' END AS "Escopo", dbear_cycle AS "Ciclo"
FROM (
  SELECT LEVEL AS depth, referenced_owner, referenced_name, owner, name, type, CONNECT_BY_ISCYCLE AS dbear_cycle
  FROM sys.all_dependencies
  START WITH referenced_owner = '{owner}' AND referenced_name = '{name}'
    AND referenced_type = '{kind}' AND referenced_link_name IS NULL
  CONNECT BY NOCYCLE PRIOR owner = referenced_owner AND PRIOR name = referenced_name
    AND PRIOR type = referenced_type AND referenced_link_name IS NULL AND LEVEL <= 5
)
WHERE ROWNUM <= 500 ORDER BY 1,2,3,4"#
    )
}

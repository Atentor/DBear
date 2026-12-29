//! Fetch the editor's column and key information in one query. On 11g,
//! joining all these dictionary views lets the optimizer scan constraints
//! across the database. Filter each branch by owner and table first.
use super::{Dictionary, ForeignReference, Metadata, Result, column, dictionary};
use oracle::sql_type::OracleType;

const LOOKUP: &str = r#"
SELECT c.owner, 'COLUMN' kind, NULL object_id, c.column_name, c.column_id,
       c.data_type, c.nullable, {virtual}, {identity}, c.default_length,
       NULL ref_owner, NULL ref_table, c.data_precision, c.data_scale, c.data_length, NULL ref_column
  FROM sys.all_tab_cols c
  {identity_join}
 WHERE c.owner = COALESCE(:sch, SYS_CONTEXT('USERENV','CURRENT_SCHEMA'))
   AND c.table_name = :tab AND c.hidden_column = 'NO'
UNION ALL
SELECT owner, 'ORDINARY', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
       NULL, NULL, NULL, NULL, NULL, NULL
  FROM sys.all_tables
 WHERE owner = COALESCE(:sch, SYS_CONTEXT('USERENV','CURRENT_SCHEMA'))
   AND table_name = :tab AND iot_type IS NULL AND nested = 'NO'
UNION ALL
SELECT owner, object_type, object_id, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
       NULL, NULL, NULL, NULL, NULL, NULL
  FROM sys.all_objects
 WHERE owner = COALESCE(:sch, SYS_CONTEXT('USERENV','CURRENT_SCHEMA'))
   AND object_name = :tab AND object_type IN ('TABLE','MATERIALIZED VIEW') AND subobject_name IS NULL
UNION ALL
SELECT k.owner, k.constraint_type,
       (SELECT o.object_id FROM sys.all_objects o
         WHERE o.owner = d.owner AND o.object_name = d.table_name
           AND o.object_type = 'TABLE' AND o.subobject_name IS NULL),
       k.column_name, k.n, NULL, NULL, NULL, NULL, NULL,
       d.owner, d.table_name, NULL, NULL, NULL, d.column_name
  FROM (
    SELECT p.owner, p.constraint_type, s.column_name, p.r_owner, p.r_constraint_name, s.position,
           COUNT(*) OVER (PARTITION BY p.owner, p.constraint_name) n
      FROM sys.all_constraints p JOIN sys.all_cons_columns s
        ON s.owner = p.owner AND s.table_name = p.table_name AND s.constraint_name = p.constraint_name
     WHERE p.owner = COALESCE(:sch, SYS_CONTEXT('USERENV','CURRENT_SCHEMA'))
       AND p.table_name = :tab AND (p.constraint_type = 'R' OR
           (p.constraint_type IN ('P','U') AND p.status = 'ENABLED'
            AND p.validated = 'VALIDATED' AND p.deferrable = 'NOT DEFERRABLE'))
  ) k
  LEFT JOIN sys.all_cons_columns d ON d.owner = k.r_owner
   AND d.constraint_name = k.r_constraint_name AND d.position = k.position
"#;

pub(super) fn describe(
    conn: Dictionary<'_>,
    schema: Option<&str>,
    table: &str,
) -> Result<Metadata> {
    let sql = dictionary::columns_sql(LOOKUP, conn.major()?);
    match conn {
        Dictionary::Native(client) => {
            let rows = client
                .statement(&sql)?
                .prefetch_rows(100)
                .build()?
                .query_named(&[("sch", &schema), ("tab", &table)])?;
            decode(rows.map(|row| Ok(dictionary::Row::Native(row?))))
        }
        Dictionary::Oci(client) => {
            let mut stmt = client.statement(&sql).prefetch_rows(100).build()?;
            // OCI defaults to NVARCHAR2. Match the dictionary columns and
            // SYS_CONTEXT to avoid charset conversion on indexed names.
            let name = OracleType::Varchar2(128);
            let rows =
                stmt.query_named(&[("sch", &(&schema, &name)), ("tab", &(&table, &name))])?;
            decode(rows.map(|row| Ok(dictionary::Row::Oci(row?))))
        }
    }
}

fn decode(rows: impl Iterator<Item = Result<dictionary::Row>>) -> Result<Metadata> {
    let mut meta = Metadata::default();
    let mut ordinary = false;
    for row in rows {
        let row = row?;
        match row.get::<String>(1)?.as_str() {
            "ORDINARY" => ordinary = true,
            "TABLE" => {
                meta.owner = row.get(0)?;
                meta.oid = row.get(2)?;
            }
            "MATERIALIZED VIEW" => return Ok(Metadata::default()),
            "COLUMN" => {
                let col = column(&row)?;
                meta.columns.insert(col.name.clone(), col);
            }
            "P" => {
                meta.primary.insert(row.get(3)?);
            }
            "U" if row.get::<i32>(4)? == 1 => {
                meta.unique.insert(row.get(3)?);
            }
            "R" => {
                // An account can see a constraint but not the referenced table.
                if let Some(oid) = row.get::<Option<u32>>(2)? {
                    meta.references
                        .entry(row.get(3)?)
                        .or_default()
                        .push(ForeignReference {
                            oid,
                            schema: row.get(10)?,
                            table: row.get(11)?,
                            column: row.get(15)?,
                        });
                }
            }
            _ => {}
        }
    }
    if !ordinary || meta.owner.is_empty() {
        return Ok(Metadata::default());
    }
    Ok(meta)
}

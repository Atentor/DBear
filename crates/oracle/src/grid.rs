//! Oracle does not expose the full origin of a projected column through this
//! driver. Only unambiguous direct projections of ordinary tables are editable.
mod oci;
pub(crate) mod save;
use crate::dictionary::{self, Dictionary};
use crate::{Result, projection};
use database::{ColumnKeys, ForeignReference, GridColumn, GridTarget, ResultSet};
use oracledb::Connection;
pub(super) use save::{apply, transaction_open};
use std::collections::{HashMap, HashSet};

const CHANGED: &str = "A tabela ou suas colunas mudaram. Recarregue os dados antes de salvar.";
const KEY: &str =
    "Inclua a chave primária completa ou uma coluna UNIQUE NOT NULL para editar a grade.";

const METADATA: &str = r#"
SELECT t.owner, t.table_name, o.object_id, c.column_name, c.column_id, c.data_type,
       c.nullable, {virtual}, {identity}, c.default_length, k.pk, k.uk,
       c.data_precision, c.data_scale, c.data_length
  FROM sys.all_tables t
  JOIN sys.all_objects o ON o.owner = t.owner AND o.object_name = t.table_name
       AND o.object_type = 'TABLE' AND o.subobject_name IS NULL
  JOIN sys.all_tab_cols c ON c.owner = t.owner AND c.table_name = t.table_name
  {identity_join}
  LEFT JOIN (
     SELECT owner, table_name, column_name,
            MAX(CASE WHEN constraint_type = 'P' THEN 1 ELSE 0 END) pk,
            MAX(CASE WHEN constraint_type = 'U' AND n = 1 THEN 1 ELSE 0 END) uk
       FROM (
           SELECT k.owner, k.table_name, k.column_name, p.constraint_type,
                  COUNT(*) OVER (PARTITION BY p.owner, p.constraint_name) n
             FROM sys.all_constraints p JOIN sys.all_cons_columns k
               ON k.owner = p.owner AND k.constraint_name = p.constraint_name
            WHERE p.constraint_type IN ('P','U') AND p.status = 'ENABLED'
              AND p.validated = 'VALIDATED' AND p.deferrable = 'NOT DEFERRABLE'
              AND p.owner = :1 AND p.table_name = :2
       )
      GROUP BY owner, table_name, column_name
  ) k ON k.owner = c.owner AND k.table_name = c.table_name AND k.column_name = c.column_name
 WHERE t.owner = :3 AND t.table_name = :4
   AND t.iot_type IS NULL AND t.nested = 'NO' AND c.hidden_column = 'NO'
   AND NOT EXISTS (SELECT 1 FROM sys.all_objects m WHERE m.owner = t.owner
                   AND m.object_name = t.table_name AND m.object_type = 'MATERIALIZED VIEW')
 ORDER BY c.column_id
"#;

const FOREIGN_KEYS: &str = r#"
SELECT s.column_name, d.owner, d.table_name, d.column_name, o.object_id
  FROM sys.all_constraints f JOIN sys.all_cons_columns s
    ON s.owner = f.owner AND s.constraint_name = f.constraint_name
  JOIN sys.all_cons_columns d ON d.owner = f.r_owner AND d.constraint_name = f.r_constraint_name
    AND d.position = s.position
  JOIN sys.all_objects o ON o.owner = d.owner AND o.object_name = d.table_name
    AND o.object_type = 'TABLE' AND o.subobject_name IS NULL
 WHERE f.constraint_type = 'R' AND f.owner = :1 AND f.table_name = :2
"#;

pub(super) fn identify(
    conn: &Connection,
    sql: &str,
    set: &mut ResultSet,
) -> std::result::Result<GridTarget, String> {
    identify_in(Dictionary::Native(conn), sql, set)
}

pub(crate) fn identify_in(
    conn: Dictionary<'_>,
    sql: &str,
    set: &mut ResultSet,
) -> std::result::Result<GridTarget, String> {
    let (schema, table, names) = projection::projection(sql, &set.columns)?;
    let target =
        resolve(conn, schema.as_deref(), &table, &names, Some(set)).map_err(|e| e.to_string())?;
    let mut seen = HashSet::new();
    for row in &set.rows {
        let key = target
            .columns
            .iter()
            .zip(row)
            .filter(|(col, _)| col.key)
            .map(|(_, value)| value.as_deref().ok_or(KEY))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if !seen.insert(key) {
            return Err("A mesma chave aparece mais de uma vez no resultado.".into());
        }
    }
    Ok(target)
}

#[derive(Default)]
struct Metadata {
    owner: String,
    oid: u32,
    columns: HashMap<String, GridColumn>,
    primary: HashSet<String>,
    unique: HashSet<String>,
    references: HashMap<String, Vec<ForeignReference>>,
}

// Both dictionary queries use the same column layout and type normalization.
fn column(row: &dictionary::Row) -> Result<GridColumn> {
    let identity = row.get::<Option<String>>(8)?;
    let kind = row.get::<String>(5)?;
    let data_type = match kind.as_str() {
        "NUMBER" if let Some(p) = row.get::<Option<i32>>(12)? => format!(
            "NUMBER({p},{})",
            row.get::<Option<i32>>(13)?.unwrap_or_default()
        ),
        "CHAR" | "VARCHAR2" | "NCHAR" | "NVARCHAR2" | "RAW" => {
            format!("{kind}({})", row.get::<i32>(14)?)
        }
        _ => kind,
    };
    Ok(GridColumn {
        name: row.get(3)?,
        data_type,
        nullable: row.get::<String>(6)? == "Y",
        key: false,
        attnum: row.get(4)?,
        generated: row.get::<String>(7)? == "YES" || identity.as_deref() == Some("ALWAYS"),
        defaulted: identity.is_some() || row.get::<Option<u32>>(9)?.is_some(),
    })
}

fn describe(
    conn: Dictionary<'_>,
    schema: Option<&str>,
    table: &str,
    with_references: bool,
) -> Result<Metadata> {
    // Saves always re-read the original dictionary query under the table lock.
    if let Dictionary::Oci(client) = conn
        && with_references
    {
        return oci::describe(client, schema, table);
    }
    let mut meta = Metadata::default();
    let current_schema;
    let schema = if let Some(owner) = schema {
        owner
    } else {
        current_schema = conn
            .query(
                "SELECT SYS_CONTEXT('USERENV','CURRENT_SCHEMA') FROM sys.dual",
                &[],
            )?
            .next()
            .transpose()?
            .ok_or(CHANGED)?
            .get::<String>(0)?;
        &current_schema
    };
    let metadata = dictionary::columns_sql(METADATA, conn.major()?);
    for row in conn.query(&metadata, &[schema, table, schema, table])? {
        let row = row?;
        meta.owner = row.get(0)?;
        meta.oid = row.get(2)?;
        let column = column(&row)?;
        if row.get::<Option<i32>>(10)? == Some(1) {
            meta.primary.insert(column.name.clone());
        }
        if row.get::<Option<i32>>(11)? == Some(1) {
            meta.unique.insert(column.name.clone());
        }
        meta.columns.insert(column.name.clone(), column);
    }
    if with_references && !meta.columns.is_empty() {
        for row in conn.query(FOREIGN_KEYS, &[&meta.owner, table])? {
            let row = row?;
            meta.references
                .entry(row.get(0)?)
                .or_default()
                .push(ForeignReference {
                    schema: row.get(1)?,
                    table: row.get(2)?,
                    column: row.get(3)?,
                    oid: row.get(4)?,
                });
        }
    }
    Ok(meta)
}

fn resolve(
    conn: Dictionary<'_>,
    schema: Option<&str>,
    table: &str,
    names: &[String],
    set: Option<&mut ResultSet>,
) -> Result<GridTarget> {
    let mut meta = describe(conn, schema, table, set.is_some())?;
    if meta.columns.is_empty() {
        return Err("A edição exige uma tabela comum acessível, sem sinônimo ou view.".into());
    }
    let mut chosen = names
        .iter()
        .map(|name| {
            let mut column = meta.columns.remove(name).ok_or(CHANGED)?;
            column.key = meta.primary.contains(name);
            Ok(column)
        })
        .collect::<Result<Vec<_>>>()?;
    if let Some(set) = set {
        set.column_keys = chosen
            .iter()
            .map(|column| ColumnKeys {
                primary: column.key,
                references: meta.references.remove(&column.name).unwrap_or_default(),
            })
            .collect();
    }
    if meta.primary.is_empty() || chosen.iter().filter(|c| c.key).count() != meta.primary.len() {
        let index = chosen
            .iter()
            .position(|c| !c.nullable && meta.unique.contains(&c.name))
            .ok_or(KEY)?;
        for (i, c) in chosen.iter_mut().enumerate() {
            c.key = i == index;
        }
    }
    Ok(GridTarget {
        oid: meta.oid,
        schema: meta.owner,
        table: table.into(),
        columns: chosen,
    })
}

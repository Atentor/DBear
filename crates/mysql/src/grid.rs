//! Identify physical columns from the protocol, not aliases. Save only
//! transactional tables with a complete, non-null key in the projection.
use crate::{Control, catalog, error, query::cells};
use database::{
    ColumnKeys, Event, ForeignReference, GridBatch, GridChange, GridColumn, GridSaved, GridTarget,
    ResultSet, SessionContext,
    mysql_sql::{quote_ident as q, single_table},
};
use mysql::{Column, Conn, Params, Row, Value, prelude::Queryable};
use std::collections::{BTreeMap, HashSet};

type Cells = Vec<Option<String>>;
const SOURCE: &str = "Para editar, consulte colunas físicas de uma única tabela do banco ativo.";
const CHANGED: &str = "A estrutura da tabela mudou. Reabra os dados antes de salvar.";
const CONFLICT: &str =
    "A linha foi alterada ou excluída por outra sessão. Atualize os dados antes de salvar.";

pub(super) fn inspect(
    conn: &mut Conn,
    context: &SessionContext,
    sql: &str,
    columns: &[Column],
    set: &mut ResultSet,
) -> Result<GridTarget, String> {
    let (schema, table) = single_table(sql).ok_or(SOURCE)?;
    let schema = schema.as_deref().unwrap_or(&context.schema);
    context.check_owner(schema)?;
    let mut names = Vec::new();
    for c in columns {
        if c.schema_str() != schema || c.org_table_str() != table || c.org_name_ref().is_empty() {
            return Err(SOURCE.into());
        }
        names.push(c.org_name_str().into_owned());
    }
    let meta = metadata(conn, schema, &table, &names, &mut set.column_keys)?;
    set.column_types = meta
        .target
        .columns
        .iter()
        .map(|c| c.data_type.clone())
        .collect();
    Ok(meta.target)
}

struct Metadata {
    target: GridTarget,
    auto: Option<usize>,
}

// A temporary table can shadow a permanent InnoDB table even when its name
// is database-qualified. INFORMATION_SCHEMA still describes the latter.
pub(crate) fn persistent_table(conn: &mut Conn, schema: &str, table: &str) -> Result<(), String> {
    let row: Row = conn
        .query_first(format!("SHOW CREATE TABLE {}.{}", q(schema), q(table)))
        .map_err(error)?
        .ok_or(CHANGED)?;
    let ddl: String = row.get_opt(1).ok_or(CHANGED)?.map_err(|_| CHANGED)?;
    if !ddl.starts_with("CREATE TABLE ") {
        return Err("As alterações da IDE exigem uma tabela permanente. Confira as tabelas temporárias da sessão.".into());
    }
    Ok(())
}

fn metadata(
    conn: &mut Conn,
    schema: &str,
    table: &str,
    names: &[String],
    keys: &mut Vec<ColumnKeys>,
) -> Result<Metadata, String> {
    if names.is_empty() || names.iter().collect::<HashSet<_>>().len() != names.len() {
        return Err(SOURCE.into());
    }
    persistent_table(conn, schema, table)?;
    let params = (schema, table);
    let engine:Option<String>=conn.exec_first("SELECT ENGINE FROM information_schema.TABLES WHERE TABLE_SCHEMA=? AND TABLE_NAME=? AND TABLE_TYPE='BASE TABLE'",params).map_err(error)?;
    if !engine.is_some_and(|e| e.eq_ignore_ascii_case("InnoDB")) {
        return Err("A edição transacional da grade requer uma tabela InnoDB.".into());
    }
    let info:Vec<(String,i32,String,String,String,String,u8)>=conn.exec(
        "SELECT COLUMN_NAME,ORDINAL_POSITION,COLUMN_TYPE,IS_NULLABLE,COLUMN_KEY,EXTRA,COLUMN_DEFAULT IS NOT NULL FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=? AND TABLE_NAME=? ORDER BY ORDINAL_POSITION",params).map_err(error)?;
    let mut auto = None;
    let mut columns = Vec::new();
    for (i, name) in names.iter().enumerate() {
        let (_, pos, ty, nullable, key, extra, default) =
            info.iter().find(|c| &c.0 == name).ok_or(CHANGED)?;
        let generated = extra.contains("VIRTUAL GENERATED") || extra.contains("STORED GENERATED");
        let identity = extra.contains("auto_increment");
        if identity {
            auto = Some(i);
        }
        keys.push(ColumnKeys {
            primary: key == "PRI",
            references: vec![],
        });
        columns.push(GridColumn {
            name: name.clone(),
            attnum: (*pos).try_into().map_err(|_| CHANGED)?,
            key: false,
            generated,
            defaulted: *default == 1 || identity || generated,
            data_type: ty.clone(),
            nullable: nullable == "YES",
        });
    }
    let refs:Vec<(String,String,String,String)>=conn.exec(
        "SELECT COLUMN_NAME,REFERENCED_TABLE_SCHEMA,REFERENCED_TABLE_NAME,REFERENCED_COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA=? AND TABLE_NAME=? AND REFERENCED_COLUMN_NAME IS NOT NULL",params).map_err(error)?;
    for (name, schema, table, column) in refs {
        if let Some(i) = names.iter().position(|c| c == &name) {
            keys[i].references.push(ForeignReference {
                oid: catalog::oid(&schema, &table),
                schema,
                table,
                column,
            });
        }
    }
    let indices:Vec<(String,Option<String>,Option<u32>,String)>=conn.exec(
        "SELECT INDEX_NAME,COLUMN_NAME,SUB_PART,NULLABLE FROM information_schema.STATISTICS WHERE TABLE_SCHEMA=? AND TABLE_NAME=? AND NON_UNIQUE=0 ORDER BY INDEX_NAME,SEQ_IN_INDEX",params).map_err(error)?;
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (index, col, prefix, nullable) in indices {
        groups
            .entry((index != "PRIMARY", index))
            .or_default()
            .push(col.filter(|_| prefix.is_none() && nullable != "YES"));
    }
    let key = groups
        .values()
        .find(|group| {
            group
                .iter()
                .all(|name| name.as_ref().is_some_and(|n| names.contains(n)))
        })
        .ok_or(
            "Inclua todas as colunas da Primary Key ou de uma chave UNIQUE sem NULL para editar.",
        )?;
    for c in &mut columns {
        c.key = key.iter().any(|n| n.as_ref() == Some(&c.name));
    }
    Ok(Metadata {
        target: GridTarget {
            oid: catalog::oid(schema, table),
            schema: schema.into(),
            table: table.into(),
            columns,
        },
        auto,
    })
}

fn parameter(col: &GridColumn, input: &Option<String>) -> Result<Value, String> {
    let Some(text) = input else {
        return Ok(Value::NULL);
    };
    let ty = col.data_type.split('(').next().unwrap_or_default();
    if matches!(
        ty,
        "binary"
            | "varbinary"
            | "blob"
            | "longblob"
            | "tinyblob"
            | "mediumblob"
            | "bit"
            | "geometry"
            | "point"
            | "linestring"
            | "polygon"
            | "multipoint"
            | "multilinestring"
            | "multipolygon"
            | "geometrycollection"
            | "vector"
    ) {
        let bad = "Use hexadecimal com prefixo 0x para valores binários.";
        let s = text.strip_prefix("0x").ok_or(bad)?;
        if !s.len().is_multiple_of(2) || !s.is_ascii() {
            return Err(bad.into());
        }
        let bytes = (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| bad))
            .collect::<Result<Vec<u8>, _>>()?;
        return Ok(Value::Bytes(bytes));
    }
    Ok(Value::from(text.as_str()))
}

struct Writer<'a> {
    meta: &'a Metadata,
    relation: String,
    fields: String,
    predicate: String,
}
impl Writer<'_> {
    fn keys(&self, row: &Cells) -> Result<Vec<Value>, String> {
        let mut key = Vec::new();
        for (i, col) in self
            .meta
            .target
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.key)
        {
            if row[i].is_none() {
                return Err(format!(
                    "Informe a chave {} para localizar a linha após a gravação.",
                    col.name
                ));
            }
            key.push(parameter(col, &row[i])?);
        }
        Ok(key)
    }
    fn lock(&self, conn: &mut Conn, row: &Cells) -> Result<Cells, String> {
        let sql = format!(
            "SELECT {} FROM {} WHERE {} LIMIT 2 FOR UPDATE",
            self.fields, self.relation, self.predicate
        );
        let rows: Vec<Row> = conn
            .exec(sql, Params::Positional(self.keys(row)?))
            .map_err(error)?;
        if rows.len() != 1 {
            return Err(CONFLICT.into());
        }
        Ok(cells(rows.into_iter().next().unwrap()))
    }
    fn apply(&self, conn: &mut Conn, change: GridChange) -> Result<Option<Cells>, String> {
        let columns = &self.meta.target.columns;
        let (original, changes, delete) = match change {
            GridChange::Insert { values } => (None, values, false),
            GridChange::Update { original, values } if !values.is_empty() => {
                (Some(original), values, false)
            }
            GridChange::Update { .. } => return Err("Atualização sem valores.".into()),
            GridChange::Delete { original } => (Some(original), vec![], true),
        };
        if let Some(row) = &original
            && (row.len() != columns.len() || self.lock(conn, row)? != *row)
        {
            return Err(CONFLICT.into());
        }
        let mut current = original
            .clone()
            .unwrap_or_else(|| vec![None; columns.len()]);
        let mut params = Vec::new();
        let mut fields = Vec::new();
        let mut seen = HashSet::new();
        for (i, value) in changes {
            let col = columns.get(i).ok_or(CHANGED)?;
            if col.generated || !seen.insert(i) {
                return Err("Coluna gerada ou repetida na alteração.".into());
            }
            params.push(parameter(col, &value)?);
            fields.push(q(&col.name));
            current[i] = value;
        }
        let sql = if let Some(row) = &original {
            params.extend(self.keys(row)?);
            if delete {
                format!("DELETE FROM {} WHERE {}", self.relation, self.predicate)
            } else {
                format!(
                    "UPDATE {} SET {} WHERE {}",
                    self.relation,
                    fields
                        .iter()
                        .map(|s| format!("{s}=?"))
                        .collect::<Vec<_>>()
                        .join(","),
                    self.predicate
                )
            }
        } else {
            format!(
                "INSERT INTO {} ({}) VALUES ({})",
                self.relation,
                fields.join(","),
                vec!["?"; fields.len()].join(",")
            )
        };
        conn.exec_drop(sql, Params::Positional(params))
            .map_err(error)?;
        if conn.warnings() > 0 {
            return Err(
                "O MySQL retornou avisos na gravação. Confira tipos, tamanhos e restrições.".into(),
            );
        }
        if conn.affected_rows() > 1 || (delete || original.is_none()) && conn.affected_rows() != 1 {
            return Err(CONFLICT.into());
        }
        if delete {
            return Ok(None);
        }
        if original.is_none()
            && let Some(i) = self.meta.auto
            && conn.last_insert_id() != 0
        {
            current[i] = Some(conn.last_insert_id().to_string());
        }
        self.lock(conn, &current).map(Some)
    }
}

fn write(
    conn: &mut Conn,
    batch: GridBatch,
    control: &Control,
) -> Result<Vec<Option<Cells>>, String> {
    let target = batch.target;
    let names = target
        .columns
        .iter()
        .map(|c| c.name.clone())
        .collect::<Vec<_>>();
    let relation = format!("{}.{}", q(&target.schema), q(&target.table));
    let fields = names.iter().map(|s| q(s)).collect::<Vec<_>>().join(",");
    if names.is_empty() || batch.changes.is_empty() {
        return Err("Nenhuma alteração para salvar.".into());
    }
    // Hold a metadata lock while checking the current structure and writing.
    conn.query_drop(format!(
        "SELECT {fields} FROM {relation} LIMIT 0 FOR UPDATE"
    ))
    .map_err(error)?;
    let meta = metadata(conn, &target.schema, &target.table, &names, &mut Vec::new())?;
    if target != meta.target {
        return Err(CHANGED.into());
    }
    let predicate = target
        .columns
        .iter()
        .filter(|c| c.key)
        .map(|c| format!("{}=?", q(&c.name)))
        .collect::<Vec<_>>()
        .join(" AND ");
    let writer = Writer {
        meta: &meta,
        relation,
        fields,
        predicate,
    };
    let mut rows = Vec::new();
    let mut bytes = 0;
    for (i, change) in batch.changes.into_iter().enumerate() {
        control.check()?;
        let row = writer
            .apply(conn, change)
            .map_err(|e| format!("Alteração {} · {e}", i + 1))?;
        if let Some(row) = &row {
            bytes += row.iter().flatten().map(String::len).sum::<usize>()
                + row.len() * size_of::<Option<String>>();
            if bytes > database::ReadBudget::query_limit() {
                return Err("Divida o lote em partes menores.".into());
            }
        }
        rows.push(row);
    }
    Ok(rows)
}

pub(super) fn save(
    conn: &mut Conn,
    batch: GridBatch,
    autocommit: bool,
    control: &Control,
) -> Result<Event, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let savepoint = format!(
        "DBEAR_GRID_{}_{}",
        conn.connection_id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let existing = conn.in_transaction();
    let commit = !existing && conn.autocommit() && autocommit;
    if existing {
        conn.query_drop(format!("SAVEPOINT {savepoint}"))
            .map_err(error)?;
    } else {
        conn.query_drop("START TRANSACTION").map_err(error)?;
    }
    let result = write(conn, batch, control);
    // Never interrupt COMMIT or recovery with a late cancellation.
    control.finish();
    let rows = match result.and_then(|rows| control.check().map(|()| rows)) {
        Ok(rows) => rows,
        Err(e) => {
            let rollback = if existing {
                conn.query_drop(format!("ROLLBACK TO SAVEPOINT {savepoint}"))
                    .and_then(|_| conn.query_drop(format!("RELEASE SAVEPOINT {savepoint}")))
            } else {
                conn.query_drop("ROLLBACK")
            };
            return match rollback {
                Ok(()) => Err(e),
                Err(why) => Ok(Event::GridSaveUncertain(format!(
                    "{e} Não foi possível confirmar a reversão. {}",
                    error(why)
                ))),
            };
        }
    };
    let finish = if existing {
        conn.query_drop(format!("RELEASE SAVEPOINT {savepoint}"))
    } else if commit {
        conn.query_drop("COMMIT")
    } else {
        Ok(())
    };
    if let Err(e) = finish {
        return Ok(Event::GridSaveUncertain(format!(
            "Confira o resultado no servidor antes de repetir. {}",
            error(e)
        )));
    }
    Ok(Event::GridSaved(GridSaved {
        rows,
        in_transaction: conn.in_transaction(),
    }))
}

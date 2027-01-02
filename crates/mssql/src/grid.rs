//! Identify physical columns via SQL Server, not aliases. Save only
//! transactional tables with a complete, non-null key in the projection.
use crate::Client;
use crate::{
    Control,
    query::{bound_rows, controlled_rows, rows},
};
use database::{
    ColumnKeys, Event, ForeignReference, GridBatch, GridChange, GridColumn, GridSaved, GridTarget,
    ResultSet, SessionContext,
    mssql_sql::{quote_ident as q, single_table},
};
use std::collections::{BTreeMap, HashSet};

type Cells = Vec<Option<String>>;
const SOURCE: &str = "Para editar, consulte colunas físicas de uma única tabela do banco ativo.";
const CHANGED: &str = "A estrutura da tabela mudou. Reabra os dados antes de salvar.";
const CONFLICT: &str =
    "A linha foi alterada ou excluída por outra sessão. Atualize os dados antes de salvar.";

pub(super) async fn inspect(
    conn: &mut Client,
    context: &SessionContext,
    sql: &str,
    params: usize,
    set: &mut ResultSet,
) -> Result<GridTarget, String> {
    let (requested_schema, candidate) = single_table(sql).ok_or(SOURCE)?;
    let def = (1..=params)
        .map(|i| format!("@P{i} nvarchar(max)"))
        .collect::<Vec<_>>()
        .join(",");
    let desc=bound_rows(conn,"SELECT source_schema,source_table,source_column,source_database,source_server,DB_NAME(),USER_NAME(),SUSER_SNAME()
        FROM sys.dm_exec_describe_first_result_set(@P1,@P2,1) WHERE is_hidden=0 ORDER BY column_ordinal",
        &[Some(sql.into()),(!def.is_empty()).then_some(def)]).await?;
    let first = desc.rows.first().ok_or(SOURCE)?;
    let schema = first[0].as_deref().ok_or(SOURCE)?;
    let table = first[1].as_deref().ok_or(SOURCE)?;
    context.check_owner(schema)?;
    if desc.rows.len() != set.columns.len()
        || !table.eq_ignore_ascii_case(&candidate)
        || requested_schema
            .as_ref()
            .is_some_and(|s| !s.eq_ignore_ascii_case(schema))
        || first[5].as_ref() != Some(&context.database)
        || first[6] != context.effective_role
        || first[7].as_ref() != Some(&context.user)
    {
        return Err(SOURCE.into());
    }
    let mut names = Vec::new();
    for r in &desc.rows {
        if r[..2] != first[..2] || r[3].as_ref() != Some(&context.database) || r[4].is_some() {
            return Err(SOURCE.into());
        }
        names.push(r[2].clone().ok_or(SOURCE)?);
    }
    let (target, _) = metadata(conn, schema, table, &names, &mut set.column_keys).await?;
    set.column_types = target.columns.iter().map(|c| c.data_type.clone()).collect();
    Ok(target)
}

struct Encoding {
    collation: String,
    bytes: i32,
}

async fn metadata(
    conn: &mut Client,
    schema: &str,
    table: &str,
    names: &[String],
    keys: &mut Vec<ColumnKeys>,
) -> Result<(GridTarget, Vec<Option<Encoding>>), String> {
    let data=bound_rows(conn,"SELECT t.object_id,c.name,c.column_id,TYPE_NAME(c.system_type_id),c.is_nullable,
        CASE WHEN c.is_identity=1 OR c.is_computed=1 OR c.generated_always_type<>0 OR c.system_type_id=189 THEN 1 ELSE 0 END,
        c.default_object_id, c.is_masked, c.encryption_type, c.max_length, c.precision, c.scale,
        c.is_hidden, c.is_column_set, c.is_filestream, c.collation_name
        FROM sys.tables t JOIN sys.columns c ON c.object_id=t.object_id
        WHERE SCHEMA_NAME(t.schema_id)=@P1 AND t.name=@P2 AND t.is_memory_optimized=0",
        &[Some(schema.into()),Some(table.into())]).await?;
    let oid: u32 = data
        .rows
        .first()
        .and_then(|r| r[0].as_ref()?.parse().ok())
        .ok_or(SOURCE)?;
    let get = |s: &Option<String>| s.clone().unwrap_or_default();
    let mut cols = vec![];
    let mut encodings = vec![];
    let mut seen = HashSet::new();
    for name in names {
        let r = data
            .rows
            .iter()
            .find(|r| r[1].as_ref() == Some(name))
            .ok_or(CHANGED)?;
        if !seen.insert(name)
            || get(&r[7]) == "1"
            || r[8].is_some()
            || r[12..15].iter().any(|v| v.as_deref() == Some("1"))
        {
            return Err(SOURCE.into());
        }
        // These attributes can change without changing column_id or object_id.
        // Retain them in GridTarget so stale edits cannot be silently rounded.
        let base = r[3].as_deref().ok_or(SOURCE)?;
        encodings.push(if matches!(base, "varchar" | "char" | "text") {
            Some(Encoding {
                // COLLATE accepts a literal collation name, not [identifiers].
                collation: r[15]
                    .as_ref()
                    .filter(|name| {
                        !name.is_empty()
                            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    })
                    .ok_or(SOURCE)?
                    .clone(),
                bytes: if base == "text" {
                    -1
                } else {
                    get(&r[9]).parse().map_err(|_| CHANGED)?
                },
            })
        } else {
            None
        });
        let data_type = match base {
            "decimal" | "numeric" => format!("{base}({},{})", get(&r[10]), get(&r[11])),
            "time" | "datetime2" | "datetimeoffset" => format!("{base}({})", get(&r[11])),
            "float" => format!("{base}({})", get(&r[10])),
            "binary" | "varbinary" | "char" | "varchar" | "nchar" | "nvarchar" => {
                let bytes = get(&r[9]).parse::<i32>().map_err(|_| CHANGED)?;
                let width = if bytes < 0 {
                    "max".into()
                } else if base.starts_with('n') {
                    (bytes / 2).to_string()
                } else {
                    bytes.to_string()
                };
                format!("{base}({width})")
            }
            _ => base.to_owned(),
        };
        cols.push(GridColumn {
            name: name.clone(),
            attnum: get(&r[2]).parse().map_err(|_| CHANGED)?,
            key: false,
            generated: get(&r[5]) == "1",
            defaulted: get(&r[6]) != "0",
            data_type,
            nullable: get(&r[4]) == "1",
        });
    }
    keys.clear();
    keys.resize_with(cols.len(), ColumnKeys::default);
    let mut indexes = BTreeMap::<(bool, i32), Vec<String>>::new();
    let meta=rows(conn,&format!("SELECT i.is_primary_key,i.index_id,COL_NAME(i.object_id,c.column_id)
        FROM sys.indexes i JOIN sys.index_columns c ON c.object_id=i.object_id AND c.index_id=i.index_id
        WHERE i.object_id={oid} AND i.is_unique=1 AND i.is_disabled=0 AND i.is_hypothetical=0 AND i.has_filter=0 AND c.key_ordinal>0")).await?;
    for r in meta.rows {
        let pk = get(&r[0]) == "1";
        let name = get(&r[2]);
        if pk && let Some(i) = names.iter().position(|s| s == &name) {
            keys[i].primary = true;
        }
        indexes
            .entry((!pk, get(&r[1]).parse().map_err(|_| CHANGED)?))
            .or_default()
            .push(name);
    }
    for r in rows(conn,&format!("SELECT COL_NAME(parent_object_id,parent_column_id),referenced_object_id,
        OBJECT_SCHEMA_NAME(referenced_object_id),OBJECT_NAME(referenced_object_id),COL_NAME(referenced_object_id,referenced_column_id)
        FROM sys.foreign_key_columns WHERE parent_object_id={oid}")).await?.rows{
        if let Some(i)=names.iter().position(|s|Some(s)==r[0].as_ref()) && r[2..].iter().all(Option::is_some){
            keys[i].references.push(ForeignReference{oid:get(&r[1]).parse().map_err(|_|CHANGED)?,schema:get(&r[2]),table:get(&r[3]),column:get(&r[4])});
        }
    }
    let key = indexes
        .values()
        .find(|key| {
            key.iter()
                .all(|n| cols.iter().any(|c| &c.name == n && !c.nullable))
        })
        .ok_or(
            "Inclua uma chave primária ou única completa e não anulável para editar os dados.",
        )?;
    for c in &mut cols {
        c.key = key.contains(&c.name);
    }
    Ok((
        GridTarget {
            oid,
            schema: schema.into(),
            table: table.into(),
            columns: cols,
        },
        encodings,
    ))
}

fn param(c: &GridColumn, i: usize) -> String {
    let base = c.data_type.split('(').next().unwrap_or_default();
    match base {
        "binary" | "varbinary" | "image" | "timestamp" => {
            format!("CONVERT(varbinary(max),@P{i},1)")
        }
        "date" | "datetime" | "datetime2" | "datetimeoffset" | "smalldatetime" | "time" => {
            format!("CONVERT({base},@P{i},121)")
        }
        _ => format!("@P{i}"),
    }
}

struct Writer<'a> {
    control: &'a Control,
    encodings: Vec<Option<Encoding>>,
    target: &'a GridTarget,
    table: String,
    fields: String,
}
impl Writer<'_> {
    async fn apply(&self, conn: &mut Client, change: GridChange) -> Result<Option<Cells>, String> {
        let cols = &self.target.columns;
        let (old, values) = match change {
            GridChange::Insert { values } => (None, Some(values)),
            GridChange::Update { original, values } => (Some(original), Some(values)),
            GridChange::Delete { original } => (Some(original), None),
        };
        let mut binds = vec![];
        let mut where_sql = String::new();
        if let Some(original) = &old {
            if original.len() != cols.len() {
                return Err(CHANGED.into());
            }
            let mut preds = vec![];
            for (i, c) in cols.iter().enumerate().filter(|(_, c)| c.key) {
                binds.push(original[i].clone());
                preds.push(format!("{}={}", q(&c.name), param(c, binds.len())));
            }
            where_sql = format!(" WHERE {}", preds.join(" AND "));
            let lock = format!(
                "SELECT {} FROM {} AS d WITH(UPDLOCK,HOLDLOCK){}",
                self.fields, self.table, where_sql
            );
            let found = controlled_rows(conn, &lock, &binds, self.control).await?;
            if found.rows.as_slice() != std::slice::from_ref(original) {
                return Err(CONFLICT.into());
            }
        }
        let Some(values) = values else {
            let result = controlled_rows(
                conn,
                &format!("DELETE FROM {0}{1}; SELECT @@ROWCOUNT,CASE WHEN EXISTS(SELECT 1 FROM {0}{1}) THEN 1 ELSE 0 END", self.table, where_sql),
                &binds,
                self.control,
            )
            .await?;
            if !result
                .rows
                .first()
                .is_some_and(|r| r[0].as_deref() == Some("1") && r[1].as_deref() == Some("0"))
            {
                return Err(CONFLICT.into());
            }
            return Ok(None);
        };
        let mut names = vec![];
        let mut fields = vec![];
        let mut checks = String::new();
        let mut seen = HashSet::new();
        for (i, v) in values {
            let c = cols
                .get(i)
                .filter(|c| !c.generated && seen.insert(i))
                .ok_or(CHANGED)?;
            if let Some(text) = &v {
                database::mssql_sql::validate_cell(&c.data_type, text)
                    .map_err(|why| format!("Coluna {} · {why}", c.name))?;
                // The varchar code page belongs to the destination column,
                // not the database. A lossy conversion can otherwise succeed.
                if let Some(enc) = &self.encodings[i] {
                    let p = binds.len() + 1;
                    let encoded = format!("CONVERT(varchar(max),@P{p} COLLATE {})", enc.collation);
                    let width = if enc.bytes > 0 {
                        format!(" OR DATALENGTH({encoded})>{}", enc.bytes)
                    } else {
                        String::new()
                    };
                    checks.push_str(&format!(
                        "IF CONVERT(varbinary(max),CONVERT(nvarchar(max),{encoded}))<>CONVERT(varbinary(max),@P{p}){width} BEGIN RAISERROR(N'A codificação ou o tamanho da coluna {} não preserva o texto.',16,1); RETURN; END; ",
                        i+1));
                }
            }
            binds.push(v);
            fields.push(param(c, binds.len()));
            names.push(q(&c.name));
        }
        // OUTPUT INTO also works when DML triggers are enabled. Re-read after
        // triggers and defaults, including generated identities and rowversion.
        let mut ids = vec![];
        let mut output = vec![];
        let mut join = vec![];
        for (i, c) in cols.iter().enumerate().filter(|(_, c)| c.key) {
            ids.push(format!("k{i} sql_variant"));
            output.push(format!("inserted.{}", q(&c.name)));
            join.push(format!("CONVERT(sql_variant,d.{})=k.k{i}", q(&c.name)));
        }
        let capture = format!("OUTPUT {} INTO @changed", output.join(","));
        let dml = if old.is_some() {
            if names.is_empty() {
                return Err("Nenhuma alteração para salvar.".into());
            }
            let updates = names
                .iter()
                .zip(&fields)
                .map(|(n, p)| format!("{n}={p}"))
                .collect::<Vec<_>>()
                .join(",");
            format!("UPDATE {} SET {updates} {capture}{where_sql}", self.table)
        } else if names.is_empty() {
            format!("INSERT INTO {} {capture} DEFAULT VALUES", self.table)
        } else {
            format!(
                "INSERT INTO {} ({}) {capture} VALUES ({})",
                self.table,
                names.join(","),
                fields.join(",")
            )
        };
        let sql = format!(
            "{checks}DECLARE @changed TABLE ({}); {dml}; SELECT {} FROM {} AS d JOIN @changed AS k ON {}",
            ids.join(","),
            self.fields,
            self.table,
            join.join(" AND ")
        );
        let mut found = controlled_rows(conn, &sql, &binds, self.control).await?;
        if found.rows.len() != 1 {
            return Err(CONFLICT.into());
        }
        Ok(found.rows.pop())
    }
}

pub(super) async fn save(
    conn: &mut Client,
    batch: GridBatch,
    autocommit: bool,
    control: &Control,
) -> Result<Event, String> {
    let t = &batch.target;
    let names = t.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
    let table = format!("{}.{}", q(&t.schema), q(&t.table));
    let fields = names
        .iter()
        .map(|s| format!("d.{}", q(s)))
        .collect::<Vec<_>>()
        .join(",");
    let state = rows(
        conn,
        "SELECT CASE WHEN @@TRANCOUNT=0 THEN 0 ELSE XACT_STATE() END,2 & @@OPTIONS",
    )
    .await?;
    let status = state.rows.first().ok_or(CHANGED)?;
    let existing = match status[0].as_deref() {
        Some("0") => false,
        Some("1") => true,
        _ => return Err("Reverta a transação inválida antes de salvar.".into()),
    };
    let commit = !existing && autocommit && status[1].as_deref() == Some("0");
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let savepoint = format!(
        "dbear_grid_{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    if existing {
        rows(conn, &format!("SAVE TRANSACTION {savepoint}")).await?;
    } else if status[1].as_deref() == Some("0") {
        rows(conn, "BEGIN TRANSACTION").await?;
    } else {
        rows(conn, "SELECT TOP (0) name FROM sys.tables").await?;
    }
    let operation = async {
        control.check()?;
        let (live, encodings) = metadata(conn, &t.schema, &t.table, &names, &mut vec![]).await?;
        if live != *t {
            return Err(CHANGED.to_owned());
        }
        let writer = Writer {
            control,
            target: t,
            table,
            fields,
            encodings,
        };
        let mut saved = vec![];
        for change in batch.changes {
            control.check()?;
            saved.push(writer.apply(conn, change).await?);
        }
        control.check()?;
        Ok(saved)
    }
    .await;
    let saved = match operation {
        Ok(saved) => saved,
        Err(e) => {
            let undo = if existing {
                format!("ROLLBACK TRANSACTION {savepoint}")
            } else {
                "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION".into()
            };
            if let Err(why) = rows(conn, &undo).await {
                return Ok(Event::GridSaveUncertain(format!(
                    "{e}\nFalha ao reverter a grade. Confira a transação. {why}"
                )));
            }
            return Err(e);
        }
    };
    if commit && let Err(e) = rows(conn, "COMMIT TRANSACTION").await {
        return Ok(Event::GridSaveUncertain(format!(
            "Não foi possível confirmar a gravação. Atualize a grade. {e}"
        )));
    }
    Ok(Event::GridSaved(GridSaved {
        rows: saved,
        in_transaction: !commit,
    }))
}

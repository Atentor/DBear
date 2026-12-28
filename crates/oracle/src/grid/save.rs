use super::{CHANGED, resolve};
use crate::{Failure, Operation, Result, values};
use database::{GridBatch, GridChange, GridColumn, GridSaved, GridTarget};
use oracledb::{Connection, OracleNumber, OracleTimestamp, ToDbValue};
use std::collections::HashSet;

const CONFLICT: &str = "Conflito ao salvar. A linha foi alterada, excluída ou deixou de estar acessível. Recarregue os dados.";

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(crate) fn transaction_open(conn: &Connection) -> Result<bool> {
    // Explicit FALSE prevents this probe from creating its own transaction.
    let row = conn
        .execute(
            "BEGIN :id := SYS.DBMS_TRANSACTION.LOCAL_TRANSACTION_ID(FALSE); END;",
            &[&" ".repeat(128)],
        )?
        .out_bind_data();
    Ok(row.get::<Option<&str>>(0)?.is_some())
}

pub(crate) fn apply(conn: &Connection, batch: GridBatch, op: &Operation) -> Result<GridSaved> {
    if batch.changes.is_empty() || !batch.target.columns.iter().any(|c| c.key) {
        return Err("Lote sem alterações ou chave de edição.".into());
    }
    let in_transaction = transaction_open(conn)?;
    // Oracle replaces an older savepoint of the same name. Keep the identifier
    // short enough for Oracle 12 and unique even across repeated grid saves.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let point = format!("dbear_{:x}", nonce as u64);
    if in_transaction {
        conn.execute(&format!("SAVEPOINT {point}"), &[])?;
    }
    let result = save(conn, &batch, op).and_then(|rows| {
        op.check()?;
        if !in_transaction && let Err(err) = conn.commit() {
            let unknown = err.db_error_code().is_none();
            let error = Failure::from(err);
            if unknown || error.disconnected() {
                return Err(Failure::Uncertain(format!("Não foi possível confirmar o COMMIT da grade. Verifique os dados antes de repetir. {error}")));
            }
            return Err(error);
        }
        Ok(GridSaved { rows, in_transaction })
    });
    if let Err(ref error) = result
        && !matches!(error, Failure::Uncertain(_))
    {
        let undo = if in_transaction {
            conn.execute(&format!("ROLLBACK TO SAVEPOINT {point}"), &[])
                .map(|_| ())
        } else {
            conn.rollback()
        };
        if let Err(err) = undo {
            return Err(Failure::Uncertain(format!(
                "{error} Não foi possível confirmar a reversão do lote. {err}"
            )));
        }
    }
    result
}

type SavedRow = Option<Vec<Option<String>>>;

fn save(conn: &Connection, batch: &GridBatch, op: &Operation) -> Result<Vec<SavedRow>> {
    let target = &batch.target;
    let relation = format!("{}.{}", quote(&target.schema), quote(&target.table));
    let names = target
        .columns
        .iter()
        .map(|c| c.name.clone())
        .collect::<Vec<_>>();
    op.check()?;
    conn.execute(
        &format!("LOCK TABLE {relation} IN ROW EXCLUSIVE MODE NOWAIT"),
        &[],
    )?;
    if resolve(conn, Some(&target.schema), &target.table, &names, None)? != *target {
        return Err(CHANGED.into());
    }
    let fields = names
        .iter()
        .map(|name| quote(name))
        .collect::<Vec<_>>()
        .join(", ");
    let mut rows = Vec::with_capacity(batch.changes.len());
    for (index, change) in batch.changes.iter().enumerate() {
        op.check()?;
        match write(conn, target, &relation, &fields, change) {
            Ok(row) => rows.push(row),
            Err(e) if e.disconnected() => return Err(e),
            Err(e) => return Err(format!("Alteração {}. {e}", index + 1).into()),
        }
    }
    Ok(rows)
}

fn timestamp(value: &str) -> Result<OracleTimestamp> {
    const INVALID: &str = "Data inválida. Use AAAA-MM-DD ou AAAA-MM-DDTHH:MM:SS.";
    let (value, utc) = value
        .strip_suffix('Z')
        .map_or((value, false), |s| (s, true));
    let (date, time) = value.split_once(['T', ' ']).unwrap_or((value, "00:00:00"));
    let (y, rest) = date.split_once('-').ok_or(INVALID)?;
    let (month, day) = rest.split_once('-').ok_or(INVALID)?;
    let (hour, rest) = time.split_once(':').ok_or(INVALID)?;
    let (minute, seconds) = rest.split_once(':').ok_or(INVALID)?;
    let (second, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    if fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err(INVALID.into());
    }
    let nanos = format!("{fraction:0<9}").parse().map_err(|_| INVALID)?;
    let constructor = if utc {
        OracleTimestamp::new_utc_timestamp
    } else {
        OracleTimestamp::new_timestamp
    };
    Ok(constructor(
        y.parse().map_err(|_| INVALID)?,
        month.parse().map_err(|_| INVALID)?,
        day.parse().map_err(|_| INVALID)?,
        hour.parse().map_err(|_| INVALID)?,
        minute.parse().map_err(|_| INVALID)?,
        second.parse().map_err(|_| INVALID)?,
        nanos,
    )?)
}

type Param = Box<dyn ToDbValue>;

fn bind(column: &GridColumn, text: Option<&str>) -> Result<Param> {
    let Some(text) = text else {
        return Ok(Box::new(None::<String>));
    };
    let kind = column.data_type.split('(').next().unwrap();
    Ok(match kind {
        "NUMBER" | "FLOAT" => Box::new(text.parse::<OracleNumber>()?),
        "DATE" | "TIMESTAMP" | "TIMESTAMP WITH TIME ZONE" | "TIMESTAMP WITH LOCAL TIME ZONE" => {
            Box::new(timestamp(text)?)
        }
        "BOOLEAN" => Box::new(
            text.to_ascii_lowercase()
                .parse::<bool>()
                .map_err(|_| "Use true ou false.")?,
        ),
        "RAW" | "BLOB" => {
            if !text.is_ascii() || text.len() % 2 != 0 {
                return Err("O valor binário deve ser hexadecimal.".into());
            }
            Box::new(
                (0..text.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(|_| "Valor hexadecimal inválido.")?,
            )
        }
        "BINARY_FLOAT" => Box::new(text.parse::<f32>().map_err(|_| "Número inválido.")?),
        "BINARY_DOUBLE" => Box::new(text.parse::<f64>().map_err(|_| "Número inválido.")?),
        "VARCHAR2" | "CHAR" | "NCHAR" | "NVARCHAR2" | "CLOB" | "NCLOB" => Box::new(text.to_owned()),
        _ => return Err(format!("A edição de {} requer um comando SQL.", column.data_type).into()),
    })
}

fn refs(params: &[Param]) -> Vec<&dyn ToDbValue> {
    params.iter().map(|p| p.as_ref()).collect()
}

// Lock by verified key, compare all projected values exactly in the same
// representation shown to the user, then write by the locked ROWID only.
fn lock(
    conn: &Connection,
    target: &GridTarget,
    relation: &str,
    fields: &str,
    original: &[Option<String>],
) -> Result<String> {
    if original.len() != target.columns.len() {
        return Err(CHANGED.into());
    }
    let mut params = Vec::new();
    let mut predicates = Vec::new();
    for (c, cell) in target.columns.iter().zip(original).filter(|(c, _)| c.key) {
        params.push(bind(c, Some(cell.as_deref().ok_or(CONFLICT)?))?);
        predicates.push(format!("{} = :{}", quote(&c.name), params.len()));
    }
    let sql = format!(
        "SELECT ROWID, {fields} FROM {relation} WHERE {} FOR UPDATE NOWAIT",
        predicates.join(" AND ")
    );
    let mut cursor = conn
        .statement(&sql)?
        .fetch_lobs()
        .build()?
        .query(&refs(&params))?;
    let row = cursor.next().transpose()?.ok_or(CONFLICT)?;
    let rowid = row.get(0)?;
    if cursor.next().transpose()?.is_some() || &values::row(row)?[1..] != original {
        return Err(CONFLICT.into());
    }
    Ok(rowid)
}

fn write(
    conn: &Connection,
    target: &GridTarget,
    relation: &str,
    fields: &str,
    change: &GridChange,
) -> Result<SavedRow> {
    let (rowid, edits) = match change {
        GridChange::Insert { values } => (None, values),
        GridChange::Update { original, values } => (
            Some(lock(conn, target, relation, fields, original)?),
            values,
        ),
        GridChange::Delete { original } => {
            let rowid = lock(conn, target, relation, fields, original)?;
            let sql = format!("DELETE FROM {relation} WHERE ROWID = CHARTOROWID(:1)");
            if conn.execute(&sql, &[&rowid])?.rows_affected() != 1 {
                return Err(CONFLICT.into());
            }
            return Ok(None);
        }
    };
    let mut names = Vec::new();
    let mut params: Vec<Param> = Vec::new();
    let mut seen = HashSet::new();
    for (index, text) in edits {
        let col = target.columns.get(*index).ok_or(CHANGED)?;
        if !seen.insert(index) || col.generated {
            return Err("Coluna gerada ou repetida no lote.".into());
        }
        names.push(quote(&col.name));
        params.push(bind(col, text.as_deref())?);
    }
    let sql = if let Some(rowid) = rowid {
        if names.is_empty() {
            return Err("Nenhuma coluna para atualizar.".into());
        }
        let updates = names
            .iter()
            .enumerate()
            .map(|(i, name)| format!("{name} = :{}", i + 1))
            .collect::<Vec<_>>();
        params.push(Box::new(rowid));
        format!(
            "UPDATE {relation} SET {} WHERE ROWID = CHARTOROWID(:{})",
            updates.join(", "),
            params.len()
        )
    } else {
        let expressions = if names.is_empty() {
            let first = target
                .columns
                .iter()
                .find(|c| !c.generated)
                .ok_or("Nenhuma coluna disponível para inserir.")?;
            names.push(quote(&first.name));
            "DEFAULT".to_string()
        } else {
            (1..=params.len())
                .map(|i| format!(":{i}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            "INSERT INTO {relation} ({}) VALUES ({expressions})",
            names.join(", ")
        )
    };
    let sql = format!("{sql} RETURNING ROWID INTO :out_rowid");
    params.push(Box::new(" ".repeat(18)));
    let mut result = conn.execute(&sql, &refs(&params))?;
    if result.rows_affected() != 1 {
        return Err(CONFLICT.into());
    }
    let rowid: String = result.returned_data().first().ok_or(CONFLICT)?.get(0)?;
    let sql = format!("SELECT {fields} FROM {relation} WHERE ROWID = CHARTOROWID(:1)");
    let row = conn
        .statement(&sql)?
        .fetch_lobs()
        .build()?
        .query_row(&[&rowid])?;
    Ok(Some(values::row(row)?))
}

#[test]
fn date_and_timestamp_binds_are_independent_of_nls() {
    assert_eq!(
        timestamp("2024-02-29").unwrap().to_string(),
        "2024-02-29T00:00:00"
    );
    assert_eq!(
        timestamp("2025-12-02 01:02:03.42Z").unwrap().to_string(),
        "2025-12-02T01:02:03.420000000Z"
    );
    assert!(timestamp("abc").is_err());
    assert!(timestamp("2025-12-02 01:02:03.1234567890").is_err());
    assert_eq!(quote("A\"B"), "\"A\"\"B\"");
}

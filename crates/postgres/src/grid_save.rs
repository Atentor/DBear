//! A grid save always runs on the connection that produced the result.
use super::{describe, grid_source};
use bytes::BytesMut;
use database::{GridBatch, GridChange, GridSaved, GridTarget, OperationStatus};
use std::collections::HashSet;
use std::fmt;
use std::sync::Mutex;
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{Client, Statement};

const STALE: &str = "A estrutura ou a chave da tabela mudou. Recarregue os dados antes de salvar.";
const CONFLICT: &str = "Conflito ao salvar. A linha foi alterada, excluída ou não está acessível. Recarregue os dados.";
const RELEASE: &str = "RELEASE SAVEPOINT restgo_grid_save";
const UNDO: &str = "ROLLBACK TO SAVEPOINT restgo_grid_save; RELEASE SAVEPOINT restgo_grid_save";
const CANCELED: &str = "Cancelamento solicitado para o lote.";

#[derive(Clone, Copy, Default, PartialEq)]
enum Phase {
    #[default]
    Preparing,
    Applying,
    Canceled,
    Undoing,
    Confirming,
}

/// The UI can request cancellation up to the instant the worker claims the
/// commit. A late request can neither interrupt COMMIT nor undo a savepoint.
#[derive(Default)]
pub(super) struct Control(Mutex<Phase>);

impl Control {
    pub fn status(&self) -> OperationStatus {
        let phase = *self.0.lock().unwrap();
        let message = match phase {
            Phase::Preparing => "Preparando a gravação…",
            Phase::Applying => "Aplicando alterações e aguardando os bloqueios necessários…",
            Phase::Canceled => "Cancelamento solicitado. Aguarde a reversão do lote…",
            Phase::Undoing => "Aguardando a confirmação da reversão…",
            Phase::Confirming => "Confirmando o lote. Aguarde o resultado do servidor…",
        };
        OperationStatus {
            message: message.into(),
            can_cancel: matches!(phase, Phase::Preparing | Phase::Applying),
        }
    }

    /// Send a backend interrupt only inside the protected write, never while
    /// probing a user's transaction or creating its savepoint.
    pub fn cancel(&self) -> bool {
        let mut phase = self.0.lock().unwrap();
        let interrupt = *phase == Phase::Applying;
        if interrupt || *phase == Phase::Preparing {
            *phase = Phase::Canceled;
        }
        interrupt
    }

    pub fn canceled(&self) -> bool {
        *self.0.lock().unwrap() == Phase::Canceled
    }

    fn finish<T>(&self, result: Result<T, String>) -> Result<T, String> {
        let mut phase = self.0.lock().unwrap();
        let result = if *phase == Phase::Canceled {
            Err(CANCELED.to_owned())
        } else {
            result
        };
        *phase = if result.is_ok() {
            Phase::Confirming
        } else {
            Phase::Undoing
        };
        result
    }
}

pub(super) enum SaveError {
    Rejected(String),
    Uncertain(String),
}

impl From<String> for SaveError {
    fn from(message: String) -> Self {
        Self::Rejected(message)
    }
}

// The driver doesn't expose ReadyForQuery's transaction status. A transaction
// ID survives a protocol Sync only in an explicit transaction. Probe it in two
// separate requests on this exclusively owned session so SAVEPOINT is never
// sent in autocommit and our COMMIT cannot include an existing transaction.
async fn transaction_open(client: &Client) -> Result<bool, String> {
    let assigned = client
        .query_typed_one("SELECT pg_catalog.txid_current()", &[])
        .await
        .map_err(describe)?
        .get::<_, i64>(0);
    let current = client
        .query_typed_one("SELECT pg_catalog.txid_current_if_assigned()", &[])
        .await
        .map_err(describe)?
        .get::<_, Option<i64>>(0);
    match current {
        None => Ok(false),
        Some(id) if id == assigned => Ok(true),
        _ => Err("A sessão mudou durante a gravação. Nenhuma alteração foi enviada.".into()),
    }
}

pub(super) async fn apply(
    client: &Client,
    batch: GridBatch,
    control: &Control,
    autocommit: bool,
) -> Result<GridSaved, SaveError> {
    if batch.changes.is_empty() {
        return Err(SaveError::Rejected("Não há alterações para salvar.".into()));
    }
    if control.canceled() {
        return Err(SaveError::Rejected(
            "Gravação cancelada antes do envio.".into(),
        ));
    }
    let write = |in_transaction| async move {
        {
            let mut phase = control.0.lock().unwrap();
            if *phase == Phase::Canceled {
                return Err(CANCELED.to_owned());
            }
            *phase = Phase::Applying;
        }
        control.finish(bounded_save(client, &batch, control, in_transaction).await)
    };
    let (rows, in_transaction) = transact(client, autocommit, write).await?;
    Ok(GridSaved {
        rows,
        in_transaction,
    })
}

/// Keep the identity check and the write under the same lock, without
/// committing or rolling back any changes made by the user before the save.
pub(super) async fn transact<T, F: Future<Output = Result<T, String>>>(
    client: &Client,
    autocommit: bool,
    write: impl FnOnce(bool) -> F,
) -> Result<(T, bool), SaveError> {
    let open = transaction_open(client).await?;
    if !open {
        client.batch_execute("BEGIN").await.map_err(describe)?;
    }
    // In manual mode even the first batch belongs to a user transaction.
    let in_transaction = open || !autocommit;
    // PostgreSQL stacks savepoints with identical names. Releasing our own
    // exposes a pre-existing one without altering the user's transaction.
    if in_transaction {
        client
            .batch_execute("SAVEPOINT restgo_grid_save")
            .await
            .map_err(describe)?;
    }
    let finish = if in_transaction { RELEASE } else { "COMMIT" };
    let undo = if in_transaction { UNDO } else { "ROLLBACK" };
    let problem = match write(in_transaction).await {
        Ok(result) => match client.batch_execute(finish).await {
            Ok(()) => return Ok((result, in_transaction)),
            Err(e)
                if e.code().is_none_or(|c| {
                    c.code().starts_with("08")
                        || matches!(c.code(), "40003" | "57P01" | "57P02" | "57P05")
                }) =>
            {
                // An unacknowledged COMMIT may have succeeded. A second
                // ROLLBACK TO after an unacknowledged RELEASE could affect
                // an older savepoint of the same name. Never retry either.
                return Err(SaveError::Uncertain(format!(
                    "Não foi possível confirmar {finish}. Resultado incerto. Verifique os dados antes de repetir. {}",
                    describe(e)
                )));
            }
            Err(e) => format!("Falha em {finish}. {}", describe(e)),
        },
        Err(error) => error,
    };
    match client.batch_execute(undo).await {
        Ok(()) => Err(SaveError::Rejected(format!("{problem} Lote revertido."))),
        Err(e) => Err(SaveError::Uncertain(format!(
            "{problem} Não foi possível confirmar a reversão do lote. Verifique a transação antes de continuar. {}",
            describe(e)
        ))),
    }
}

type SavedRow = Option<Vec<Option<String>>>;

fn lock_timeout_ms() -> i32 {
    std::env::var("DBEAR_GRID_LOCK_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|v| (1..=3_600_000).contains(v))
        .unwrap_or(10_000)
}

async fn bounded_save(
    client: &Client,
    batch: &GridBatch,
    control: &Control,
    in_transaction: bool,
) -> Result<Vec<SavedRow>, String> {
    let limit = lock_timeout_ms();
    // pg_settings reports lock_timeout in milliseconds, independent of
    // whether SHOW would have displayed it in ms, seconds or minutes.
    let prior: i32 = client
        .query_typed_one(
            "SELECT setting::pg_catalog.int4 FROM pg_catalog.pg_settings WHERE name = 'lock_timeout'",
            &[],
        )
        .await
        .map_err(describe)?
        .get(0);
    let adjust = prior == 0 || prior > limit;
    if adjust {
        client
            .batch_execute(&format!("SET LOCAL lock_timeout = {limit}"))
            .await
            .map_err(describe)?;
    }
    let rows = save(client, batch, control).await?;
    // RELEASE retains SET LOCAL. Restore a user's setting on success as well
    // as on error (ROLLBACK TO takes care of the latter).
    // An automatic transaction keeps the limit through deferred constraints
    // checked by COMMIT. SET LOCAL then expires with the transaction.
    if adjust && in_transaction {
        client
            .batch_execute(&format!("SET LOCAL lock_timeout = {prior}"))
            .await
            .map_err(describe)?;
    }
    Ok(rows)
}

async fn save(
    client: &Client,
    batch: &GridBatch,
    control: &Control,
) -> Result<Vec<SavedRow>, String> {
    let target = &batch.target;
    if !target.columns.iter().any(|col| col.key) {
        return Err("A grade precisa de uma chave única para salvar alterações.".into());
    }
    let relation = format!("{}.{}", quote(&target.schema), quote(&target.table));
    // Take the same table lock as DML before re-reading the catalog, so a
    // concurrent rename/drop or column change cannot invalidate the check.
    client
        .batch_execute(&format!("LOCK TABLE ONLY {relation} IN ROW EXCLUSIVE MODE"))
        .await
        .map_err(describe)?;
    let attnums: Vec<_> = target.columns.iter().map(|col| col.attnum).collect();
    if grid_source::resolve(client, target.oid, &attnums).await? != *target {
        return Err(STALE.into());
    }
    // Use ONLY for ordinary tables even if a child is attached after the
    // metadata snapshot. Partitioned tables intentionally route to leaves.
    let partitioned: bool = client
        .query_typed_one(
            "SELECT relkind = 'p' FROM pg_catalog.pg_class WHERE oid = $1",
            &[(&target.oid, Type::OID)],
        )
        .await
        .map_err(describe)?
        .try_get(0)
        .map_err(describe)?;
    let mut rows = Vec::with_capacity(batch.changes.len());
    let mut previous: Option<(String, Statement)> = None;
    for (index, change) in batch.changes.iter().enumerate() {
        if control.canceled() {
            return Err(CANCELED.to_owned());
        }
        let (sql, params) = build(target, &relation, partitioned, change)?;
        let stmt = match &previous {
            Some((last, stmt)) if last == &sql => stmt,
            _ => {
                let stmt = client.prepare(&sql).await.map_err(describe)?;
                // The descriptor for RETURNING g.tableoid identifies the
                // parsed write target even when the row lives in a partition.
                if stmt.columns().first().and_then(|c| c.table_oid()) != Some(target.oid) {
                    return Err(STALE.into());
                }
                &previous.insert((sql, stmt)).1
            }
        };
        let refs: Vec<_> = params.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
        let row = client
            .query_opt(stmt, &refs)
            .await
            .map_err(|e| format!("Alteração {}. {}", index + 1, describe(e)))?
            .ok_or_else(|| format!("Alteração {}. {CONFLICT}", index + 1))?;
        if matches!(change, GridChange::Delete { .. }) {
            rows.push(None);
        } else {
            let fields = (1..=target.columns.len())
                .map(|i| row.try_get(i))
                .collect::<Result<Vec<_>, _>>()
                .map_err(describe)?;
            rows.push(Some(fields));
        }
    }
    Ok(rows)
}

pub(super) fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

// Use PostgreSQL's output routine as in SimpleQuery, including booleans,
// padded char(n), arrays and custom types. format('%s', NULL) alone returns ''.
fn output(field: &str) -> String {
    format!("CASE WHEN g.{field} IS DISTINCT FROM NULL THEN pg_catalog.format('%s', g.{field}) END")
}

fn build<'a>(
    target: &GridTarget,
    relation: &str,
    partitioned: bool,
    change: &'a GridChange,
) -> Result<(String, Vec<Param<'a>>), String> {
    let (original, values) = match change {
        GridChange::Insert { values } => (None, values.as_slice()),
        GridChange::Update { original, values } if !values.is_empty() => {
            (Some(original), values.as_slice())
        }
        GridChange::Update { .. } => return Err("A atualização não contém valores.".into()),
        GridChange::Delete { original } => (Some(original), &[][..]),
    };
    let mut fields = Vec::new();
    let mut placeholders = Vec::new();
    let mut params = Vec::new();
    let mut seen = HashSet::new();
    for (index, value) in values {
        let col = target.columns.get(*index).ok_or(STALE)?;
        if !seen.insert(index) {
            return Err("A mesma coluna foi informada mais de uma vez.".into());
        }
        if col.generated {
            return Err(format!(
                "O PostgreSQL gera a coluna {} automaticamente.",
                col.name
            ));
        }
        fields.push(quote(&col.name));
        params.push(Param(value.as_deref()));
        placeholders.push(format!("${}", params.len()));
    }
    let scope = if partitioned { "" } else { "ONLY " };
    let mut sql = match change {
        GridChange::Insert { .. } if fields.is_empty() => {
            format!("INSERT INTO {relation} AS g DEFAULT VALUES")
        }
        GridChange::Insert { .. } => format!(
            "INSERT INTO {relation} AS g ({}) VALUES ({})",
            fields.join(", "),
            placeholders.join(", ")
        ),
        GridChange::Update { .. } => {
            let set = fields
                .iter()
                .zip(placeholders)
                .map(|(f, p)| format!("{f} = {p}"))
                .collect::<Vec<_>>();
            format!("UPDATE {scope}{relation} AS g SET {}", set.join(", "))
        }
        GridChange::Delete { .. } => format!("DELETE FROM {scope}{relation} AS g"),
    };
    if let Some(original) = original {
        if original.len() != target.columns.len() {
            return Err(STALE.into());
        }
        let mut predicates = Vec::new();
        for (col, value) in target.columns.iter().zip(original) {
            let field = quote(&col.name);
            if col.key {
                if value.is_none() {
                    return Err("A chave da linha original contém NULL.".into());
                }
                // A typed predicate can use the key index. Also compare its
                // exact text below in case the key's collation folds values.
                params.push(Param(value.as_deref()));
                predicates.push(format!("g.{field} = ${}", params.len()));
            }
            params.push(Param(value.as_deref()));
            predicates.push(format!(
                "({}) COLLATE pg_catalog.\"C\" IS NOT DISTINCT FROM ${}::pg_catalog.text",
                output(&field),
                params.len()
            ));
        }
        sql.push_str(" WHERE ");
        sql.push_str(&predicates.join(" AND "));
    }
    sql.push_str(" RETURNING g.tableoid");
    if !matches!(change, GridChange::Delete { .. }) {
        for col in &target.columns {
            sql.push_str(", ");
            sql.push_str(&output(&quote(&col.name)));
        }
    }
    Ok((sql, params))
}

/// Let PostgreSQL infer each parameter type from its destination column.
/// Bind in text format so its input function parses the value, never SQL.
pub(super) struct Param<'a>(pub(super) Option<&'a str>);

impl fmt::Debug for Param<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GridParam")
    }
}

impl ToSql for Param<'_> {
    fn accepts(_: &Type) -> bool {
        true
    }
    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }

    fn to_sql(
        &self,
        _: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Send + Sync>> {
        match self.0 {
            None => Ok(IsNull::Yes),
            Some(text) => {
                if text.contains('\0') {
                    return Err("A célula contém um caractere nulo.".into());
                }
                out.extend_from_slice(text.as_bytes());
                Ok(IsNull::No)
            }
        }
    }
    to_sql_checked!();
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::GridColumn;

    #[test]
    fn cancellation_can_win_before_commit_but_never_interrupts_it() {
        let queued = Control::default();
        assert!(!queued.cancel());
        assert!(queued.canceled());
        let running = Control(Mutex::new(Phase::Applying));
        assert!(running.cancel());
        assert!(running.finish(Ok(())).is_err());
        assert!(!running.cancel());
        let completed = Control(Mutex::new(Phase::Applying));
        assert!(completed.finish(Ok(())).is_ok());
        assert!(!completed.status().can_cancel);
        assert!(!completed.cancel());
        assert!(!completed.canceled());
    }

    fn target() -> GridTarget {
        GridTarget {
            oid: 42,
            schema: "public".into(),
            table: "items".into(),
            columns: vec![
                GridColumn {
                    name: "Id".into(),
                    attnum: 1,
                    key: true,
                    generated: true,
                    defaulted: true,
                    data_type: "integer".into(),
                    nullable: false,
                },
                GridColumn {
                    name: "A\"B".into(),
                    attnum: 2,
                    key: false,
                    generated: false,
                    defaulted: false,
                    data_type: "text".into(),
                    nullable: true,
                },
            ],
        }
    }

    #[test]
    fn only_identifiers_enter_sql_and_every_original_value_is_compared() {
        let value = "O'Brien; $2";
        let change = GridChange::Update {
            original: vec![Some("1".into()), None],
            values: vec![(1, Some(value.into()))],
        };
        let (sql, args) = build(&target(), "items", false, &change).unwrap();
        assert!(sql.starts_with(r#"UPDATE ONLY items AS g SET "A""B" = $1"#));
        assert!(!sql.contains(value));
        assert_eq!(sql.matches("IS NOT DISTINCT FROM").count(), 2);
        assert_eq!(args[0].0, Some(value));
        assert_eq!(args.last().unwrap().0, None);
        assert!(!format!("{args:?}").contains(value));
    }

    #[test]
    fn defaults_are_distinct_from_null_and_generated_columns_cannot_be_set() {
        let defaults = GridChange::Insert { values: vec![] };
        let (sql, args) = build(&target(), "items", false, &defaults).unwrap();
        assert!(sql.contains("DEFAULT VALUES"));
        assert!(args.is_empty());
        let null = GridChange::Insert {
            values: vec![(1, None)],
        };
        let (sql, args) = build(&target(), "items", false, &null).unwrap();
        assert!(sql.contains("VALUES ($1)"));
        assert_eq!(args[0].0, None);
        let generated = GridChange::Insert {
            values: vec![(0, Some("1".into()))],
        };
        assert!(build(&target(), "items", false, &generated).is_err());
    }
}

use crate::Client;
use crate::{Control, error, grid};
use database::{
    Event, GridCursor, MAX_ROWS, PageDelivery, QUERY_BATCH_SIZE, QueryResult, ReadBudget,
    ResultSet, SessionContext, mssql_sql,
};
use mssql_rs::{Column, ColumnType, ColumnValues, FromSql, ToSql};
use mssql_tds::connection::tds_client::{ExecuteOptions, ResultSet as _, StatementResult};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Seek, Write},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};
use tokio::sync::oneshot;

type Cells = Vec<Option<String>>;
const MAX_SETS: usize = 100;
tokio::task_local! {
    // Only inherited by auxiliary reads in an interruptible request. Writes
    // retain explicit control so rollback and session cleanup can always run.
    pub(super) static READ_CONTROL: std::sync::Arc<Control>;
}

// TDS has been drained before the UI receives the lease. A tab can therefore
// retain its own snapshot even while another tab uses the same physical session.
pub(super) type Cursors = std::collections::BTreeMap<u64, Cursor>;
pub(super) struct Cursor {
    reader: BufReader<File>,
    left: usize,
    columns: Vec<String>,
    types: Vec<String>,
    lease: oneshot::Receiver<()>,
}
impl Cursor {
    pub fn released(&mut self) -> bool {
        !matches!(
            self.lease.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        )
    }
}
fn disk(e: impl std::fmt::Display) -> String {
    format!("Erro na paginação temporária do SQL Server · {e}")
}
fn next_row(reader: &mut BufReader<File>) -> Result<Cells, String> {
    serde_json::Deserializer::from_reader(reader)
        .into_iter::<Cells>()
        .next()
        .ok_or("Página temporária incompleta.")?
        .map_err(disk)
}
pub(super) fn fetch(
    cursors: &mut Cursors,
    handle: GridCursor,
    limit: usize,
) -> Result<Event, String> {
    let start = Instant::now();
    let Some(c) = cursors
        .get_mut(&handle.id)
        .filter(|_| !handle.lease.is_closed())
    else {
        return Err("O cursor foi encerrado. Execute a consulta novamente.".into());
    };
    let mut set = ResultSet {
        columns: c.columns.clone(),
        column_types: c.types.clone(),
        ..Default::default()
    };
    let mut bytes = 0;
    for _ in 0..limit.min(c.left) {
        let row = next_row(&mut c.reader)?;
        bytes += size(&row);
        set.rows.push(row);
        c.left -= 1;
        if bytes >= ReadBudget::query_limit() {
            break;
        }
    }
    let cursor = if c.left == 0 {
        cursors.remove(&handle.id);
        None
    } else {
        Some(handle)
    };
    Ok(Event::Finished(QueryResult {
        read_query: true,
        sets: vec![set],
        elapsed: start.elapsed(),
        cursor,
        ..Default::default()
    }))
}

fn size(row: &Cells) -> usize {
    row.iter().flatten().map(String::len).sum::<usize>()
        + row.len() * size_of::<Option<String>>()
        + size_of::<Cells>()
}

pub(super) fn definition(sql: String, read_query: bool) -> Event {
    Event::Finished(QueryResult {
        read_query,
        sets: vec![ResultSet {
            columns: vec!["DDL".into()],
            rows: vec![vec![Some(sql)]],
            ..Default::default()
        }],
        ..Default::default()
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2 + 2);
    s.push_str("0x");
    for b in bytes {
        write!(s, "{b:02X}").unwrap();
    }
    s
}

fn money(units: i64) -> String {
    let raw = units.unsigned_abs();
    format!(
        "{}{}.{:04}",
        if units < 0 { "-" } else { "" },
        raw / 10000,
        raw % 10000
    )
}
fn cell(v: &ColumnValues) -> Result<Option<String>, String> {
    use ColumnValues::*;
    let fraction = |mut x: std::string::String| {
        if x.contains('.') {
            while x.ends_with('0') {
                x.pop();
            }
        }
        x
    };
    let bad_time = || "Data ou hora inválida no resultado do SQL Server.".to_owned();
    Ok(Some(match v {
        Null => return Ok(None),
        TinyInt(x) => x.to_string(),
        SmallInt(x) => x.to_string(),
        Int(x) => x.to_string(),
        BigInt(x) => x.to_string(),
        Float(x) => x.to_string(),
        Real(x) => x.to_string(),
        Bit(x) => u8::from(*x).to_string(),
        Numeric(x) | Decimal(x) => x.to_string(),
        String(x) => x.to_utf8_string(),
        Money(x) => money((i64::from(x.msb_part) << 32) | i64::from(x.lsb_part as u32)),
        SmallMoney(x) => money(i64::from(x.int_val)),
        DateTime(_) | DateTime2(_) | SmallDateTime(_) => fraction(
            chrono::NaiveDateTime::from_sql(v)
                .ok_or_else(bad_time)?
                .to_string(),
        ),
        Date(_) => chrono::NaiveDate::from_sql(v)
            .ok_or_else(bad_time)?
            .to_string(),
        Time(_) => fraction(
            chrono::NaiveTime::from_sql(v)
                .ok_or_else(bad_time)?
                .to_string(),
        ),
        DateTimeOffset(_) => {
            let dt = chrono::DateTime::<chrono::FixedOffset>::from_sql(v).ok_or_else(bad_time)?;
            format!("{} {}", fraction(dt.naive_local().to_string()), dt.offset())
        }
        Bytes(x) => hex(x),
        Uuid(x) => x.to_string(),
        Xml(x) => x.as_string(),
        Json(x) => x.as_string(),
        Vector(x) => serde_json::to_string(&x.as_f32()).map_err(error)?,
    }))
}
fn type_name(c: &Column) -> String {
    use ColumnType::*;
    match c.column_type() {
        Int1 => "tinyint",
        Int2 => "smallint",
        Int4 => "int",
        Int8 => "bigint",
        Float4 => "real",
        Float8 => "float",
        Datetime4 => "smalldatetime",
        Decimaln => "decimal",
        Numericn => "numeric",
        Money4 => "smallmoney",
        Guid => "uniqueidentifier",
        BigVarBin => "varbinary",
        Ssvariant => "sql_variant",
        other => return format!("{other:?}").to_ascii_lowercase(),
    }
    .into()
}

#[derive(Default)]
struct Output {
    plan_only: bool,
    result: QueryResult,
    bytes: usize,
    spool: Option<BufWriter<File>>,
    spilled: usize,
}
impl Output {
    fn take_spool(&mut self) -> Result<Option<BufReader<File>>, String> {
        let Some(mut w) = self.spool.take() else {
            return Ok(None);
        };
        w.flush().map_err(disk)?;
        let mut file = w.into_inner().map_err(disk)?;
        file.rewind().map_err(disk)?;
        Ok(Some(BufReader::new(file)))
    }

    // The UI can paginate a single result. If a later statement yields rows,
    // recover the rest of the first set up to the same limits as all other sets.
    fn materialize_first(&mut self) -> Result<(), String> {
        let Some(mut reader) = self.take_spool()? else {
            return Ok(());
        };
        let first = &mut self.result.sets[0];
        for _ in 0..self.spilled {
            if first.rows.len() >= MAX_ROWS {
                self.result.truncated = true;
                break;
            }
            let row = next_row(&mut reader)?;
            self.bytes += size(&row);
            if self.bytes > ReadBudget::query_limit() {
                self.result.truncated = true;
                self.result.notices.push_str(ReadBudget::NOTICE);
                break;
            }
            first.rows.push(row);
        }
        self.spilled = 0;
        Ok(())
    }
    async fn read(
        &mut self,
        conn: &mut Client,
        sql: &str,
        binds: &[Option<String>],
        control: &Control,
        run: Option<&Run<'_>>,
    ) -> Result<(), String> {
        control.check()?;
        let raw = conn;
        raw.close_query().await.map_err(error)?;
        let opts = ExecuteOptions::new().cancel(&control.handle);
        let mut step = if binds.is_empty() {
            raw.execute(sql.to_owned(), opts).await
        } else {
            let refs: Vec<&dyn ToSql> = binds.iter().map(|v| v as &dyn ToSql).collect();
            let params = mssql_rs::query::build_params(&refs).map_err(error)?;
            raw.execute_sp_executesql(sql.to_owned(), params, opts)
                .await
        }
        .map_err(error)?;
        loop {
            match step {
                StatementResult::End => break,
                StatementResult::NoRows { rows_affected } => {
                    self.result.affected = self
                        .result
                        .affected
                        .saturating_add(rows_affected.unwrap_or_default());
                }
                StatementResult::Rows => {
                    if !self.result.sets.is_empty() {
                        self.materialize_first()?;
                    }
                    let cols = raw
                        .get_metadata()
                        .iter()
                        .map(Column::from_tds)
                        .collect::<Vec<_>>();
                    let mut set = ResultSet {
                        columns: cols.iter().map(|c| c.name().to_owned()).collect(),
                        column_types: cols.iter().map(type_name).collect(),
                        ..Default::default()
                    };
                    // SET STATISTICS XML sends the user rows before the plan.
                    // Drain them without keeping or displaying their contents.
                    if self.plan_only
                        && !matches!(set.columns.as_slice(),[name] if name.ends_with("XML Showplan"))
                    {
                        while raw.next_row().await.map_err(error)?.is_some() {
                            control.check()?;
                        }
                        step = raw.advance().await.map_err(error)?;
                        continue;
                    }
                    let page =
                        run.is_some_and(|r| r.grid && !r.table_data) && self.result.sets.is_empty();
                    let capped = run.is_some_and(|r| !r.table_data) && !page;
                    let excess = self.result.sets.len() >= MAX_SETS;
                    while let Some(row) = raw.next_row().await.map_err(error)? {
                        control.check()?;
                        if excess
                            || (capped && set.rows.len() >= MAX_ROWS)
                            || self.bytes > ReadBudget::query_limit()
                        {
                            self.result.truncated = true;
                            continue;
                        }
                        let values = row.iter().map(cell).collect::<Result<Cells, _>>()?;
                        if page && set.rows.len() >= QUERY_BATCH_SIZE {
                            if self.spool.is_none() {
                                self.spool =
                                    Some(BufWriter::new(tempfile::tempfile().map_err(disk)?));
                            }
                            let w = self.spool.as_mut().unwrap();
                            serde_json::to_writer(&mut *w, &values).map_err(disk)?;
                            w.write_all(b"\n").map_err(disk)?;
                            self.spilled += 1;
                            continue;
                        }
                        self.bytes += size(&values);
                        if self.bytes > ReadBudget::query_limit() {
                            self.result.truncated = true;
                            self.result.notices.push_str(ReadBudget::NOTICE);
                            continue;
                        }
                        set.rows.push(values);
                        if page
                            && set.rows.len() == QUERY_BATCH_SIZE
                            && let Some(d) = run.and_then(|r| r.delivery.as_ref())
                        {
                            d.preview(&set);
                        }
                    }
                    if !excess {
                        self.result.sets.push(set);
                    } else {
                        self.result.truncated = true;
                    }
                }
            }
            step = raw.advance().await.map_err(error)?;
        }
        for msg in raw.take_info_messages() {
            self.result.notices.push_str(&msg.message);
            self.result.notices.push('\n');
        }
        Ok(())
    }
    fn finish(mut self, cursors: &mut Cursors, start: Instant) -> Result<Event, String> {
        if let Some(reader) = self.take_spool()? {
            let set = &self.result.sets[0];
            static NEXT: AtomicU64 = AtomicU64::new(1);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let (lease, rx) = oneshot::channel();
            cursors.insert(
                id,
                Cursor {
                    lease: rx,
                    reader,
                    left: self.spilled,
                    columns: set.columns.clone(),
                    types: set.column_types.clone(),
                },
            );
            self.result.cursor = Some(GridCursor { id, lease });
        }
        if self.result.truncated {
            self.result
                .notices
                .push_str("Resultado parcial. Execute uma consulta por vez para paginar.\n");
        }
        self.result.elapsed = start.elapsed();
        Ok(Event::Finished(self.result))
    }
}

pub(super) async fn bound_rows(
    conn: &mut Client,
    sql: &str,
    binds: &[Option<String>],
) -> Result<ResultSet, String> {
    if let Ok(control) = READ_CONTROL.try_with(std::sync::Arc::clone) {
        controlled_rows(conn, sql, binds, &control).await
    } else {
        controlled_rows(conn, sql, binds, &Control::default()).await
    }
}
pub(super) async fn controlled_rows(
    conn: &mut Client,
    sql: &str,
    binds: &[Option<String>],
    control: &Control,
) -> Result<ResultSet, String> {
    last_result(conn, sql, binds, control, false).await
}
pub(super) async fn plan_rows(
    conn: &mut Client,
    sql: &str,
    control: &Control,
) -> Result<ResultSet, String> {
    last_result(conn, sql, &[], control, true).await
}
async fn last_result(
    conn: &mut Client,
    sql: &str,
    binds: &[Option<String>],
    control: &Control,
    plan_only: bool,
) -> Result<ResultSet, String> {
    let mut out = Output {
        plan_only,
        ..Default::default()
    };
    if let Err(e) = out.read(conn, sql, binds, control, None).await {
        let _ = conn.close_query().await;
        conn.take_info_messages();
        control.check()?;
        return Err(e);
    }
    if out.result.truncated {
        return Err("O resultado ultrapassou o limite de leitura.".into());
    }
    Ok(out.result.sets.pop().unwrap_or_default())
}
pub(super) async fn rows(conn: &mut Client, sql: &str) -> Result<ResultSet, String> {
    bound_rows(conn, sql, &[]).await
}

pub(super) async fn begin(conn: &mut Client) -> Result<(), String> {
    rows(
        conn,
        "IF @@TRANCOUNT = 0 AND (2 & @@OPTIONS) = 0 BEGIN TRANSACTION",
    )
    .await?;
    Ok(())
}
fn is_ddl(word: &str) -> bool {
    matches!(
        word,
        "ALTER" | "CREATE" | "DROP" | "TRUNCATE" | "GRANT" | "DENY" | "REVOKE" | "SP_RENAME"
    )
}
// T-SQL batches can start with settings, declarations or BEGIN TRY. A leading
// SET must not make subsequent writes bypass the editor's manual mode.
fn transaction_policy(stmt: &str) -> (bool, bool) {
    let mut previous = String::new();
    let mut ddl = false;
    let mut work = false;
    let mut explicit = false;
    for (k, t) in mssql_sql::tokens(stmt) {
        if k != mssql_sql::Kind::Word {
            continue;
        }
        let word = t.to_ascii_uppercase();
        let now = word.as_str();
        let before = previous.as_str();
        ddl |= is_ddl(now);
        // COMMIT / ROLLBACK in a later branch (especially CATCH) must
        // not silently switch earlier writes back to autocommit.
        if !work
            && (matches!(now, "BACKUP" | "RESTORE" | "RECONFIGURE")
                || (!ddl
                    && matches!(before, "BEGIN" | "DISTRIBUTED")
                    && matches!(now, "TRAN" | "TRANSACTION"))
                || (is_ddl(before) && now == "DATABASE"))
        {
            explicit = true;
        }
        work |= matches!(
            now,
            "SELECT"
                | "INSERT"
                | "UPDATE"
                | "DELETE"
                | "MERGE"
                | "EXEC"
                | "EXECUTE"
                | "WRITETEXT"
                | "UPDATETEXT"
                | "DBCC"
        );
        previous = word;
    }
    ((work || ddl) && !explicit, ddl)
}
fn require_read_only(stmt: &str) -> Result<(), String> {
    use mssql_sql::Kind::*;
    if matches!(
        stmt.trim()
            .trim_end_matches(';')
            .to_ascii_uppercase()
            .as_str(),
        "ROLLBACK"
            | "ROLLBACK TRANSACTION"
            | "COMMIT"
            | "COMMIT TRANSACTION"
            | "SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; BEGIN TRANSACTION"
    ) {
        return Ok(());
    }
    let msg = "Modo somente leitura. Execute apenas consultas SELECT ou WITH.";
    if !matches!(
        mssql_sql::verb(stmt).to_ascii_uppercase().as_str(),
        "SELECT" | "WITH"
    ) {
        return Err(msg.into());
    }
    let mut started = false;
    let mut ended = false;
    let mut next = false;
    for (k, t) in mssql_sql::tokens(stmt) {
        if matches!(k, Space | Comment) {
            continue;
        }
        if t == ";" {
            ended = started;
            continue;
        }
        started = true;
        let w = t.to_ascii_uppercase();
        if ended
            || next && w == "VALUE"
            || k == Word
                && (is_ddl(&w)
                    || matches!(
                        w.as_str(),
                        "EXECUTE"
                            | "EXEC"
                            | "UPDATE"
                            | "DELETE"
                            | "INSERT"
                            | "MERGE"
                            | "INTO"
                            | "DBCC"
                            | "USE"
                            | "BACKUP"
                            | "RESTORE"
                            | "SET"
                            | "BEGIN"
                            | "COMMIT"
                            | "ROLLBACK"
                            | "SAVE"
                            | "BULK"
                            | "DUMP"
                            | "LOAD"
                            | "KILL"
                            | "SHUTDOWN"
                            | "RECONFIGURE"
                            | "OPENQUERY"
                            | "OPENROWSET"
                            | "OPENDATASOURCE"
                            | "WRITETEXT"
                            | "UPDATETEXT"
                            | "SEND"
                            | "RECEIVE"
                            | "ENABLE"
                            | "DISABLE"
                            | "CHECKPOINT"
                            | "WAITFOR"
                            | "RAISERROR"
                            | "THROW"
                            | "REVERT"
                    ))
        {
            return Err(msg.into());
        }
        next = k == Word && w == "NEXT";
    }
    Ok(())
}
pub(super) struct Run<'a> {
    pub context: &'a SessionContext,
    pub delivery: Option<PageDelivery>,
    pub read_only: bool,
    pub autocommit: bool,
    pub grid: bool,
    pub table_data: bool,
    pub control: &'a Control,
    pub ddl: &'a mut bool,
    pub cursor: &'a mut Cursors,
}

impl Run<'_> {
    pub async fn execute(mut self, conn: &mut Client, sql: &str) -> Result<Event, String> {
        let start = Instant::now();
        let parts = mssql_sql::checked_statements(sql)?;
        let Some(&first) = parts.first() else {
            return Err("Informe um comando SQL.".into());
        };
        let single = parts.len() == 1;
        let read_only = self.read_only || self.delivery.as_ref().is_some_and(|d| d.read_only);
        let binds = self
            .delivery
            .as_mut()
            .map(|d| std::mem::take(&mut d.binds))
            .unwrap_or_default();
        if !single && !binds.is_empty() {
            return Err("Execute um lote por vez com parâmetros.".into());
        }
        if read_only {
            for stmt in &parts {
                require_read_only(stmt)?;
            }
        }
        let mut out = Output::default();
        out.result.read_query = single
            && matches!(
                mssql_sql::verb(first).to_ascii_uppercase().as_str(),
                "SELECT" | "WITH"
            );
        for (i, stmt) in parts.into_iter().enumerate() {
            self.control.check()?;
            let (wrap, ddl) = transaction_policy(stmt);
            if !self.autocommit && !read_only && wrap {
                begin(conn).await?;
            }
            *self.ddl |= ddl;
            if let Err(e) = out
                .read(conn, stmt, &binds, self.control, Some(&self))
                .await
            {
                let _ = conn.close_query().await;
                conn.take_info_messages();
                self.control.check()?;
                return Err(if single {
                    e
                } else {
                    format!("Lote {} · {e}", i + 1)
                });
            }
        }
        if self.grid
            && out.result.read_query
            && let [set] = &mut out.result.sets[..]
        {
            out.result.grid =
                Some(grid::inspect(conn, self.context, first, binds.len(), set).await);
        }
        out.finish(self.cursor, start)
    }
}

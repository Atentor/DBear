use crate::{Control, error, grid};
use database::{
    Event, GridCursor, MAX_ROWS, PageDelivery, QUERY_BATCH_SIZE, QueryResult, ReadBudget,
    ResultSet, SessionContext, mysql_sql,
};
use mysql::{
    Column, Conn, Params, Row, Value,
    consts::ColumnType::*,
    prelude::{Protocol, Queryable},
};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Seek, Write},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};
use tokio::sync::oneshot;

type Cells = Vec<Option<String>>;
const MAX_SETS: usize = 100;

// The classic text protocol cannot suspend an unbuffered SELECT and run a
// second command. Drain it once, without LIMIT rewrites, retaining only the
// first page in RAM. The anonymous file closes with this cursor's lease.
pub(super) struct Cursor {
    id: u64,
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
    format!("Erro na paginação temporária do MySQL · {e}")
}
pub(super) fn fetch(
    slot: &mut Option<Cursor>,
    handle: GridCursor,
    limit: usize,
) -> Result<Event, String> {
    let start = Instant::now();
    if handle.lease.is_closed() || slot.as_ref().is_none_or(|c| c.id != handle.id) {
        return Err("O cursor foi encerrado. Execute a consulta novamente.".into());
    }
    let c = slot.as_mut().unwrap();
    let mut set = ResultSet {
        columns: c.columns.clone(),
        column_types: c.types.clone(),
        ..Default::default()
    };
    let mut bytes = 0;
    for _ in 0..limit.min(c.left) {
        let row = serde_json::Deserializer::from_reader(&mut c.reader)
            .into_iter::<Cells>()
            .next()
            .ok_or("Página temporária incompleta.")?
            .map_err(disk)?;
        bytes += size(&row);
        set.rows.push(row);
        c.left -= 1;
        if bytes >= ReadBudget::query_limit() {
            break;
        }
    }
    let cursor = if c.left == 0 {
        *slot = None;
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

fn binary(c: &Column) -> bool {
    match c.column_type() {
        MYSQL_TYPE_BIT | MYSQL_TYPE_GEOMETRY | MYSQL_TYPE_VECTOR => true,
        MYSQL_TYPE_BLOB
        | MYSQL_TYPE_TINY_BLOB
        | MYSQL_TYPE_MEDIUM_BLOB
        | MYSQL_TYPE_LONG_BLOB
        | MYSQL_TYPE_STRING
        | MYSQL_TYPE_VAR_STRING
        | MYSQL_TYPE_VARCHAR => c.character_set() == 63,
        _ => false,
    }
}

fn type_name(c: &Column) -> String {
    let name = match c.column_type() {
        MYSQL_TYPE_TINY => "tinyint",
        MYSQL_TYPE_SHORT => "smallint",
        MYSQL_TYPE_LONG => "int",
        MYSQL_TYPE_INT24 => "mediumint",
        MYSQL_TYPE_LONGLONG => "bigint",
        MYSQL_TYPE_NEWDECIMAL | MYSQL_TYPE_DECIMAL => "decimal",
        MYSQL_TYPE_STRING => {
            if binary(c) {
                "binary"
            } else {
                "char"
            }
        }
        MYSQL_TYPE_VAR_STRING | MYSQL_TYPE_VARCHAR => {
            if binary(c) {
                "varbinary"
            } else {
                "varchar"
            }
        }
        MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB | MYSQL_TYPE_BLOB => {
            if binary(c) {
                "blob"
            } else {
                "text"
            }
        }
        kind => {
            return format!("{kind:?}")
                .trim_start_matches("MYSQL_TYPE_")
                .to_ascii_lowercase();
        }
    };
    if c.column_type().is_numeric_type()
        && c.flags()
            .contains(mysql::consts::ColumnFlags::UNSIGNED_FLAG)
    {
        format!("{name} unsigned")
    } else {
        name.into()
    }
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
fn fraction(micros: u32, c: &Column) -> String {
    let n = c.decimals().min(6) as usize;
    if n == 0 {
        String::new()
    } else {
        format!(".{micros:06}")[..n + 1].into()
    }
}
pub(super) fn cells(row: Row) -> Cells {
    let cols = row.columns();
    row.unwrap()
        .into_iter()
        .zip(cols.iter())
        .map(|(v, c)| {
            Some(match v {
                Value::NULL => return None,
                Value::Bytes(b) if binary(c) => hex(&b),
                Value::Bytes(b) => String::from_utf8(b).unwrap_or_else(|e| hex(e.as_bytes())),
                Value::Date(y, m, d, h, i, s, u) if c.column_type() != MYSQL_TYPE_DATE => format!(
                    "{y:04}-{m:02}-{d:02} {h:02}:{i:02}:{s:02}{}",
                    fraction(u, c)
                ),
                Value::Time(neg, days, h, i, s, u) => format!(
                    "{}{:02}:{i:02}:{s:02}{}",
                    if neg { "-" } else { "" },
                    days * 24 + u32::from(h),
                    fraction(u, c)
                ),
                _ => v.as_sql(false).trim_matches('\'').to_owned(),
            })
        })
        .collect()
}

#[derive(Default)]
struct Output {
    result: QueryResult,
    metadata: Vec<Column>,
    bytes: usize,
    spool: Option<BufWriter<File>>,
    spilled: usize,
}
impl Output {
    fn read<P: Protocol>(
        &mut self,
        mut results: mysql::QueryResult<'_, '_, '_, P>,
        page: bool,
        run: &Run<'_>,
    ) -> Result<(), String> {
        while let Some(set) = results.iter() {
            if set.columns().as_ref().is_empty() {
                self.result.affected = self.result.affected.saturating_add(set.affected_rows());
                if let Some(id) = set.last_insert_id() {
                    self.result
                        .notices
                        .push_str(&format!("AUTO_INCREMENT · {id}\n"));
                }
                // A subsequent result can itself be an ERR packet.
                for row in set {
                    row.map_err(error)?;
                }
                continue;
            }
            // Even after the display limit we must consume the protocol stream
            // and surface any server error, including errors from a procedure.
            if self.result.sets.len() == MAX_SETS {
                if !self.result.truncated {
                    self.result.notices.push_str(
                        "Resultado parcial. A grade exibe até 100 conjuntos por execução.\n",
                    );
                }
                self.result.truncated = true;
                for row in set {
                    row.map_err(error)?;
                    run.control.check()?;
                }
                continue;
            }
            let cols = set.columns().as_ref().to_vec();
            let mut data = ResultSet {
                columns: cols.iter().map(|c| c.name_str().into_owned()).collect(),
                column_types: cols.iter().map(type_name).collect(),
                ..Default::default()
            };
            let paged = page && self.result.sets.is_empty();
            let mut full = false;
            for row in set {
                let row = row.map_err(error)?;
                run.control.check()?;
                if full || self.bytes > ReadBudget::query_limit() {
                    continue;
                }
                if !run.table_data && !paged && data.rows.len() >= MAX_ROWS {
                    full = true;
                    if !self.result.truncated {
                        self.result.notices.push_str(
                            "Resultado parcial. Execute uma consulta por vez para paginar.\n",
                        );
                    }
                    self.result.truncated = true;
                    continue;
                }
                let values = cells(row);
                if paged && data.rows.len() >= QUERY_BATCH_SIZE {
                    if self.spool.is_none() {
                        self.spool = Some(BufWriter::new(tempfile::tempfile().map_err(disk)?));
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
                data.rows.push(values);
                if paged
                    && data.rows.len() == QUERY_BATCH_SIZE
                    && let Some(d) = &run.delivery
                {
                    d.preview(&data);
                }
            }
            if self.result.sets.is_empty() {
                self.metadata = cols;
            }
            self.result.sets.push(data);
        }
        Ok(())
    }
    fn finish(
        mut self,
        conn: &mut Conn,
        run: &mut Run<'_>,
        sql: &str,
        start: Instant,
    ) -> Result<Event, String> {
        if let [set] = &mut self.result.sets[..] {
            if let Some(mut w) = self.spool {
                static NEXT: AtomicU64 = AtomicU64::new(1);
                let id = NEXT.fetch_add(1, Ordering::Relaxed);
                w.flush().map_err(disk)?;
                let mut file = w.into_inner().map_err(disk)?;
                file.rewind().map_err(disk)?;
                let (lease, rx) = oneshot::channel();
                *run.cursor = Some(Cursor {
                    id,
                    lease: rx,
                    reader: BufReader::new(file),
                    left: self.spilled,
                    columns: set.columns.clone(),
                    types: set.column_types.clone(),
                });
                self.result.cursor = Some(GridCursor { id, lease });
            }
            if run.grid && self.result.read_query {
                self.result.grid = Some(grid::inspect(conn, run.context, sql, &self.metadata, set));
            }
        }
        self.result.elapsed = start.elapsed();
        Ok(Event::Finished(self.result))
    }
}

pub(super) struct Run<'a> {
    pub context: &'a SessionContext,
    pub delivery: Option<PageDelivery>,
    pub autocommit: bool,
    pub grid: bool,
    pub table_data: bool,
    pub control: &'a Control,
    pub ddl: &'a mut bool,
    pub cursor: &'a mut Option<Cursor>,
}
impl Run<'_> {
    pub fn execute(mut self, conn: &mut Conn, sql: &str) -> Result<Event, String> {
        let start = Instant::now();
        let parts = mysql_sql::checked_statements(sql)?;
        let Some(&first) = parts.first() else {
            return Err("Informe um comando SQL.".into());
        };
        let single = parts.len() == 1;
        let read_only = self.delivery.as_ref().is_some_and(|d| d.read_only);
        let binds = self
            .delivery
            .as_mut()
            .map(|d| std::mem::take(&mut d.binds))
            .unwrap_or_default();
        let mut out = Output::default();
        out.result.read_query = single
            && matches!(
                mysql_sql::verb(first).to_ascii_uppercase().as_str(),
                "SELECT" | "WITH" | "TABLE" | "VALUES" | "SHOW" | "DESC" | "DESCRIBE" | "EXPLAIN"
            );
        if !single && !binds.is_empty() {
            return Err("Execute apenas uma instrução com parâmetros.".into());
        }
        if read_only {
            require_read_only(conn, first, out.result.read_query)?;
            conn.query_drop("START TRANSACTION READ ONLY")
                .map_err(error)?;
        }
        let result = (|| {
            for (i, stmt) in parts.iter().enumerate() {
                self.control.check()?;
                let verb = mysql_sql::verb(stmt).to_ascii_uppercase();
                let ddl = matches!(
                    verb.as_str(),
                    "ALTER" | "CREATE" | "DROP" | "RENAME" | "TRUNCATE" | "GRANT" | "REVOKE"
                );
                if !read_only
                    && !self.autocommit
                    && !conn.in_transaction()
                    && conn.autocommit()
                    && matches!(
                        verb.as_str(),
                        "SELECT"
                            | "WITH"
                            | "TABLE"
                            | "INSERT"
                            | "UPDATE"
                            | "DELETE"
                            | "REPLACE"
                            | "CALL"
                            | "LOAD"
                            | "EXECUTE"
                    )
                {
                    conn.query_drop("START TRANSACTION").map_err(error)?;
                }
                let page = self.grid && out.result.read_query && !self.table_data;
                let result = if binds.is_empty() {
                    conn.query_iter(*stmt)
                        .map_err(error)
                        .and_then(|sets| out.read(sets, page, &self))
                } else {
                    let params = Params::Positional(
                        binds.iter().map(|v| Value::from(v.as_deref())).collect(),
                    );
                    conn.exec_iter(*stmt, params)
                        .map_err(error)
                        .and_then(|sets| out.read(sets, page, &self))
                };
                result.map_err(|e| {
                    if single {
                        e
                    } else {
                        format!("Instrução {} de {} · {e}", i + 1, parts.len())
                    }
                })?;
                *self.ddl |= ddl;
                if conn.warnings() > 0 {
                    out.result.notices.push_str(&format!(
                        "Instrução {} · {} aviso(s) do MySQL.\n",
                        i + 1,
                        conn.warnings()
                    ));
                    if binds.is_empty()
                        && let Ok(warnings) =
                            conn.query::<(String, u32, String), _>("SHOW WARNINGS LIMIT 50")
                    {
                        for (level, code, msg) in warnings {
                            if out.result.notices.len() >= 1024 * 1024 {
                                break;
                            }
                            out.result
                                .notices
                                .push_str(&format!("{level} {code} · {msg}\n"));
                        }
                    }
                }
            }
            out.finish(conn, &mut self, first, start)
        })();
        if read_only {
            conn.query_drop("ROLLBACK").map_err(error)?;
        }
        result
    }
}

fn require_read_only(conn: &Conn, stmt: &str, read: bool) -> Result<(), String> {
    if conn.in_transaction() {
        return Err("Resolva a transação antes de consultar em modo somente leitura.".into());
    }
    let blocked = "Modo somente leitura. Execute uma consulta SELECT por vez.";
    if !read || (conn.no_backslash_escape() && stmt.contains('\\')) {
        return Err(blocked.into());
    }
    let mut code = mysql_sql::tokens(stmt)
        .filter(|(kind, t)| {
            !matches!(kind, mysql_sql::Kind::Space | mysql_sql::Kind::Comment)
                || t.starts_with("/*!")
        })
        .peekable();
    while let Some((kind, t)) = code.next() {
        if t == ";" || t.starts_with("/*!") {
            return Err(blocked.into());
        }
        if kind != mysql_sql::Kind::Word {
            continue;
        }
        let forbidden = match t.to_ascii_uppercase().as_str() {
            "INTO" | "UPDATE" | "INSERT" | "DELETE" | "LOCK" | "ANALYZE" | "GET_LOCK"
            | "RELEASE_LOCK" | "RELEASE_ALL_LOCKS" => true,
            "FOR" => code
                .peek()
                .is_some_and(|(_, next)| next.eq_ignore_ascii_case("SHARE")),
            "REPLACE" => !code.peek().is_some_and(|(_, next)| *next == "("),
            _ => false,
        };
        if forbidden {
            return Err(blocked.into());
        }
    }
    Ok(())
}

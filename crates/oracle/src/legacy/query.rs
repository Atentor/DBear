//! OCI executes each statement once and keeps an owned result set for later fetches.
use super::{Operation, grid, values};
use crate::{
    Failure, Result,
    autocommit::SqlCommit,
    query::{READ_ONLY, output as dbms, read_only_statements},
};
use database::{
    Event, GridCursor, MAX_ROWS, QueryResult, ResultSet, oracle_sql::checked_statements,
};
use oracle::{
    Connection, Row, StatementType,
    sql_type::{Clob, Lob, OracleType},
};
use std::{
    mem::size_of_val,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

static NEXT_CURSOR: AtomicU64 = AtomicU64::new(1);
const SCRIPT_BYTES: usize = 16 * 1024 * 1024;
const QUERY_BYTES: usize = 64 * 1024 * 1024;
const QUERY_LIMIT: &str =
    "Resultado parcial. Limite de 64 MiB. Refine a consulta para obter os dados restantes.\n";
const SCRIPT_LIMIT: &str = "Resultado parcial. Scripts guardam até 100 resultados, 1.000 linhas por consulta e 16 MiB. Execute a consulta separadamente no editor para obter mais linhas.\n";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Execute,
    Designer,
    Editor,
    Table,
}

type Cursor = oracle::ResultSet<'static, Row>;

pub(super) struct Active {
    id: u64,
    rows: Cursor,
    released: oneshot::Receiver<()>,
    last_use: Instant,
    remaining: usize,
}

impl Active {
    pub(super) fn expired(&mut self) -> bool {
        self.last_use.elapsed() >= Duration::from_secs(120)
            || !matches!(
                self.released.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            )
    }
}

#[derive(PartialEq)]
enum End {
    Done,
    More,
    Limit,
}

fn batch(
    exporting: bool,
    rows: &mut Cursor,
    op: &Operation,
    limit: usize,
    remaining: &mut usize,
) -> Result<(ResultSet, End)> {
    let fields = rows.column_info();
    let mut set = ResultSet {
        columns: fields.iter().map(|c| c.name().to_owned()).collect(),
        column_types: fields.iter().map(|c| c.oracle_type().to_string()).collect(),
        ..Default::default()
    };
    while set.rows.len() < limit {
        // Stop before consuming a row. Unlike a grid, the exporter releases the previous
        // batch, so only the current page and one potentially wide row need to fit.
        if exporting && *remaining <= QUERY_BYTES - 4 * 1024 * 1024 {
            return Ok((set, End::More));
        }
        op.check()?;
        let Some(row) = rows.next() else {
            return Ok((set, End::Done));
        };
        let cells = values::row(&row?)?;
        let bytes = size_of_val(&cells)
            + cells.len() * size_of::<Option<String>>()
            + cells.iter().flatten().map(String::len).sum::<usize>();
        if bytes > *remaining {
            *remaining = 0;
            return Ok((set, End::Limit));
        }
        *remaining -= bytes;
        set.rows.push(cells);
    }
    Ok((set, End::More))
}

pub(super) fn fetch(
    exporting: bool,
    active: &mut Option<Active>,
    handle: GridCursor,
    batch_size: usize,
    op: &Operation,
) -> Result<Event> {
    let started = Instant::now();
    if handle.lease.is_closed() || active.as_ref().is_none_or(|c| c.id != handle.id) {
        return Err("Cursor encerrado. Execute a consulta novamente.".into());
    }
    let mut cursor = active.take().unwrap();
    if cursor.expired() {
        return Err("Cursor encerrado. Execute a consulta novamente.".into());
    }
    let mut budget = QUERY_BYTES;
    let remaining = if exporting {
        &mut budget
    } else {
        &mut cursor.remaining
    };
    let (set, end) = batch(exporting, &mut cursor.rows, op, batch_size, remaining)?;
    let mut result = QueryResult {
        sets: vec![set],
        elapsed: started.elapsed(),
        ..Default::default()
    };
    match end {
        End::Done => (),
        End::Limit => {
            result.truncated = true;
            result.notices.push_str(QUERY_LIMIT);
        }
        End::More => {
            cursor.last_use = Instant::now();
            *active = Some(cursor);
            result.cursor = Some(handle);
        }
    }
    Ok(Event::Finished(result))
}

fn output(conn: &Connection, op: &Operation, text: &mut String) -> Result<()> {
    let limited = match buffered_output(conn, op, text) {
        // Some legacy accounts lack access to SYS.DBMS_LOB. ORA-06550 means
        // the reader did not compile, so no output has been consumed yet.
        Err(Failure::Oci(error)) if error.oci_code() == Some(6550) => line_output(conn, op, text)?,
        result => result?,
    };
    if limited {
        text.push_str(dbms::LIMIT);
        conn.execute("BEGIN SYS.DBMS_OUTPUT.DISABLE; END;", &[])?;
    }
    Ok(())
}

fn line_output(conn: &Connection, op: &Operation, text: &mut String) -> Result<bool> {
    let mut stmt = conn.statement(dbms::GET_LINE).build()?;
    for _ in 0..dbms::MAX_LINES {
        op.check()?;
        stmt.execute(&[&OracleType::Varchar2(32767), &OracleType::Number(1, 0)])?;
        if stmt.bind_value::<_, i32>(2)? != 0 {
            return Ok(false);
        }
        let line = stmt.bind_value::<_, Option<String>>(1)?;
        if dbms::append_line(text, line.as_deref().unwrap_or_default()) {
            break;
        }
    }
    Ok(true)
}

fn buffered_output(conn: &Connection, op: &Operation, text: &mut String) -> Result<bool> {
    op.check()?;
    let mut stmt = conn.statement(dbms::BUFFERED).lob_locator().build()?;
    stmt.execute(&[&OracleType::CLOB, &OracleType::Number(4, 0)])?;
    let count = stmt.bind_value::<_, i32>(2)?;
    if let Some(buf) = stmt.bind_value::<_, Option<Clob>>(1)? {
        let lines = values::clob(buf.size()?, buf)?;
        if dbms::append(text, &lines) {
            return Ok(true);
        }
    }
    Ok(count >= dbms::MAX_LINES)
}

fn compilation(conn: &Connection, sql: &str) -> Result<()> {
    let Some((owner, kind, name)) = crate::query::compile::unit(sql) else {
        return Ok(());
    };
    // 10g and 11g have no FETCH FIRST. Order before applying ROWNUM.
    let rows = conn.query(
        "SELECT line, position, text FROM (
             SELECT line, position, text FROM sys.all_errors
              WHERE owner = NVL(:1, SYS_CONTEXT('USERENV','CURRENT_SCHEMA'))
                AND type = :2 AND name = :3 AND attribute = 'ERROR'
              ORDER BY sequence
         ) WHERE ROWNUM <= 10",
        &[&owner, &kind, &name],
    )?;
    let mut details = Vec::new();
    for row in rows {
        let row = row?;
        details.push(format!(
            "Linha {}, posição {}. {}",
            row.get::<_, i32>(0)?,
            row.get::<_, i32>(1)?,
            row.get::<_, String>(2)?
        ));
    }
    if details.is_empty() {
        return Ok(());
    }
    Err(format!(
        "O Oracle registrou erros de compilação em {kind} {name}.\n{}",
        details.join("\n")
    )
    .into())
}

fn execute(
    conn: &Connection,
    sql: &str,
    mut stmt: oracle::Statement,
    mode: Mode,
    op: &Operation,
    result: &mut QueryResult,
) -> Result<()> {
    let plsql = stmt.is_plsql();
    if plsql {
        conn.execute("BEGIN SYS.DBMS_OUTPUT.ENABLE(1000000); END;", &[])?;
        op.check()?;
    }
    if let Err(error) = stmt.execute(&bind_args(op)) {
        if plsql {
            op.changes.executed(sql, false, true);
            let _ = conn.execute("BEGIN SYS.DBMS_OUTPUT.DISABLE; END;", &[]);
        }
        if error.oci_code() == Some(24344) {
            op.changes.executed(sql, true, false);
            compilation(conn, sql)?;
        }
        return Err(error.into());
    }
    // OCI clears the warning on the next execution. Capture it before
    // querying ALL_ERRORS, reading DBMS_OUTPUT, or preparing another statement.
    let warning = conn.last_warning();
    op.changes.executed(sql, stmt.is_ddl(), plsql);
    if stmt.is_ddl() && (mode == Mode::Designer || warning.is_some()) {
        compilation(conn, sql)?;
    }
    if let Some(warning) = warning {
        if warning.oci_code() == Some(24344) {
            return Err(format!("Confira a compilação do objeto no Oracle. {warning}").into());
        }
        result.notices.push_str(&format!("{warning}\n"));
    }
    if stmt.is_dml() {
        result.affected = result.affected.saturating_add(stmt.row_count()?);
    }
    if plsql && let Err(err) = output(conn, op, &mut result.notices) {
        if err.disconnected() {
            return Err(err);
        }
        let _ = conn.execute("BEGIN SYS.DBMS_OUTPUT.DISABLE; END;", &[]);
        result.notices.push_str(&format!(
            "Bloco executado. Falha ao ler DBMS_OUTPUT. {err}\n"
        ));
    }
    Ok(())
}

fn bind_args(op: &Operation) -> Vec<&dyn oracle::sql_type::ToSql> {
    op.delivery
        .iter()
        .flat_map(|d| d.binds.iter())
        .map(|v| v as &dyn oracle::sql_type::ToSql)
        .collect()
}

pub(super) fn run(
    conn: &Connection,
    sql: &str,
    mode: Mode,
    active: &mut Option<Active>,
    read_transaction: &mut bool,
    op: &Operation,
) -> Result<Event> {
    let started = Instant::now();
    let read_only = op.read_only();
    let statements = if read_only {
        read_only_statements(sql)?
    } else {
        checked_statements(sql)?
    };
    if statements.is_empty() {
        return Err("Informe um comando SQL ou PL/SQL.".into());
    }
    let single = statements.len() == 1;
    if !single && op.delivery.as_ref().is_some_and(|d| !d.binds.is_empty()) {
        return Err("Parâmetros vinculados exigem um único comando.".into());
    }
    if read_only {
        op.check()?;
        conn.execute("SET TRANSACTION READ ONLY", &[])?;
        *read_transaction = true;
    }
    let paged = single && mode == Mode::Editor;
    let mut remaining = if single { QUERY_BYTES } else { SCRIPT_BYTES };
    let mut result = QueryResult::default();
    let mut commit = SqlCommit::plan(op, &statements);
    let mut dml_pending = false;
    for (i, &sql) in statements.iter().enumerate() {
        op.check()?;
        let stmt = conn
            .statement(sql)
            .prefetch_rows(database::QUERY_BATCH_SIZE as u32)
            .lob_locator()
            .exclude_from_cache()
            .build()?;
        if !stmt.is_query() {
            if read_only {
                return Err(READ_ONLY.into());
            }
            if stmt.is_dml() || stmt.is_plsql() {
                commit.before_write(|| super::transaction_open(conn))?;
                op.check()?;
            }
            if stmt.is_dml() {
                dml_pending = true;
            } else if stmt.is_ddl()
                || matches!(
                    stmt.statement_type(),
                    StatementType::Commit | StatementType::Rollback
                )
            {
                dml_pending = false;
            }
            if let Err(err) = execute(conn, sql, stmt, mode, op, &mut result) {
                if single || err.disconnected() || matches!(err, Failure::Uncertain(_)) {
                    return Err(err);
                }
                return Err(format!("Falha no comando {} de {}. Os comandos anteriores podem ter sido executados. {err}",i+1, statements.len()).into());
            }
            continue;
        }
        let mut rows = stmt.into_result_set::<Row>(&bind_args(op))?;
        if remaining == 0 || result.sets.len() >= 100 {
            result.truncated = true;
            continue;
        }
        let limit = if mode == Mode::Table {
            usize::MAX
        } else if paged {
            database::QUERY_BATCH_SIZE
        } else {
            MAX_ROWS
        };
        let (mut set, end) = batch(false, &mut rows, op, limit, &mut remaining)?;
        if single && matches!(mode, Mode::Table | Mode::Editor) {
            result.read_query = true;
            if let Some(delivery) = &op.delivery {
                delivery.preview(&set);
            }
            result.grid = Some(if read_only {
                Err(READ_ONLY.into())
            } else {
                grid::identify(conn, sql, &mut set).map_err(|e| op.auxiliary_error(e))
            });
            op.check()?;
        }
        result.sets.push(set);
        match end {
            End::Done => (),
            End::Limit => result.truncated = true,
            End::More if paged => {
                let (lease, released) = oneshot::channel();
                let id = NEXT_CURSOR.fetch_add(1, Ordering::Relaxed);
                *active = Some(Active {
                    id,
                    rows,
                    released,
                    last_use: Instant::now(),
                    remaining,
                });
                result.cursor = Some(GridCursor { id, lease });
            }
            End::More => result.truncated |= rows.next().transpose()?.is_some(),
        }
    }
    let committed = commit.finish(op, || Ok(conn.commit()?))?;
    if dml_pending && !committed {
        result
            .notices
            .push_str("Use COMMIT para confirmar as alterações ou ROLLBACK para desfazê-las.\n");
    }
    if result.truncated {
        result.notices.push_str(if single && remaining == 0 {
            QUERY_LIMIT
        } else {
            SCRIPT_LIMIT
        });
    }
    if mode == Mode::Editor && !result.sets.is_empty() && result.grid.is_none() {
        result.grid = Some(Err(
            "Para editar, execute um SELECT de uma tabela por vez.".into()
        ));
    }
    result.elapsed = started.elapsed();
    Ok(Event::Finished(result))
}

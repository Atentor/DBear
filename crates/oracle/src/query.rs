pub(crate) mod compile;
pub(crate) mod output;
use super::{Operation, Result, autocommit::SqlCommit, grid, lobs};
use database::{
    Event, GridCursor, MAX_ROWS, QueryResult, ResultSet,
    oracle_sql::{Kind, checked_statements, tokens},
};
use oracledb::{Connection, Cursor};
use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);
pub(super) const IDLE: Duration = Duration::from_secs(120);
const MAX_SETS: usize = 100;
const MAX_SCRIPT_BYTES: usize = 16 * 1024 * 1024;
const MAX_QUERY_BYTES: usize = 64 * 1024 * 1024;
const QUERY_LIMIT: &str =
    "Resultado parcial. Limite de 64 MiB. Refine a consulta para obter os dados restantes.\n";
pub(super) const READ_ONLY: &str =
    "Perfil somente leitura na IDE. Execute apenas consultas SELECT sem bloqueio de linhas.";

pub(super) fn read_only_statements(sql: &str) -> std::result::Result<Vec<&str>, String> {
    let statements = checked_statements(sql)?;
    if statements.is_empty() || statements.iter().any(|sql| !read_only_select(sql)) {
        return Err(READ_ONLY.into());
    }
    Ok(statements)
}

fn read_only_select(sql: &str) -> bool {
    let mut code = tokens(sql).filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment));
    let Some((Kind::Word, mut previous)) = code.next() else {
        return false;
    };
    if !(previous.eq_ignore_ascii_case("select") || previous.eq_ignore_ascii_case("with")) {
        return false;
    }
    let mut found_select = previous.eq_ignore_ascii_case("select");
    let mut nesting = 0_usize;
    for (kind, word) in code {
        if kind == Kind::Word
            && (word.eq_ignore_ascii_case("nextval")
                || previous.eq_ignore_ascii_case("for") && word.eq_ignore_ascii_case("update")
                || previous.eq_ignore_ascii_case("with")
                    && (word.eq_ignore_ascii_case("function")
                        || word.eq_ignore_ascii_case("procedure")))
        {
            return false;
        }
        if !found_select {
            match word {
                "(" => nesting += 1,
                ")" => nesting = nesting.saturating_sub(1),
                _ if nesting == 0 && kind == Kind::Word => {
                    if word.eq_ignore_ascii_case("select") {
                        found_select = true;
                    } else if ["insert", "update", "delete", "merge"]
                        .iter()
                        .any(|keyword| word.eq_ignore_ascii_case(keyword))
                    {
                        return false;
                    }
                }
                _ => {}
            }
        }
        previous = word;
    }
    found_select
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Execute,
    Designer,
    Editor,
    Table,
}

pub(super) struct Active {
    cursor: Cursor,
    id: u64,
    released: oneshot::Receiver<()>,
    last_used: Instant,
    remaining: usize,
    rows_sent: usize,
}

pub(super) fn new_handle() -> (GridCursor, oneshot::Receiver<()>) {
    let (lease, released) = oneshot::channel();
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    (GridCursor { id, lease }, released)
}

impl Active {
    pub(super) fn account_for_lobs(&mut self, bytes: usize) {
        self.remaining = self.remaining.saturating_sub(bytes);
        self.last_used = Instant::now();
    }

    pub(super) fn expired(&mut self) -> bool {
        self.last_used.elapsed() >= IDLE
            || !matches!(
                self.released.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            )
    }
}

fn batch(
    exporting: bool,
    cursor: &mut Cursor,
    op: &Operation,
    limit: usize,
    remaining: &mut usize,
    page: &mut lobs::Page,
) -> Result<(ResultSet, bool)> {
    let mut set = ResultSet {
        columns: cursor
            .columns()
            .iter()
            .map(|c| c.name().to_string())
            .collect(),
        column_types: cursor.columns().iter().map(|c| c.data_type()).collect(),
        ..Default::default()
    };
    while set.rows.len() < limit {
        // Stop before consuming a row. Unlike a grid, the exporter releases the previous
        // batch, so only the current page and one potentially wide row need to fit.
        if exporting && *remaining <= MAX_QUERY_BYTES - 4 * 1024 * 1024 {
            return Ok((set, true));
        }
        op.check()?;
        let Some(row) = cursor.next() else {
            return Ok((set, false));
        };
        let (cells, pending) = page.decode(row?, set.rows.len(), op)?;
        let bytes: usize = cells
            .iter()
            .map(|cell| size_of::<Option<String>>() + cell.as_ref().map_or(0, String::len))
            .sum();
        let bytes = bytes + size_of::<Vec<Option<String>>>();
        if bytes > *remaining {
            *remaining = 0;
            return Ok((set, true));
        }
        *remaining -= bytes;
        page.push(pending);
        set.rows.push(cells);
    }
    Ok((set, true))
}

pub(super) fn fetch(
    exporting: bool,
    active: &mut Option<Active>,
    handle: GridCursor,
    batch_size: usize,
    lobs: &mut lobs::Store,
    op: &Operation,
) -> Result<Event> {
    if handle.lease.is_closed() || active.as_ref().is_none_or(|c| c.id != handle.id) {
        return Err("Cursor encerrado. Execute a consulta novamente.".into());
    }
    let started = Instant::now();
    let mut c = active.take().unwrap();
    if c.expired() {
        return Err("Cursor encerrado. Execute a consulta novamente.".into());
    }
    // Explicit bulk reads and CSV export always need the complete values.
    let mut page = lobs.page(batch_size == database::QUERY_BATCH_SIZE, c.rows_sent);
    let mut budget = MAX_QUERY_BYTES;
    let remaining = if exporting {
        &mut budget
    } else {
        &mut c.remaining
    };
    let (set, more) = batch(
        exporting,
        &mut c.cursor,
        op,
        batch_size,
        remaining,
        &mut page,
    )?;
    let limited = *remaining == 0;
    c.rows_sent += set.rows.len();
    let mut result = QueryResult {
        sets: vec![set],
        pending_lobs: lobs.retain(page, c.remaining),
        elapsed: started.elapsed(),
        ..Default::default()
    };
    if more && limited {
        result.truncated = true;
        result.notices.push_str(QUERY_LIMIT);
    } else if more {
        c.last_used = Instant::now();
        *active = Some(c);
        result.cursor = Some(handle);
    }
    Ok(Event::Finished(result))
}

pub(super) fn run(
    conn: &Connection,
    sql: &str,
    mode: Mode,
    active: &mut Option<Active>,
    lobs: &mut lobs::Store,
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
    let mut result = QueryResult::default();
    let single = statements.len() == 1;
    let binds: Vec<&dyn oracledb::ToDbValue> = op
        .delivery
        .iter()
        .flat_map(|d| d.binds.iter())
        .map(|v| v as &dyn oracledb::ToDbValue)
        .collect();
    if !binds.is_empty() && !single {
        return Err("Parâmetros vinculados exigem um único comando.".into());
    }
    if read_only {
        op.check()?;
        conn.execute("SET TRANSACTION READ ONLY", &[])?;
        *read_transaction = true;
    }
    let paged = single && mode == Mode::Editor;
    let mut remaining = if single {
        MAX_QUERY_BYTES
    } else {
        MAX_SCRIPT_BYTES
    };
    let mut commit = SqlCommit::plan(op, &statements);
    let mut dml_pending = false;
    for (index, &sql) in statements.iter().enumerate() {
        op.check()?;
        // Never use ensure_fully_parsed() here. It executes DDL on the server.
        let mut builder = conn.statement(sql)?.fetch_lobs().exclude_from_cache();
        if paged {
            // Fetch exactly one editor page. Keep LOB locators and the existing
            // fetch array size so the cursor never buffers an extra page here.
            builder = builder.prefetch_rows(database::QUERY_BATCH_SIZE as u32);
        }
        let mut stmt = builder.build()?;
        if stmt.is_query() {
            let mut cursor = stmt.query(&binds)?;
            if result.sets.len() >= MAX_SETS || remaining == 0 {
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
            let defer = paged && op.delivery.as_ref().is_some_and(|d| d.defer_lobs);
            let mut page = lobs.page(defer, 0);
            let (mut set, full) = batch(false, &mut cursor, op, limit, &mut remaining, &mut page)?;
            if single && matches!(mode, Mode::Editor | Mode::Table) {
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
            result.pending_lobs = lobs.retain(page, remaining);
            let rows_sent = set.rows.len();
            result.sets.push(set);
            if full && remaining == 0 {
                result.truncated = true;
            } else if full && paged {
                let (handle, released) = new_handle();
                *active = Some(Active {
                    cursor,
                    id: handle.id,
                    released,
                    last_used: Instant::now(),
                    remaining,
                    rows_sent,
                });
                result.cursor = Some(handle);
            } else if full {
                result.truncated |= cursor.next().transpose()?.is_some()
                    || result.sets.last().is_some_and(|set| set.rows.len() < limit);
            }
        } else {
            if read_only {
                return Err(READ_ONLY.into());
            }
            let plsql = stmt.is_plsql();
            if stmt.is_dml() || plsql {
                commit.before_write(|| grid::transaction_open(conn))?;
                op.check()?;
            }
            if plsql {
                conn.execute("BEGIN SYS.DBMS_OUTPUT.ENABLE(1000000); END;", &[])?;
                op.check()?;
            }
            let previous_warning = conn.last_warning()?;
            let done = match stmt.execute(&binds) {
                Ok(done) => done,
                Err(err) => {
                    if plsql {
                        op.changes.executed(sql, false, true);
                        let _ = conn.execute("BEGIN SYS.DBMS_OUTPUT.DISABLE; END;", &[]);
                    }
                    let error = crate::Failure::from(err);
                    if error.disconnected() || single {
                        return Err(error);
                    }
                    return Err(format!("Falha no comando {} de {}. Os comandos anteriores podem ter sido executados. {error}", index+1, statements.len()).into());
                }
            };
            op.changes.executed(sql, stmt.is_ddl(), plsql);
            if stmt.is_dml() {
                result.affected = result.affected.saturating_add(done.rows_affected());
                dml_pending = true;
            } else if stmt.is_ddl()
                || sql.eq_ignore_ascii_case("commit")
                || sql.eq_ignore_ascii_case("rollback")
            {
                dml_pending = false;
            }
            let warning = conn.last_warning()?;
            if stmt.is_ddl()
                && (mode == Mode::Designer || warning.is_some())
                && let Some(message) = compile::check(conn, sql)?
            {
                return Err(message.into());
            }
            if warning != previous_warning
                && let Some(warning) = warning
            {
                if mode == Mode::Designer && warning.contains("compilation") {
                    return Err(
                        format!("Confira a compilação do objeto no Oracle. {warning}").into(),
                    );
                }
                result.notices.push_str(&warning);
                result.notices.push('\n');
            }
            if plsql && let Err(err) = output::drain(conn, op, &mut result.notices) {
                if err.disconnected() {
                    return Err(err);
                }
                let _ = conn.execute("BEGIN SYS.DBMS_OUTPUT.DISABLE; END;", &[]);
                result.notices.push_str(&format!(
                    "Bloco executado. Falha ao ler DBMS_OUTPUT. {err}\n"
                ));
            }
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
            "Resultado parcial. Scripts guardam até 100 resultados, 1.000 linhas por consulta e 16 MiB. Execute a consulta separadamente no editor para obter mais linhas.\n"
        });
    }
    if mode == Mode::Editor && result.grid.is_none() && !result.sets.is_empty() {
        result.grid = Some(Err(
            "Para editar, execute um SELECT de uma tabela por vez.".into()
        ));
    }
    result.elapsed = started.elapsed();
    Ok(Event::Finished(result))
}

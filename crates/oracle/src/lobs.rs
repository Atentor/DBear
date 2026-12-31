//! Native Oracle locators stay on the session worker. A single lease covers
//! the currently unmaterialized cells of one result, even after its last page.
use crate::{Operation, Result, query, values};
use database::{Event, GridCursor, LobValue, ReadBudget};
use oracledb::{DB_TYPE_BLOB, DB_TYPE_NCLOB, Lob, Row};
use std::time::Instant;
use tokio::sync::oneshot;

const MAX_LOCATORS: usize = 4096;
const CLOSED: &str =
    "Os LOBs desta consulta não estão mais disponíveis. Execute a consulta novamente.";
const TOO_LARGE: &str =
    "Os LOBs excedem o limite de memória da consulta. Selecione menos linhas ou colunas.";

#[derive(Default)]
pub(super) struct Store {
    pending: Option<Pending>,
}

struct Pending {
    id: u64,
    query_remaining: usize,
    released: oneshot::Receiver<()>,
    last_used: Instant,
    rows: Vec<RowLobs>,
    count: usize,
}

fn released(lease: &mut oneshot::Receiver<()>) -> bool {
    !matches!(lease.try_recv(), Err(oneshot::error::TryRecvError::Empty))
}

pub(super) struct RowLobs {
    index: usize,
    remaining: usize,
    cells: Vec<(usize, Lob)>,
}

/// Stage one page until all its rows have passed the query budget and the
/// command has completed. A failed fetch must not affect earlier pages.
pub(super) struct Page {
    offset: usize,
    slots: usize,
    rows: Vec<RowLobs>,
    count: usize,
}

impl Page {
    pub(super) fn decode(
        &self,
        row: Row,
        index: usize,
        op: &Operation,
    ) -> Result<(Vec<Option<String>>, RowLobs)> {
        let mut pending = RowLobs {
            index: self.offset + index,
            remaining: values::MAX_ROW,
            cells: Vec::new(),
        };
        let mut marker_bytes = 0;
        let cells = values::decode(row, |col, mut lob| {
            // Beyond the session cap, read the remaining values normally.
            if self.count + pending.cells.len() >= self.slots {
                return values::lob(lob, Some(op));
            }
            // For scalar CLOB, NCLOB and BLOB columns the native driver
            // decodes size alongside the locator, without a separate request.
            let size = lob.get_size()?;
            if size == 0 {
                return Ok(String::new());
            }
            let (kind, units) = if lob.db_type() == DB_TYPE_BLOB {
                ("BLOB", "bytes")
            } else if lob.db_type() == DB_TYPE_NCLOB {
                ("NCLOB", "unidades UTF-16")
            } else {
                ("CLOB", "unidades UTF-16")
            };
            let marker = format!("[{kind} não carregado · {size} {units}]");
            marker_bytes += marker.len();
            pending.cells.push((col, lob));
            Ok(marker)
        })?;
        if !pending.cells.is_empty() {
            // Replacements count instead of the markers, alongside ordinary
            // columns and any LOBs already read on this row.
            pending.remaining -=
                cells.iter().flatten().map(String::len).sum::<usize>() - marker_bytes;
        }
        Ok((cells, pending))
    }

    pub(super) fn push(&mut self, row: RowLobs) {
        if !row.cells.is_empty() {
            self.count += row.cells.len();
            self.rows.push(row);
        }
    }
}

impl Store {
    pub(super) fn is_empty(&self) -> bool {
        self.pending.is_none()
    }

    pub(super) fn reap(&mut self) {
        if self.pending.as_mut().is_some_and(|pending| {
            pending.last_used.elapsed() >= query::IDLE || released(&mut pending.released)
        }) {
            self.pending = None;
        }
    }

    pub(super) fn page(&mut self, defer: bool, offset: usize) -> Page {
        self.reap();
        // Only the first page may establish a lease. Once the grid can be
        // edited, local inserts and deletes could change the row indices.
        let slots = if defer && (offset == 0 || !self.is_empty()) {
            MAX_LOCATORS - self.pending.as_ref().map_or(0, |p| p.count)
        } else {
            0
        };
        Page {
            offset,
            slots,
            rows: Vec::new(),
            count: 0,
        }
    }

    pub(super) fn retain(&mut self, page: Page, query_remaining: usize) -> Option<GridCursor> {
        if let Some(pending) = &mut self.pending {
            pending.query_remaining = query_remaining;
            pending.last_used = Instant::now();
            pending.count += page.count;
            pending.rows.extend(page.rows);
            return None;
        }
        if page.count == 0 {
            return None;
        }
        let (handle, released) = query::new_handle();
        self.pending = Some(Pending {
            id: handle.id,
            query_remaining,
            released,
            last_used: Instant::now(),
            rows: page.rows,
            count: page.count,
        });
        Some(handle)
    }

    /// Copy one locator on its owning worker. Neither advance the grid cursor
    /// nor materialize the rest of the result. Publish only a complete file.
    pub(super) fn save(&mut self, req: database::LobExport, op: &Operation) -> Result<Event> {
        use std::io::{Read, Seek, Write};
        self.reap();
        let pending = self
            .pending
            .as_mut()
            .filter(|p| p.id == req.id)
            .ok_or(CLOSED)?;
        let (_, lob) = pending
            .rows
            .iter_mut()
            .find(|r| r.index == req.row)
            .and_then(|r| r.cells.iter_mut().find(|(c, _)| *c == req.column))
            .ok_or("A célula selecionada não possui um LOB pendente.")?;
        op.check()?;
        let binary = lob.db_type() == DB_TYPE_BLOB;
        let expected = lob.get_size()?;
        let dir = req.path.parent().ok_or("Selecione um destino válido.")?;
        let io_error = |e: std::io::Error| format!("Não foi possível salvar o LOB. {e}");
        let mut file = tempfile::NamedTempFile::new_in(dir).map_err(io_error)?;
        lob.rewind().map_err(io_error)?;
        let copied = (|| -> Result<u64> {
            let mut block = vec![0; 96 * 1024];
            let mut units = 0;
            let mut bytes = 0u64;
            loop {
                op.check()?;
                if released(&mut pending.released) {
                    return Err(CLOSED.into());
                }
                let n = lob.read(&mut block).map_err(|err| {
                    match err.downcast::<oracledb::Error>() {
                        Ok(e) => crate::Failure::Driver(e),
                        Err(e) => crate::Failure::from(format!("Falha ao ler o LOB. {e}")),
                    }
                })?;
                if n == 0 {
                    break;
                }
                units += if binary {
                    n
                } else {
                    std::str::from_utf8(&block[..n])
                        .map_err(|_| "O CLOB contém um bloco UTF-8 inválido.")?
                        .encode_utf16()
                        .count()
                };
                file.write_all(&block[..n]).map_err(io_error)?;
                bytes += n as u64;
            }
            if units != expected {
                return Err(
                    "O Oracle retornou um LOB incompleto. O arquivo anterior foi preservado."
                        .into(),
                );
            }
            file.as_file().sync_all().map_err(io_error)?;
            Ok(bytes)
        })();
        lob.rewind().map_err(io_error)?;
        pending.last_used = Instant::now();
        let bytes = copied?;
        op.check()?;
        if released(&mut pending.released) {
            return Err(CLOSED.into());
        }
        file.persist(req.path).map_err(|e| io_error(e.error))?;
        Ok(Event::LobSaved { id: req.id, bytes })
    }

    pub(super) fn load(
        &mut self,
        id: u64,
        cursor: &mut Option<query::Active>,
        op: &Operation,
    ) -> Result<Event> {
        self.reap();
        if self.pending.as_ref().is_none_or(|p| p.id != id) {
            return Err(CLOSED.into());
        }
        op.check()?;
        let mut pending = self.pending.take().unwrap();
        // Reject batches already too large at the advertised sizes before
        // the first LOB read. UTF-8 may expand, so check actual sizes too.
        let limit = pending.query_remaining.min(ReadBudget::query_limit());
        let mut available = limit;
        for row in &mut pending.rows {
            let mut row_available = row.remaining;
            for (_, lob) in &mut row.cells {
                let bytes = values::minimum_lob_bytes(lob)?;
                row_available = row_available.checked_sub(bytes).ok_or(values::LARGE_ROW)?;
                available = available.checked_sub(bytes).ok_or(TOO_LARGE)?;
            }
        }
        let mut remaining = limit;
        let mut cells = Vec::with_capacity(pending.count);
        for row in pending.rows {
            let mut row_remaining = row.remaining;
            for (col, lob) in row.cells {
                op.check()?;
                if released(&mut pending.released) {
                    return Err(CLOSED.into());
                }
                let value = values::lob(lob, Some(op))?;
                row_remaining = row_remaining
                    .checked_sub(value.len())
                    .ok_or(values::LARGE_ROW)?;
                remaining = remaining.checked_sub(value.capacity()).ok_or(TOO_LARGE)?;
                cells.push(LobValue {
                    row: row.index,
                    col,
                    value,
                });
            }
        }
        op.check()?;
        if released(&mut pending.released) {
            return Err(CLOSED.into());
        }
        if let Some(cursor) = cursor {
            cursor.account_for_lobs(limit - remaining);
        }
        Ok(Event::LobsLoaded { id, cells })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_first_page_can_start_deferring_values_and_idle_leases_expire() {
        let mut store = Store::default();
        assert_eq!(store.page(true, 0).slots, MAX_LOCATORS);
        assert_eq!(store.page(false, 0).slots, 0);
        assert_eq!(store.page(true, 100).slots, 0);
        let (handle, released) = query::new_handle();
        store.pending = Some(Pending {
            id: handle.id,
            query_remaining: 1024,
            released,
            last_used: Instant::now(),
            rows: Vec::new(),
            count: MAX_LOCATORS - 1,
        });
        assert_eq!(store.page(true, 100).slots, 1);
        assert_eq!(store.page(false, 100).slots, 0);
        store.pending.as_mut().unwrap().last_used -= query::IDLE;
        store.reap();
        assert!(handle.lease.is_closed());
        assert!(store.is_empty());
        assert_eq!(store.page(true, 200).slots, 0);
    }
}

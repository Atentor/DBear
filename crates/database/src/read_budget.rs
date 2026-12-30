//! Bound retained grid data across all providers and open tabs. These limits
//! cover projected cell values and row storage, not total process RSS.
use crate::{LobValue, QueryResult, ResultSet};
use std::sync::{
    LazyLock,
    atomic::{AtomicUsize, Ordering},
};

const MIB: usize = 1024 * 1024;

fn limit(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n != 0)
        .and_then(|n| n.checked_mul(MIB))
        .unwrap_or(default * MIB)
}

static QUERY: LazyLock<usize> = LazyLock::new(|| limit("DBEAR_QUERY_LIMIT_MIB", 64));
static ALL: LazyLock<usize> = LazyLock::new(|| limit("DBEAR_RESULTS_LIMIT_MIB", 512));
static USED: AtomicUsize = AtomicUsize::new(0);

#[derive(Default, Debug)]
pub struct ReadBudget(usize);

impl Drop for ReadBudget {
    fn drop(&mut self) {
        USED.fetch_sub(self.0, Ordering::Relaxed);
    }
}

impl ReadBudget {
    pub const NOTICE: &str = "Resultado parcial. Limite de memória da consulta ou das grades atingido. Feche resultados ou restrinja a consulta.\n";

    pub fn query_limit() -> usize {
        (*QUERY).min(*ALL)
    }

    pub fn total_limit() -> usize {
        *ALL
    }

    pub fn bytes(&self) -> usize {
        self.0
    }

    fn retain(&mut self, sets: &mut [ResultSet], query: usize, all: usize) -> bool {
        let mut fits = true;
        for set in sets {
            let mut kept = 0;
            for row in &set.rows {
                let bytes = size_of::<Vec<Option<String>>>()
                    + row.capacity() * size_of::<Option<String>>()
                    + row.iter().flatten().map(String::capacity).sum::<usize>();
                if !fits
                    || bytes > query.saturating_sub(self.0)
                    || USED
                        .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                            used.checked_add(bytes).filter(|&n| n <= all)
                        })
                        .is_err()
                {
                    fits = false;
                    break;
                }
                self.0 += bytes;
                kept += 1;
            }
            if kept < set.rows.len() {
                set.rows.truncate(kept);
                set.rows.shrink_to_fit();
            }
        }
        fits
    }
}

impl QueryResult {
    /// A locator batch is indivisible. Validate lease, physical indices and
    /// retained bytes before making any column editable or exportable.
    pub fn apply_lobs(&mut self, id: u64, cells: Vec<LobValue>) -> Result<(), String> {
        let mismatch = "Os LOBs não correspondem à consulta. Execute a consulta novamente.";
        if self.pending_lobs.as_ref().is_none_or(|c| c.id != id) || cells.is_empty() {
            return Err(mismatch.into());
        }
        let [set] = self.sets.as_mut_slice() else {
            return Err(mismatch.into());
        };
        let mut extra = 0usize;
        let mut previous = None;
        for cell in &cells {
            let key = (cell.row, cell.col);
            if previous.is_some_and(|p| p >= key) {
                return Err(mismatch.into());
            }
            previous = Some(key);
            if self.truncated && cell.row >= set.rows.len() {
                continue;
            }
            let old = set
                .rows
                .get(cell.row)
                .and_then(|row| row.get(cell.col))
                .and_then(Option::as_ref)
                .ok_or(mismatch)?;
            extra = extra.saturating_add(cell.value.capacity().saturating_sub(old.capacity()));
        }
        if extra > ReadBudget::query_limit().saturating_sub(self.budget.0)
            || USED
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                    used.checked_add(extra).filter(|&n| n <= *ALL)
                })
                .is_err()
        {
            return Err(ReadBudget::NOTICE.into());
        }
        self.budget.0 += extra;
        for cell in cells {
            if let Some(row) = set.rows.get_mut(cell.row) {
                row[cell.col] = Some(cell.value);
            }
        }
        self.pending_lobs = None;
        Ok(())
    }

    /// Charge only incoming rows. Never rescan the existing grid or retain
    /// incomplete rows. Dropping a cursor handle also releases the server portal.
    pub fn retain_grid(&mut self) {
        if !self
            .budget
            .retain(&mut self.sets, ReadBudget::query_limit(), *ALL)
        {
            self.truncated = true;
            self.cursor = None;
            self.notices.push_str(ReadBudget::NOTICE);
        }
    }

    pub fn retain_more(&mut self, batch: &mut Self) {
        if !self
            .budget
            .retain(&mut batch.sets, ReadBudget::query_limit(), *ALL)
        {
            batch.truncated = true;
            batch.cursor = None;
            batch.notices.push_str(ReadBudget::NOTICE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_stale_or_invalid_lobs_before_replacing_any_cell() {
        let (lease, _receiver) = tokio::sync::oneshot::channel();
        let mut result = QueryResult {
            pending_lobs: Some(crate::GridCursor { id: 1, lease }),
            sets: vec![ResultSet {
                rows: vec![vec![Some("preview".into())]],
                ..Default::default()
            }],
            ..Default::default()
        };
        let value = |row| LobValue {
            row,
            col: 0,
            value: "complete".into(),
        };
        assert!(result.apply_lobs(2, vec![value(0)]).is_err());
        assert!(result.apply_lobs(1, vec![value(0), value(1)]).is_err());
        assert!(result.apply_lobs(1, vec![value(0), value(0)]).is_err());
        assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("preview"));
        assert!(result.pending_lobs.is_some());
        assert_eq!(result.budget.bytes(), 0);
    }

    #[test]
    fn aggregate_limit_is_released_and_only_complete_rows_survive() {
        let page = || ResultSet {
            rows: vec![vec![Some("a".to_owned())], vec![Some("b".to_owned())]],
            ..Default::default()
        };
        let row = size_of::<Vec<Option<String>>>() + size_of::<Option<String>>() + 1;
        let mut a = ReadBudget::default();
        let mut b = ReadBudget::default();
        let mut first = [page()];
        assert!(!a.retain(&mut first, row, row * 2));
        assert_eq!(first[0].rows.len(), 1);
        let mut second = [page()];
        assert!(!b.retain(&mut second, row * 3, row * 2));
        assert_eq!(second[0].rows.len(), 1);
        assert_eq!(b.bytes(), row);
        drop(a);
        assert!(!b.retain(&mut [page()], row * 2, row * 2));
        assert_eq!(b.bytes(), row * 2);
        drop(b);
        assert_eq!(USED.load(Ordering::Relaxed), 0);
    }
}

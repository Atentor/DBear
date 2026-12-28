//! Bound retained grid data across all providers and open tabs. These limits
//! cover projected cell values and row storage, not total process RSS.
use crate::{QueryResult, ResultSet};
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

static QUERY: LazyLock<usize> = LazyLock::new(|| limit("DBEAR_QUERY_LIMIT_MIB", 32));
static ALL: LazyLock<usize> = LazyLock::new(|| limit("DBEAR_RESULTS_LIMIT_MIB", 256));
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

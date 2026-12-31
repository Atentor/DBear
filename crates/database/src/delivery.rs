use crate::{Command, Engine, QUERY_BATCH_SIZE, ResultSet, Wake};
use std::{
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

/// A single, transient read-only page. The definitive result retains the lease,
/// edit metadata and all rows. A dropped receiver can't affect another execution.
pub struct FirstPage {
    pub set: ResultSet,
    pub elapsed: Duration,
}

pub struct PageDelivery {
    pub defer_lobs: bool,
    /// The editor request must execute as a read-only query on its own transaction.
    pub read_only: bool,
    /// Transient positional input for a single interactive statement. These
    /// values must not be copied into history, errors or workspace snapshots.
    pub binds: Vec<Option<String>>,
    started: Instant,
    wake: Wake,
    sender: Mutex<Option<mpsc::Sender<FirstPage>>>,
}

impl PageDelivery {
    pub fn new(wake: Wake, defer_lobs: bool) -> (Self, mpsc::Receiver<FirstPage>) {
        let (tx, rx) = mpsc::channel();
        (
            Self {
                started: Instant::now(),
                sender: Mutex::new(Some(tx)),
                wake,
                defer_lobs,
                read_only: false,
                binds: Vec::new(),
            },
            rx,
        )
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    pub fn preview(&self, set: &ResultSet) {
        let Some(sender) = self.sender.lock().unwrap().take() else {
            return;
        };
        // Never duplicate large LOBs or bulk results while the UI is busy.
        const LIMIT: usize = 1024 * 1024;
        if set.rows.is_empty() || set.rows.len() > QUERY_BATCH_SIZE {
            return;
        }
        let mut bytes = set
            .columns
            .iter()
            .chain(&set.column_types)
            .map(|s| size_of::<String>() + s.len())
            .sum::<usize>();
        for row in &set.rows {
            bytes += size_of::<Vec<Option<String>>>()
                + row.len() * size_of::<Option<String>>()
                + row.iter().flatten().map(String::len).sum::<usize>();
            if bytes > LIMIT {
                return;
            }
        }
        let page = FirstPage {
            elapsed: self.elapsed(),
            set: ResultSet {
                columns: set.columns.clone(),
                column_types: set.column_types.clone(),
                rows: set.rows.clone(),
                ..Default::default()
            },
        };
        if sender.send(page).is_ok() {
            (self.wake)();
        }
    }
}

impl Command {
    /// Route editor requests through the same validation, transaction and
    /// cancellation paths as the corresponding non-interactive commands.
    pub fn into_request(self, engine: Engine) -> (Self, Option<PageDelivery>) {
        match self {
            Self::Interactive {
                sql,
                script,
                delivery,
            } => {
                let command = if script && engine == Engine::PostgreSql {
                    Self::GridScript(sql)
                } else {
                    Self::GridQuery(sql)
                };
                (command, Some(delivery))
            }
            other => (other, None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_is_never_an_editor_query() {
        for engine in [Engine::PostgreSql, Engine::Oracle] {
            assert!(matches!(
                Command::Ping.into_request(engine),
                (Command::Ping, None)
            ));
        }
    }

    #[test]
    fn preview_is_bounded_and_single_use() {
        let set = ResultSet {
            rows: vec![vec![Some("a".into())]],
            ..Default::default()
        };
        let (d, rx) = PageDelivery::new(Box::new(|| {}), false);
        d.preview(&set);
        d.preview(&set);
        assert_eq!(rx.try_recv().unwrap().set.rows, set.rows);
        assert!(rx.try_recv().is_err());
        let (d, rx) = PageDelivery::new(Box::new(|| panic!()), false);
        d.preview(&ResultSet {
            rows: vec![vec![Some("a".repeat(1024 * 1024))]],
            ..Default::default()
        });
        assert!(rx.try_recv().is_err());
    }
}

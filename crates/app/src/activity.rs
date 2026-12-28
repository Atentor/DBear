//! Volatile editor session details. Never serialize history into workspace snapshots.
use super::{Command, Event, Id, Instant, Live, milliseconds};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct HistoryEntry {
    pub connection: Option<Id>,
    pub sql: String,
    session: u64,
    started: Instant,
    summary: Option<String>,
}

impl HistoryEntry {
    pub(super) fn new(connection: Option<Id>, session: u64, sql: String) -> Self {
        Self {
            connection,
            sql,
            session,
            started: Instant::now(),
            summary: None,
        }
    }

    pub fn caption(&self) -> String {
        format!(
            "Sessão {}  ·  {}",
            self.session,
            self.summary.as_deref().unwrap_or("Executando…")
        )
    }

    pub(super) fn finish(history: &mut [Self], session: u64, event: &Event) {
        let Some(entry) = history
            .iter_mut()
            .find(|h| h.session == session && h.summary.is_none())
        else {
            return;
        };
        let status = match event {
            Event::Finished(r) => {
                let rows: usize = r.sets.iter().map(|s| s.rows.len()).sum();
                if r.truncated {
                    format!("Parcial · {rows} exibidas")
                } else if r.cursor.is_some() {
                    format!("Lote · {rows} linhas")
                } else if r.sets.is_empty() {
                    format!("Concluído · {} afetadas", r.affected)
                } else {
                    format!("Concluído · {rows} linhas")
                }
            }
            Event::Disconnected(_) => "Sessão perdida".into(),
            Event::Error(s)
                if s.contains("57014") || s.contains("ORA-01013") || s.contains("cancelada") =>
            {
                "Cancelado".into()
            }
            Event::Error(_) => "Erro".into(),
            _ => return,
        };
        entry.summary = Some(format!(
            "{} · {status}",
            milliseconds(entry.started.elapsed())
        ));
    }
}

#[derive(PartialEq, Eq, Default, Clone, Copy, Debug)]
pub enum Transaction {
    #[default]
    Idle,
    Open,
    Aborted,
    Unknown,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum TxRequest {
    Inspect,
    Commit,
    Rollback,
}

pub struct Activity {
    pub number: u64,
    pub transaction: Transaction,
    pub pending: Option<TxRequest>,
    pub tabs: Vec<Id>,
    pub(super) inspect_after_refresh: bool,
}

impl Default for Activity {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            number: NEXT.fetch_add(1, Ordering::Relaxed),
            transaction: Transaction::Idle,
            pending: None,
            tabs: Vec::new(),
            inspect_after_refresh: false,
        }
    }
}

impl Activity {
    pub fn label(&self) -> &'static str {
        match (self.pending, self.transaction) {
            (Some(TxRequest::Commit), _) => "Confirmando…",
            (Some(TxRequest::Rollback), _) => "Revertendo…",
            (Some(TxRequest::Inspect), _) => "Verificando…",
            (None, Transaction::Idle) => "Sem transação",
            (None, Transaction::Open) => "Transação aberta",
            (None, Transaction::Aborted) => "Transação abortada",
            (None, Transaction::Unknown) => "Estado incerto",
        }
    }
}

impl Live {
    pub fn transaction_request(&mut self, request: TxRequest) -> Result<(), String> {
        if self.busy() {
            return Err("A sessão está ocupada.".into());
        }
        let command = match request {
            TxRequest::Inspect => Command::CheckTransaction,
            TxRequest::Commit if self.activity.transaction == Transaction::Open => {
                Command::Execute("COMMIT".into())
            }
            TxRequest::Rollback
                if matches!(
                    self.activity.transaction,
                    Transaction::Open | Transaction::Aborted
                ) =>
            {
                Command::Execute("ROLLBACK".into())
            }
            _ => return Err("O estado da transação mudou. Verifique a sessão.".into()),
        };
        self.session.send(command)?;
        self.activity.pending = Some(request);
        Ok(())
    }

    pub(super) fn transaction_response(
        &mut self,
        request: TxRequest,
        event: &Event,
    ) -> Result<(), String> {
        self.activity.transaction = Transaction::Unknown;
        match (request, event) {
            (TxRequest::Inspect, Event::TransactionOpen(false)) => {
                self.activity.transaction = Transaction::Idle;
                self.activity.tabs.clear();
            }
            (TxRequest::Inspect, Event::TransactionOpen(true)) => {
                self.activity.transaction = Transaction::Open
            }
            (TxRequest::Inspect, Event::TransactionAborted) => {
                self.activity.transaction = Transaction::Aborted
            }
            (TxRequest::Commit | TxRequest::Rollback, Event::Finished(_)) => {
                self.transaction_request(TxRequest::Inspect)?;
            }
            (_, Event::Error(e) | Event::Disconnected(e)) => return Err(e.clone()),
            _ => return Err("Resposta inesperada ao consultar a transação.".into()),
        }
        Ok(())
    }
}

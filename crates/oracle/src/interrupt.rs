//! Non-terminal status is polled by the UI. A stop request never releases
//! the shared connection for another command before the worker has replied.
use super::{Operation, Result};
use database::OperationStatus;
use std::{
    sync::{Arc, Weak, atomic::Ordering, mpsc},
    time::Duration,
};

pub(super) fn timeout() -> Duration {
    let seconds = std::env::var("DBEAR_ORACLE_CALL_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .filter(|s| (1..=86_400).contains(s))
        .unwrap_or(60);
    Duration::from_secs(seconds)
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum SavePhase {
    #[default]
    Applying,
    Confirming,
    Undoing,
}

impl Operation {
    /// Mark pending grid writes for rollback. Never call ALTER SYSTEM or
    /// OCIBreak during a save, including while its COMMIT is in flight.
    pub(super) fn request_stop(&self) -> bool {
        if let Some(phase) = &self.saving {
            let phase = phase.lock().unwrap();
            if *phase == SavePhase::Applying {
                self.cancelled.store(true, Ordering::Release);
            }
            return false;
        }
        !self.cancelled.swap(true, Ordering::AcqRel) && self.interruptible
    }

    pub(super) fn confirm_save(&self) -> Result<()> {
        let mut phase = self.saving.as_ref().map(|p| p.lock().unwrap());
        self.check()?;
        if let Some(phase) = phase.as_deref_mut() {
            *phase = SavePhase::Confirming;
        }
        Ok(())
    }

    pub(super) fn undo_save(&self) {
        if let Some(phase) = &self.saving {
            *phase.lock().unwrap() = SavePhase::Undoing;
        }
    }

    pub(super) fn report_failure(&self, error: impl std::fmt::Display) {
        self.cancel_issue.get_or_init(|| format!(
            "O Oracle não confirmou a interrupção. Confira o resultado antes de repetir. {error}"
        ));
    }

    pub(super) fn interrupt_oci(&self) {
        // Before set_oci(), the worker still has to pass check() before
        // issuing any SQL. A late request must not affect the next command.
        if let Some(conn) = self.oci.get().and_then(Weak::upgrade) {
            let done = self.finished.lock().unwrap();
            if !*done && let Err(err) = conn.break_execution() {
                self.report_failure(err);
            }
        }
    }

    pub(super) fn status(&self) -> Option<OperationStatus> {
        let cancelled = self.cancelled.load(Ordering::Acquire);
        let (message, can_cancel) = if let Some(phase) = &self.saving {
            match *phase.lock().unwrap() {
                SavePhase::Applying if cancelled => (
                    "Cancelamento solicitado. Aguarde a conclusão da chamada atual e a reversão.",
                    false,
                ),
                SavePhase::Applying => ("Aplicando o lote no Oracle…", true),
                SavePhase::Confirming => ("Confirmando o lote no Oracle…", false),
                SavePhase::Undoing => ("Aguardando a confirmação da reversão…", false),
            }
        } else if let Some(issue) = self.cancel_issue.get() {
            return Some(OperationStatus {
                message: format!("Aguardando o servidor. {issue}"),
                can_cancel: false,
            });
        } else if cancelled {
            ("Cancelamento solicitado. Aguardando o Oracle…", false)
        } else {
            ((*self.metadata_query.lock().unwrap())?, true)
        };
        Some(OperationStatus {
            message: message.into(),
            can_cancel,
        })
    }

    /// Clients before OCI 18 have no per-call timeout. Bound interruptible
    /// operations there using the same break path as an explicit cancellation.
    pub(super) fn watch_legacy(self: &Arc<Self>) -> Result<mpsc::Sender<()>> {
        self.watch_legacy_for(timeout())
    }

    fn watch_legacy_for(self: &Arc<Self>, limit: Duration) -> Result<mpsc::Sender<()>> {
        let (alive, end) = mpsc::channel();
        let op = self.clone();
        std::thread::Builder::new()
            .name("oci-timeout".into())
            .spawn(move || {
                if matches!(end.recv_timeout(limit), Err(mpsc::RecvTimeoutError::Timeout))
                    && op.request_stop()
                {
                    op.cancel_issue.get_or_init(|| "Tempo limite da operação Oracle excedido. Confira o resultado antes de repetir.".into());
                    op.interrupt_oci();
                }
            })
            .map_err(|e| format!("Não foi possível configurar o prazo da operação Oracle. {e}"))?;
        Ok(alive)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn legacy_watchdog_expires_only_the_current_operation() {
        let op = Arc::new(Operation {
            interruptible: true,
            ..Default::default()
        });
        let _alive = op.watch_legacy_for(Duration::ZERO).unwrap();
        let start = std::time::Instant::now();
        while op.cancel_issue.get().is_none() {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(op.check().is_err());
        assert!(
            op.cancel_issue
                .get()
                .unwrap()
                .contains("Tempo limite da operação Oracle")
        );
        assert!(!op.request_stop());
        let next = Arc::new(Operation {
            interruptible: true,
            ..Default::default()
        });
        drop(next.watch_legacy().unwrap());
        assert!(next.check().is_ok());
    }

    #[test]
    fn cancel_and_commit_cannot_both_claim_a_save() {
        let operation = || Operation {
            saving: Some(Mutex::default()),
            ..Default::default()
        };
        let cancelled = operation();
        assert!(cancelled.status().unwrap().can_cancel);
        assert!(!cancelled.request_stop());
        assert!(!cancelled.status().unwrap().can_cancel);
        assert!(cancelled.confirm_save().is_err());
        let committing = operation();
        committing.confirm_save().unwrap();
        assert!(!committing.request_stop());
        assert!(!committing.status().unwrap().can_cancel);
        assert!(committing.check().is_ok());
    }
}

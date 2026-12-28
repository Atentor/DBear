//! One editor submission is one unit for automatic COMMIT. Both Oracle
//! drivers must keep their own autocommit disabled for metadata and saves.
use super::{Operation, Result};
use database::oracle_sql::{Kind, tokens};

#[derive(PartialEq, Eq)]
pub(super) enum SqlCommit {
    Manual,
    CheckBeforeWrite,
    Pending,
}

fn transaction_control(sql: &str) -> bool {
    let mut code = tokens(sql).filter(|(kind, _)| !matches!(kind, Kind::Space | Kind::Comment));
    let Some((Kind::Word, head)) = code.next() else {
        return false;
    };
    ["SAVEPOINT", "COMMIT", "ROLLBACK"]
        .iter()
        .any(|word| head.eq_ignore_ascii_case(word))
        || head.eq_ignore_ascii_case("SET")
            && code
                .next()
                .is_some_and(|(_, word)| word.eq_ignore_ascii_case("TRANSACTION"))
}

impl SqlCommit {
    pub(super) fn plan(op: &Operation, statements: &[&str]) -> Self {
        if op.autocommit && !statements.iter().any(|sql| transaction_control(sql)) {
            Self::CheckBeforeWrite
        } else {
            Self::Manual
        }
    }

    // Probe once, only if the driver encounters DML or a PL/SQL block.
    // A preexisting transaction (including an earlier failed script) belongs
    // to the user, even if this submission has autocommit enabled.
    pub(super) fn before_write(&mut self, open: impl FnOnce() -> Result<bool>) -> Result<()> {
        if *self == Self::CheckBeforeWrite {
            *self = if open()? { Self::Manual } else { Self::Pending };
        }
        Ok(())
    }

    pub(super) fn finish(
        self,
        op: &Operation,
        commit: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        if self != Self::Pending {
            return Ok(false);
        }
        // Wait for a concurrent break, then fence off subsequent OCIBreak
        // and ALTER SYSTEM requests before sending the final COMMIT.
        {
            let mut finished = op.finished.lock().unwrap();
            op.check()?;
            *finished = true;
        }
        if let Err(error) = commit() {
            if error.disconnected() {
                return Err(error);
            }
            return Err(format!(
                "O Oracle não confirmou o COMMIT automático. Confira a transação antes de repetir. {error}"
            ).into());
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auto() -> Operation {
        Operation {
            autocommit: true,
            ..Operation::default()
        }
    }

    #[test]
    fn explicit_controls_and_preexisting_work_remain_manual() {
        let op = auto();
        for sql in [
            "/* teste */ SAvepoint inicial",
            "set /* plano */ transaction read write",
            "ROLLBACK TO inicial",
            "-- fim\nCOMMIT WORK",
        ] {
            let mut plan = SqlCommit::plan(&op, &["update t set x=1", sql]);
            plan.before_write(|| panic!("no probe expected")).unwrap();
            assert!(!plan.finish(&op, || panic!("unexpected COMMIT")).unwrap());
        }
        let mut plan = SqlCommit::plan(&op, &["update t set x=1"]);
        plan.before_write(|| Ok(true)).unwrap();
        assert!(!plan.finish(&op, || panic!("unexpected COMMIT")).unwrap());
    }

    #[test]
    fn commits_once_after_writes_and_never_after_cancellation() {
        let statements = ["update t set x='COMMIT'", "begin p; end;"];
        for cancel in [true, false] {
            let op = auto();
            let mut plan = SqlCommit::plan(&op, &statements);
            plan.before_write(|| Ok(false)).unwrap();
            plan.before_write(|| panic!("repeated probe")).unwrap();
            if cancel {
                op.request_stop();
            }
            let mut called = false;
            let result = plan.finish(&op, || {
                assert!(*op.finished.lock().unwrap());
                called = true;
                Ok(())
            });
            assert_eq!(called, !cancel);
            assert_eq!(result.is_err(), cancel);
        }
    }
}

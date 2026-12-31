//! Explicit allowlist for local acknowledgements. No statements, user notes,
//! diagnostics, profile secrets, result values or replay data belong here.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationKind {
    Commit,
    Rollback,
    Savepoint(u32),
    RollbackTo(u32),
    Release(u32),
    Designer,
    Grid,
    Definition,
    Administration,
    Generated,
    Manual,
    Backup,
    Restore,
    PumpMonitor,
    PumpImport,
    PumpExport,
    Cancel(i32),
    Terminate(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OperationResult {
    Acknowledged,
    Completed,
    Error,
    Unknown,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OperationTarget {
    pub engine: database::Engine,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub container: Option<String>,
    pub schema: String,
    pub user: String,
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct OperationRecord {
    pub serial: u64,
    pub timestamp: u64,
    pub session: Option<u64>,
    pub target: OperationTarget,
    pub operation: OperationKind,
    pub result: OperationResult,
    pub checked_at: Option<u64>,
}

impl OperationRecord {
    pub fn pending(&self) -> bool {
        self.result == OperationResult::Unknown && self.checked_at.is_none()
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct OperationHistory {
    pub retain: bool,
    pub records: VecDeque<OperationRecord>,
}

impl OperationHistory {
    pub(super) fn is_empty(&self) -> bool {
        !self.retain && self.records.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn legacy_defaults_are_empty_and_unprotected_records_are_rejected() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.operation_history.is_empty());
        assert!(
            !serde_json::to_string(&settings)
                .unwrap()
                .contains("operation_history")
        );
        assert!(
            serde_json::from_str::<Settings>(
                r#"{"operation_history":{"retain":true,"records":[]}}"#
            )
            .is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    fn protected_operation_history_round_trips_on_disk_and_rejects_corruption() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fixture-settings.json");
        let mut settings = Settings::default();
        settings
            .operation_history
            .records
            .push_back(OperationRecord {
                serial: 9,
                timestamp: 1234,
                session: Some(3),
                target: OperationTarget {
                    engine: database::Engine::PostgreSql,
                    host: "db.fixture.internal".into(),
                    port: 5432,
                    database: "books-test".into(),
                    container: None,
                    schema: "private-data".into(),
                    user: "operator-example".into(),
                    role: None,
                    object: None,
                },
                operation: OperationKind::Commit,
                result: OperationResult::Unknown,
                checked_at: None,
            });
        settings.write(&path).unwrap();
        let contents = std::fs::read_to_string(&path).unwrap();
        for word in [
            "db.fixture.internal",
            "books-test",
            "private-data",
            "operator-example",
            "Commit",
            "Unknown",
        ] {
            assert!(!contents.contains(word));
        }
        let opened = Settings::read(&path).unwrap();
        let item = &opened.operation_history.records[0];
        assert!(item.pending());
        assert_eq!(item.target.user, "operator-example");
        let broken = r#"{"operation_history":"00"}"#;
        std::fs::write(&path, broken).unwrap();
        assert!(Settings::read(&path).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), broken);
    }
}

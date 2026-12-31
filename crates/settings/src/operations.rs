//! Explicit allowlist for local acknowledgements. No statements, user notes,
//! diagnostics, profile secrets, result values or replay data belong here.
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
};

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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OperationId {
    origin: Option<[u64; 2]>,
    serial: u64,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<[u64; 2]>,
    pub serial: u64,
    pub timestamp: u64,
    pub session: Option<u64>,
    pub target: OperationTarget,
    pub operation: OperationKind,
    pub result: OperationResult,
    pub checked_at: Option<u64>,
}

impl OperationRecord {
    pub fn id(&self) -> OperationId {
        OperationId {
            origin: self.origin,
            serial: self.serial,
        }
    }

    pub fn pending(&self) -> bool {
        self.result == OperationResult::Unknown && self.checked_at.is_none()
    }
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationHistory {
    pub retain: bool,
    pub records: VecDeque<OperationRecord>,
}

impl OperationHistory {
    pub(super) fn is_empty(&self) -> bool {
        !self.retain && self.records.is_empty()
    }

    /// Apply only changes made by this window. A concurrent change to an
    /// existing entry takes precedence over a stale edit of the same entry.
    pub(super) fn merge(&mut self, before: &Self, after: &Self) {
        if before.retain != after.retain {
            self.retain = after.retain;
        }
        let original: HashMap<_, _> = before.records.iter().map(|r| (r.id(), r)).collect();
        let edited: HashMap<_, _> = after.records.iter().map(|r| (r.id(), r)).collect();
        self.records.retain_mut(|current| {
            if original.get(&current.id()).copied() != Some(current) {
                return true;
            }
            let Some(&next) = edited.get(&current.id()) else {
                return false;
            };
            if current != next {
                *current = next.clone();
            }
            true
        });
        let existing: HashSet<_> = self.records.iter().map(OperationRecord::id).collect();
        self.records.extend(
            after
                .records
                .iter()
                .filter(|r| !original.contains_key(&r.id()) && !existing.contains(&r.id()))
                .cloned(),
        );
        self.records
            .make_contiguous()
            .sort_by_key(|r| Reverse((r.timestamp, r.origin, r.serial)));
        let mut remaining = if self.retain { 300 } else { 0 };
        self.records.retain(|r| {
            if r.pending() {
                return true;
            }
            if remaining == 0 {
                return false;
            }
            remaining -= 1;
            true
        });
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
    fn pending(origin: Option<[u64; 2]>) -> OperationRecord {
        OperationRecord {
            origin,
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
        }
    }

    #[cfg(windows)]
    #[test]
    fn protected_operation_history_round_trips_and_preserves_corruption() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fixture-settings.json");
        let mut settings = Settings {
            operation_history_base: Some(OperationHistory::default()),
            ..Default::default()
        };
        settings.operation_history.records.push_back(pending(None));
        settings.write(&path).unwrap();
        let private = crate::private_path(&path);
        let contents = std::fs::read_to_string(&private).unwrap();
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
        std::fs::write(&private, broken).unwrap();
        let mut loaded = Settings::read(&path).unwrap();
        assert!(loaded.private_warning.is_some());
        assert!(loaded.operation_history.is_empty());
        loaded.write(&path).unwrap();
        assert_eq!(
            crate::read_document(&private).unwrap()[crate::HISTORY],
            "00"
        );

        loaded.operation_history_base = Some(OperationHistory::default());
        loaded
            .operation_history
            .records
            .push_back(pending(Some([12, 34])));
        loaded.write(&path).unwrap();
        let contents = crate::read_document(&private).unwrap();
        assert_eq!(
            contents[crate::PRIVATE_RECOVERY],
            serde_json::json!([
                {"field": crate::HISTORY, "value": "00"}
            ])
        );
        assert_eq!(
            Settings::read(&path)
                .unwrap()
                .operation_history
                .records
                .len(),
            1
        );
    }

    #[cfg(windows)]
    #[test]
    fn concurrent_ledger_changes_merge_and_stale_preferences_leave_them_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let mut stale = Settings::read(&path).unwrap();
        let simultaneous = std::sync::Barrier::new(2);
        std::thread::scope(|threads| {
            for window in [1, 2] {
                let (path, simultaneous) = (&path, &simultaneous);
                threads.spawn(move || {
                    let mut settings = Settings::read(path).unwrap();
                    settings.operation_history_base = Some(settings.operation_history.clone());
                    settings
                        .operation_history
                        .records
                        .push_back(pending(Some([window, 1])));
                    simultaneous.wait();
                    settings.write(path).unwrap();
                });
            }
        });
        stale.dark = true;
        stale.write(&path).unwrap();
        let mut reviewed = Settings::read(&path).unwrap();
        assert!(reviewed.dark);
        assert_eq!(reviewed.operation_history.records.len(), 2);
        assert_ne!(
            reviewed.operation_history.records[0].id(),
            reviewed.operation_history.records[1].id()
        );

        let outdated_base = reviewed.operation_history.clone();
        reviewed.operation_history_base = Some(outdated_base.clone());
        let mut discarded = reviewed.operation_history.records.pop_front().unwrap();
        reviewed.write(&path).unwrap();

        stale.operation_history = outdated_base;
        stale.write(&path).unwrap();
        assert_eq!(
            Settings::read(&path)
                .unwrap()
                .operation_history
                .records
                .len(),
            1
        );

        // A concurrent edit of a previously discarded record must not create it again.
        discarded.checked_at = Some(42);
        stale.operation_history_base = Some(stale.operation_history.clone());
        *stale.operation_history.records.front_mut().unwrap() = discarded;
        stale.write(&path).unwrap();
        let final_history = Settings::read(&path).unwrap().operation_history;
        assert_eq!(final_history.records.len(), 1);
        assert!(final_history.records[0].pending());
    }

    #[cfg(windows)]
    #[test]
    fn v015_preferences_resave_keeps_private_data_and_cleared_legacy_binds() {
        use crate::{ParameterValue, SavedSql, SqlLibrary};
        use database::Profile;
        use std::{collections::BTreeMap, fs, path::PathBuf};

        // This is the public schema emitted by v0.1.15: unknown fields are
        // ignored on load and absent from its complete replacement on save.
        type LegacyParameters = BTreeMap<String, BTreeMap<String, String>>;
        #[derive(Default, Serialize, Deserialize)]
        #[serde(default)]
        struct PreviousSettings {
            #[serde(skip_serializing_if = "LegacyParameters::is_empty")]
            parameter_values: LegacyParameters,
            dark: bool,
            profiles: Vec<Profile>,
            #[serde(default, skip_serializing_if = "Option::is_none")]
            postgres_bin: Option<PathBuf>,
        }

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let sidecar = crate::private_path(&path);
        let mut previous = PreviousSettings::default();
        previous
            .parameter_values
            .entry("db".into())
            .or_default()
            .insert(":cleared".into(), "old secret".into());
        fs::write(&path, serde_json::to_vec(&previous).unwrap()).unwrap();
        let mut combined = Settings::read(&path).unwrap();
        assert!(combined.parameter_values["db"].contains_key(":cleared"));
        combined
            .parameter_values
            .get_mut("db")
            .unwrap()
            .remove(":cleared");
        combined
            .parameter_values
            .get_mut("db")
            .unwrap()
            .insert(":new".into(), ParameterValue::Legacy("private bind".into()));
        combined.sql_libraries.insert(
            "db".into(),
            SqlLibrary {
                days: 1,
                entries: vec![SavedSql {
                    sql: "SELECT 'private favorite'".into(),
                    timestamp: 1,
                    duration_ms: 1,
                    summary: "saved".into(),
                    favorite: true,
                }],
            },
        );
        combined.operation_history_base = Some(OperationHistory::default());
        combined.operation_history.records.push_back(pending(None));
        combined.write(&path).unwrap();

        let recovery = serde_json::json!([{"field": crate::HISTORY, "value": "00"}]);
        let mut stored = crate::read_document(&sidecar).unwrap();
        stored.insert(crate::PRIVATE_RECOVERY.into(), recovery.clone());
        fs::write(&sidecar, serde_json::to_vec(&stored).unwrap()).unwrap();
        let initial = fs::read(&sidecar).unwrap();
        let mut ordinary = Settings::read(&path).unwrap();
        ordinary.dark = true;
        ordinary.write(&path).unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), initial);

        // An old window still has the cleared input in memory. Its preference
        // change also introduces a fresh old-format input and a new profile.
        previous.dark = false;
        previous.profiles.push(Profile {
            name: "Editado na versão anterior".into(),
            ..Default::default()
        });
        previous
            .parameter_values
            .get_mut("db")
            .unwrap()
            .insert(":legacy_new".into(), "added on rollback".into());
        fs::write(&path, serde_json::to_vec(&previous).unwrap()).unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), initial);
        let reopened = Settings::read(&path).unwrap();
        assert_eq!(reopened.profiles[0].name, "Editado na versão anterior");
        assert!(!reopened.dark);
        assert!(reopened.operation_history.records[0].pending());
        assert!(reopened.sql_libraries["db"].entries[0].favorite);
        assert!(reopened.parameter_values["db"].contains_key(":new"));
        assert!(reopened.parameter_values["db"].contains_key(":legacy_new"));
        assert!(!reopened.parameter_values["db"].contains_key(":cleared"));
        let public = crate::read_document(&path).unwrap();
        for field in [
            crate::HISTORY,
            crate::LIBRARIES,
            crate::PARAMETERS,
            crate::PRIVATE_RECOVERY,
            crate::LEGACY_PARAMETERS,
        ] {
            assert!(!public.contains_key(field));
        }
        assert_eq!(
            crate::read_document(&sidecar).unwrap()[crate::PRIVATE_RECOVERY],
            recovery
        );
    }

    #[cfg(windows)]
    #[test]
    fn retry_after_partial_move_of_combined_settings_is_idempotent() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let private = crate::private_path(&path);
        let mut combined = Settings::default();
        combined.operation_history.records.push_back(pending(None));
        combined
            .parameter_values
            .entry("db".into())
            .or_default()
            .insert(
                ":parameter".into(),
                crate::ParameterValue::Legacy("local".into()),
            );
        let mut document = serde_json::to_value(&combined).unwrap();
        document[crate::PRIVATE_RECOVERY] =
            serde_json::json!([{ "field": crate::LIBRARIES, "value": "11" }]);
        fs::write(&path, document.to_string()).unwrap();
        let reopened = Settings::read(&path).unwrap();
        assert_eq!(reopened.operation_history.records.len(), 1);
        assert!(reopened.parameter_values["db"].contains_key(":parameter"));
        let original = fs::read(&private).unwrap();
        // A crash after the private file was durable would have left this same public source.
        fs::write(&path, document.to_string()).unwrap();
        assert_eq!(
            Settings::read(&path)
                .unwrap()
                .operation_history
                .records
                .len(),
            1
        );
        assert_eq!(fs::read(&private).unwrap(), original);
        assert!(
            !crate::read_document(&path)
                .unwrap()
                .contains_key(crate::HISTORY)
        );
    }

    #[test]
    fn malformed_sidecar_keeps_public_profiles_available_and_private_writes_fail() {
        use std::fs;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("settings.json");
        let private = crate::private_path(&path);
        let mut settings = Settings::default();
        settings.profiles.push(database::Profile::default());
        settings.write(&path).unwrap();
        fs::write(&private, b"{incomplete").unwrap();
        let mut opened = Settings::read(&path).unwrap();
        assert_eq!(opened.profiles.len(), 1);
        assert!(opened.private_warning.is_some());
        opened.dark = true;
        opened.write(&path).unwrap();
        assert!(Settings::read(&path).unwrap().dark);
        opened.operation_history_base = Some(OperationHistory::default());
        assert!(opened.write(&path).is_err());
        assert_eq!(fs::read(&private).unwrap(), b"{incomplete");
    }
}

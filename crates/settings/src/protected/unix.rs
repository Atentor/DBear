//! The settings lock serializes creation of the first key. Only the key is in
//! Secret Service / Keychain. Each settings section is separately authenticated.
#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store;
use keyring_core::{Entry, Error, api::CredentialStoreApi};
use ring::aead::{self, Aad, LessSafeKey, Nonce, UnboundKey};
use std::sync::OnceLock;
#[cfg(target_os = "linux")]
use zbus_secret_service_keyring_store::Store;
use zeroize::Zeroizing;

pub(crate) const PREFIX: &str = "DBear-v1:";
const UNAVAILABLE: &str =
    "Chave dos dados privados indisponível. Desbloqueie o cofre do sistema e reabra o DBear.";
const INVALID: &str = "Não foi possível autenticar os dados privados do editor.";
type Key = Zeroizing<Vec<u8>>;

fn entry(account: &str) -> Result<Entry, &'static str> {
    Store::new()
        .and_then(|store| store.build("DBear", account, None))
        .map_err(|_| UNAVAILABLE)
}

fn random_key() -> Result<Key, &'static str> {
    let mut key = Zeroizing::new(vec![0; aead::AES_256_GCM.key_len()]);
    getrandom::fill(&mut key).map_err(|_| UNAVAILABLE)?;
    Ok(key)
}

struct Vault {
    account: String,
    key: OnceLock<Result<Key, &'static str>>,
}

impl Vault {
    fn new(account: String) -> Self {
        Self {
            account,
            key: OnceLock::new(),
        }
    }

    fn key(&self, create: bool) -> Result<LessSafeKey, &'static str> {
        // Cache both success and failure. A locked keyring must not prompt on
        // each autosave. Reopening also reloads skipped data before any edits.
        let key = self
            .key
            .get_or_init(|| {
                #[cfg(test)]
                if self.account.is_empty() {
                    return random_key();
                }
                let entry = entry(&self.account)?;
                let key = match entry.get_secret() {
                    Ok(bytes) => Zeroizing::new(bytes),
                    Err(Error::NoEntry) if create => {
                        let key = random_key()?;
                        entry.set_secret(&key).map_err(|_| UNAVAILABLE)?;
                        let stored = Zeroizing::new(entry.get_secret().map_err(|_| UNAVAILABLE)?);
                        if key != stored {
                            return Err(UNAVAILABLE);
                        }
                        key
                    }
                    _ => return Err(UNAVAILABLE),
                };
                (key.len() == aead::AES_256_GCM.key_len())
                    .then_some(key)
                    .ok_or(UNAVAILABLE)
            })
            .as_ref()
            .map_err(|_| UNAVAILABLE)?;
        let key = UnboundKey::new(&aead::AES_256_GCM, key).map_err(|_| UNAVAILABLE)?;
        Ok(LessSafeKey::new(key))
    }
}

fn with_vault<T>(f: impl FnOnce(&Vault) -> T) -> T {
    #[cfg(test)]
    if let Some(vault) = TEST_VAULT.with(|v| v.borrow().clone()) {
        return f(&vault);
    }
    static VAULT: OnceLock<Vault> = OnceLock::new();
    f(VAULT.get_or_init(|| {
        Vault::new(if cfg!(test) {
            String::new()
        } else {
            "private-settings-v1".into()
        })
    }))
}

pub(crate) fn available() -> bool {
    with_vault(|vault| !matches!(vault.key.get(), Some(Err(_))))
}

// A caller can save a new public snapshot without reading the existing
// settings first. Never mint a replacement key in front of existing data.
pub(crate) fn require_existing_key() {
    with_vault(|vault| {
        if vault.key.get().is_none() {
            let _ = vault.key(false);
        }
    });
}

pub(super) fn seal(section: &str, mut data: Zeroizing<Vec<u8>>) -> Result<Vec<u8>, &'static str> {
    let mut nonce = [0; aead::NONCE_LEN];
    getrandom::fill(&mut nonce).map_err(|_| UNAVAILABLE)?;
    with_vault(|vault| vault.key(true))?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(section),
            &mut *data,
        )
        .map_err(|_| INVALID)?;
    let mut sealed = nonce.to_vec();
    sealed.extend_from_slice(&data);
    Ok(sealed)
}

pub(super) fn open(section: &str, data: Vec<u8>) -> Result<Key, &'static str> {
    let mut data = Zeroizing::new(data);
    let (nonce, payload) = data.split_at_mut_checked(aead::NONCE_LEN).ok_or(INVALID)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| INVALID)?;
    let plain = with_vault(|vault| vault.key(false))?
        .open_in_place(nonce, Aad::from(section), payload)
        .map_err(|_| INVALID)?;
    Ok(Zeroizing::new(plain.to_vec()))
}

#[cfg(test)]
thread_local! {
    static TEST_VAULT: std::cell::RefCell<Option<std::rc::Rc<Vault>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{OperationHistory, ParameterValue, SavedSql, Settings, SqlLibrary};
    use std::{fs, rc::Rc};

    #[test]
    fn unix_private_fields_authenticate_contents_and_context() {
        let first = seal("one", Zeroizing::new(b"secret".to_vec())).unwrap();
        let mut second = seal("one", Zeroizing::new(b"secret".to_vec())).unwrap();
        assert_ne!(first, second);
        assert_eq!(&**open("one", first.clone()).unwrap(), b"secret");
        assert!(open("two", first).is_err());
        *second.last_mut().unwrap() ^= 1;
        assert!(open("one", second).is_err());
        assert!(open("one", vec![1; 4]).is_err());
    }

    #[test]
    fn unix_migrates_combined_maps_and_never_copies_new_plaintext_from_an_old_window() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let legacy = serde_json::json!({
            "protected_parameters":{"p":{":id":"personal-bind"}},
            "sql_libraries":{"p":{"days":7,"entries":[{"sql":"SELECT sensitive_value","summary":"row","timestamp":4,"duration_ms":1,"favorite":true}]}}
        });
        fs::write(&path, legacy.to_string()).unwrap();
        let saved = Settings::read(&path).unwrap();
        assert!(saved.private_warning.is_none());
        assert!(saved.parameter_values["p"].contains_key(":id"));
        assert!(saved.sql_libraries["p"].entries[0].favorite);
        let sidecar = crate::private_path(&path);
        let private = fs::read_to_string(&sidecar).unwrap();
        for file in [private.clone(), fs::read_to_string(&path).unwrap()] {
            assert!(!file.contains("personal-bind") && !file.contains("sensitive_value"));
        }
        let changed = r#"{"parameter_values":{"p":{":new":"new-bind"}}}"#;
        fs::write(&path, changed).unwrap();
        assert!(saved.write(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), changed);
        assert_eq!(fs::read_to_string(&sidecar).unwrap(), private);
        let reopened = Settings::read(&path).unwrap();
        assert!(reopened.parameter_values["p"].contains_key(":new"));
        assert!(reopened.parameter_values["p"].contains_key(":id"));
        assert!(!fs::read_to_string(&sidecar).unwrap().contains("new-bind"));
    }

    // Replace the cache only for this test's thread. A new cache exercises
    // the same path as reopening the IDE and reading the key from the vault.
    fn reopen(account: &str) {
        TEST_VAULT.with(|v| v.replace(Some(Rc::new(Vault::new(account.into())))));
    }

    #[test]
    #[ignore = "Creates a temporary Secret Service / Keychain entry, then deletes it"]
    fn unix_private_vault_round_trip() {
        let mut id = [0; 16];
        getrandom::fill(&mut id).unwrap();
        let account = format!("test-settings-{:032x}", u128::from_le_bytes(id));
        let item = entry(&account).unwrap();
        assert!(matches!(item.get_secret(), Err(Error::NoEntry)));
        struct Temporary(Entry);
        impl Drop for Temporary {
            fn drop(&mut self) {
                TEST_VAULT.with(|v| v.replace(None));
                let _ = self.0.delete_credential();
            }
        }
        let item = Temporary(item);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let private = crate::private_path(&path);
        let mut original = Settings {
            operation_history_base: Some(OperationHistory::default()),
            ..Default::default()
        };
        original
            .parameter_values
            .entry("local".into())
            .or_default()
            .insert(
                ":param".into(),
                ParameterValue::Legacy("segredo-data".into()),
            );
        original.sql_libraries.insert(
            "local".into(),
            SqlLibrary {
                days: 7,
                entries: vec![SavedSql {
                    sql: "SELECT 'privado-á'".into(),
                    timestamp: 1,
                    duration_ms: 2,
                    summary: "consulta".into(),
                    favorite: true,
                }],
            },
        );
        original.operation_history.records.push_back(
            serde_json::from_value(serde_json::json!({
                "serial": 2, "timestamp": 1, "target":{
                    "engine":"PostgreSql","host":"test.invalid","port":5432,
                    "database":"fixture-database","schema":"public","user":"fixture-user"
                },
                "operation":"Commit","result":"Unknown"
            }))
            .unwrap(),
        );
        reopen(&account);
        original.write(&path).unwrap();
        let before = fs::read(&private).unwrap();
        for file in [&path, &private] {
            let disk = fs::read_to_string(file).unwrap();
            for secret in [
                "segredo-data",
                "privado-á",
                "SELECT",
                "fixture-database",
                "fixture-user",
            ] {
                assert!(!disk.contains(secret));
            }
        }
        let secret = Zeroizing::new(item.0.get_secret().unwrap());
        assert_eq!(secret.len(), 32);
        let check = || {
            let opened = Settings::read(&path).unwrap();
            assert!(opened.private_warning.is_none());
            assert!(opened.parameter_values == original.parameter_values);
            assert!(opened.sql_libraries == original.sql_libraries);
            assert!(opened.operation_history == original.operation_history);
        };
        reopen(&account);
        check();

        item.0.delete_credential().unwrap();
        reopen(&account);
        let mut changed = Settings::default();
        changed
            .parameter_values
            .entry("x".into())
            .or_default()
            .insert(":other".into(), ParameterValue::Legacy("new secret".into()));
        assert!(changed.write(&path).is_err());
        assert!(matches!(item.0.get_secret(), Err(Error::NoEntry)));
        assert_eq!(fs::read(&private).unwrap(), before);
        reopen(&account);
        let mut locked = Settings::read(&path).unwrap();
        assert!(locked.private_warning.is_some());
        assert!(!available());
        assert!(locked.parameter_values.is_empty() && locked.sql_libraries.is_empty());
        locked.dark = false;
        locked.write(&path).unwrap();
        assert!(!Settings::read(&path).unwrap().dark);
        assert!(original.write(&path).is_err());
        assert!(matches!(item.0.get_secret(), Err(Error::NoEntry)));
        assert_eq!(fs::read(&private).unwrap(), before);
        item.0.set_secret(&secret).unwrap();
        assert!(!available());
        reopen(&account);
        check();
        item.0.delete_credential().unwrap();
    }
}

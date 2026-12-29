pub mod credentials;
mod workspace;
pub use workspace::WorkspaceFile;

use database::Profile;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub type ParameterValues =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip_serializing_if = "ParameterValues::is_empty")]
    pub parameter_values: ParameterValues,
    pub dark: bool,
    pub profiles: Vec<Profile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgres_bin: Option<PathBuf>,
}

fn location() -> io::Result<PathBuf> {
    let dirs = ProjectDirs::from("", "Atentor", "RestGO DBAdmin")
        .ok_or_else(|| io::Error::other("Pasta de configurações indisponível"))?;
    Ok(dirs.config_local_dir().join("settings.json"))
}

impl Settings {
    pub fn load() -> io::Result<Self> {
        Self::read(&location()?)
    }

    fn read(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self) -> io::Result<()> {
        self.write(&location()?)
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        write_atomic(path, &serde_json::to_vec_pretty(self)?)
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Caminho inválido"))?;
    fs::create_dir_all(dir)?;
    // NamedTempFile uses mode 0600 on Unix. Keep it on the destination volume.
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_performance_setting_is_ignored_and_dropped_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let current = serde_json::to_value(Settings {
            dark: true,
            profiles: vec![Profile {
                name: "Produção".into(),
                credential_id: Some("saved".into()),
                ..Default::default()
            }],
            postgres_bin: Some("PostgreSQL 18/bin".into()),
            ..Default::default()
        })
        .unwrap();
        for mode in ["Automatic", "High", "Legacy"] {
            let mut old = current.clone();
            old["performance"] = mode.into();
            fs::write(&file, serde_json::to_vec(&old).unwrap()).unwrap();
            Settings::read(&file).unwrap().write(&file).unwrap();
            let saved: serde_json::Value =
                serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            assert_eq!(saved, current);
            assert!(saved.get("performance").is_none());
        }
    }

    #[test]
    fn old_oracle_services_preserve_native_tls_and_legacy_profiles_round_trip() {
        let old = r#"{"engine":"Oracle","name":"Produção","host":"db","port":2484,"database":"ORCL","user":"dev","tls":"VerifyFull","credential_id":"old"}"#;
        let mut profile: Profile = serde_json::from_str(old).unwrap();
        assert!(
            !profile.oracle_sid && !profile.oracle_legacy && profile.oracle_client_dir.is_empty()
        );
        assert_eq!(profile.tls, database::TlsMode::VerifyFull);
        assert_eq!(profile.credential_id.as_deref(), Some("old"));
        assert!(!profile.oracle_allow_10g && !Profile::default().oracle_allow_10g);
        let compatible = Profile {
            oracle_allow_10g: true,
            credential_id: None,
            ..profile.clone()
        };
        profile.oracle_sid = true;
        profile.oracle_legacy = true;
        profile.oracle_client_dir = r"C:\Oracle\instantclient_11_2".into();
        profile.tls = database::TlsMode::Disable;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let settings = Settings {
            profiles: vec![profile, compatible],
            ..Default::default()
        };
        settings.write(&file).unwrap();
        assert_eq!(Settings::read(&file).unwrap().profiles, settings.profiles);
    }

    #[test]
    fn autocommit_defaults_on_and_round_trips_per_profile() {
        let old = r#"{"name":"Local","host":"db","port":5432,"database":"a","user":"dev","tls":"Disable"}"#;
        let mut profile: Profile = serde_json::from_str(old).unwrap();
        assert!(profile.autocommit && Profile::default().autocommit);
        profile.autocommit = false;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let settings = Settings {
            profiles: vec![profile, Profile::default()],
            ..Default::default()
        };
        settings.write(&path).unwrap();
        assert_eq!(Settings::read(&path).unwrap().profiles, settings.profiles);
    }

    #[test]
    fn profile_round_trip_without_password() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let mut settings = Settings::read(&file).unwrap();
        use database::TlsMode;
        let modes = [TlsMode::VerifyFull, TlsMode::Require, TlsMode::Disable];
        for (accent, tls) in (0_u32..).zip(modes) {
            settings.profiles.push(Profile {
                name: "produção".into(),
                accent: Some(accent),
                show_all_databases: true,
                tls,
                ..Default::default()
            });
        }
        settings.write(&file).unwrap();
        settings.dark = true;
        settings.postgres_bin = Some(PathBuf::from("PostgreSQL 18/bin"));
        settings.write(&file).unwrap();
        let loaded = Settings::read(&file).unwrap();
        assert_eq!(loaded.profiles, settings.profiles);
        let mut legacy = serde_json::to_value(&loaded.profiles[0]).unwrap();
        legacy.as_object_mut().unwrap().remove("show_all_databases");
        legacy.as_object_mut().unwrap().remove("engine");
        legacy.as_object_mut().unwrap().remove("accent");
        assert_eq!(
            serde_json::from_value::<Profile>(legacy.clone())
                .unwrap()
                .engine,
            database::Engine::PostgreSql
        );
        let mut unknown = legacy.clone();
        unknown["engine"] = "not-installed".into();
        assert!(serde_json::from_value::<Profile>(unknown).is_err());
        let legacy = serde_json::from_value::<Profile>(legacy).unwrap();
        assert!(!legacy.show_all_databases);
        assert_eq!(legacy.accent, None);
        assert!(loaded.dark);
        assert_eq!(loaded.postgres_bin, settings.postgres_bin);
        assert!(!fs::read_to_string(file).unwrap().contains("password"));
    }
}

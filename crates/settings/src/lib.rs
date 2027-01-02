pub mod credentials;
mod operations;
mod protected;
mod storage;
mod workspace;
pub use operations::{
    OperationHistory, OperationId, OperationKind, OperationRecord, OperationResult, OperationTarget,
};
pub use workspace::WorkspaceFile;

/// This only inspects cached state. It never opens the vault on a UI frame.
pub fn private_available() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(unix)]
    {
        protected::unix::available()
    }
}

use database::Profile;
use directories::ProjectDirs;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub type ParameterValues =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, ParameterValue>>;

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SqlType {
    #[default]
    Auto,
    Text,
    Number,
    Date,
    Null,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Retention {
    #[default]
    Remember,
    Forget,
    Sensitive,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ParameterValue {
    Legacy(String),
    Input {
        kind: SqlType,
        retention: Retention,
        value: Option<String>,
    },
}

#[derive(Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SqlLibrary {
    pub days: u16,
    pub entries: Vec<SavedSql>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSql {
    pub sql: String,
    pub timestamp: u64,
    pub duration_ms: u64,
    pub summary: String,
    pub favorite: bool,
}

pub type SqlLibraries = std::collections::BTreeMap<String, SqlLibrary>;

pub type Shortcuts = std::collections::BTreeMap<String, Vec<String>>;

// An incompatible shortcut entry must not make saved connections unreadable.
fn read_shortcuts<'de, D: Deserializer<'de>>(d: D) -> Result<Shortcuts, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontChoice {
    #[serde(rename = "jetbrains_mono")]
    JetBrainsMono,
    #[serde(rename = "jetbrains_mono_nl")]
    JetBrainsMonoNl,
    Proportional,
    Monospace,
    #[default]
    #[serde(other)]
    Default,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FontWeight {
    Light,
    Regular,
    Semibold,
    Bold,
    #[default]
    #[serde(other)]
    Default,
}

impl FontWeight {
    fn is_default(&self) -> bool {
        *self == Self::Default
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontStyle {
    #[serde(
        deserialize_with = "FontStyle::deserialize_size",
        skip_serializing_if = "Option::is_none"
    )]
    pub size: Option<u8>,
    #[serde(skip_serializing_if = "FontWeight::is_default")]
    pub weight: FontWeight,
}

impl FontStyle {
    pub const MIN_SIZE: u8 = 10;
    pub const MAX_SIZE: u8 = 24;
    pub const BASE_SIZE: u8 = 13;
    pub const DEFAULT_SIZE: u8 = 14;

    pub fn resolved_size(self, default: f32) -> f32 {
        self.size
            .filter(Self::valid_size)
            .map_or(default, f32::from)
    }

    fn valid_size(size: &u8) -> bool {
        (Self::MIN_SIZE..=Self::MAX_SIZE).contains(size)
    }

    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    fn deserialize_size<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let size = serde_json::Value::deserialize(deserializer)?;
        Ok(size
            .as_u64()
            .and_then(|size| u8::try_from(size).ok())
            .filter(Self::valid_size))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontPreferences {
    pub general: FontChoice,
    pub grid: FontChoice,
    pub editor: FontChoice,
    #[serde(skip_serializing_if = "FontStyle::is_default")]
    pub general_style: FontStyle,
    #[serde(skip_serializing_if = "FontStyle::is_default")]
    pub grid_style: FontStyle,
    #[serde(skip_serializing_if = "FontStyle::is_default")]
    pub editor_style: FontStyle,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub setup_completed: bool,
    #[serde(
        deserialize_with = "read_shortcuts",
        skip_serializing_if = "Shortcuts::is_empty"
    )]
    pub shortcuts: Shortcuts,
    #[serde(
        rename = "protected_parameters",
        alias = "parameter_values",
        skip_serializing_if = "ParameterValues::is_empty",
        with = "protected"
    )]
    pub parameter_values: ParameterValues,
    #[serde(skip_serializing_if = "SqlLibraries::is_empty", with = "protected")]
    pub sql_libraries: SqlLibraries,
    #[serde(
        skip_serializing_if = "OperationHistory::is_empty",
        serialize_with = "protected::serialize",
        deserialize_with = "protected::deserialize_private"
    )]
    pub operation_history: OperationHistory,
    #[serde(skip)]
    pub operation_history_base: Option<OperationHistory>,
    #[serde(skip)]
    pub private_warning: Option<String>,
    pub dark: bool,
    pub auto_indent: bool,
    pub auto_pairs: bool,
    pub fonts: FontPreferences,
    pub profiles: Vec<Profile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub postgres_bin: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            setup_completed: false,
            shortcuts: Default::default(),
            parameter_values: Default::default(),
            sql_libraries: Default::default(),
            operation_history: Default::default(),
            operation_history_base: None,
            private_warning: None,
            dark: false,
            auto_indent: true,
            auto_pairs: true,
            fonts: Default::default(),
            profiles: Vec::new(),
            postgres_bin: None,
        }
    }
}

fn location() -> io::Result<PathBuf> {
    let dirs = ProjectDirs::from("", "Atentor", "RestGO DBAdmin")
        .ok_or_else(|| io::Error::other("Pasta de configurações indisponível"))?;
    Ok(dirs.config_local_dir().join("settings.json"))
}

#[cfg(test)]
use storage::private_path;
#[cfg(test)]
use storage::{HISTORY, LEGACY_PARAMETERS, LIBRARIES, PARAMETERS, PRIVATE_RECOVERY, read_document};

impl Settings {
    pub fn load() -> io::Result<Self> {
        Self::read(&location()?)
    }

    pub fn save(&self) -> io::Result<()> {
        self.write(&location()?)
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
    fn editor_assists_default_on_and_persist_independently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(&path, r#"{"dark":true}"#).unwrap();
        let mut settings = Settings::read(&path).unwrap();
        assert!(settings.auto_indent && settings.auto_pairs);
        for flags in [(true, false), (true, true), (false, true), (false, false)] {
            (settings.auto_indent, settings.auto_pairs) = flags;
            settings.write(&path).unwrap();
            settings = Settings::read(&path).unwrap();
            assert_eq!((settings.auto_indent, settings.auto_pairs), flags);
            assert!(settings.dark);
        }
    }

    #[test]
    fn migrates_private_sql_and_preserves_unreadable_sections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            r#"{"dark":true,"parameter_values":{"mydb":{":A":"sensitive01"}}}"#,
        )
        .unwrap();
        let mut settings = Settings::read(&path).unwrap();
        let json = fs::read_to_string(&path).unwrap();
        assert!(!json.contains("sensitive01") && !json.contains("parameter_values"));
        assert!(settings.dark);
        assert!(
            matches!(&settings.parameter_values["mydb"][":A"], ParameterValue::Legacy(value) if value == "sensitive01")
        );
        settings.sql_libraries.insert(
            "mydb".into(),
            SqlLibrary {
                days: 1,
                entries: vec![SavedSql {
                    sql: "select 'sensitive02'".into(),
                    timestamp: 5,
                    duration_ms: 6,
                    summary: "OK".into(),
                    favorite: false,
                }],
            },
        );
        settings.write(&path).unwrap();
        assert_eq!(
            Settings::read(&path).unwrap().sql_libraries["mydb"].entries[0].sql,
            "select 'sensitive02'"
        );
        assert!(!fs::read_to_string(&path).unwrap().contains("sensitive02"));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let broken = serde_json::json!({
            "profiles": [Profile {name: "Portável".into(), ..Default::default()}],
            "protected_parameters": "00",
            "sql_libraries": "11",
            "operation_history": "22",
        });
        fs::write(&path, broken.to_string()).unwrap();
        let mut settings = Settings::read(&path).unwrap();
        assert!(settings.private_warning.is_some());
        assert_eq!(settings.profiles[0].name, "Portável");
        settings.dark = true;
        settings.write(&path).unwrap();
        let saved = read_document(&private_path(&path)).unwrap();
        for field in [PARAMETERS, LIBRARIES, HISTORY] {
            assert_eq!(saved[field], broken[field]);
        }
        assert_eq!(read_document(&path).unwrap()["dark"], true);
        assert!(!saved.contains_key(PRIVATE_RECOVERY));

        settings
            .parameter_values
            .entry("local".into())
            .or_default()
            .insert(
                ":B".into(),
                ParameterValue::Legacy("value-for-this-user".into()),
            );
        settings.write(&path).unwrap();
        let updated = read_document(&private_path(&path)).unwrap();
        assert_eq!(
            updated[PRIVATE_RECOVERY],
            serde_json::json!([
                {"field": PARAMETERS, "value": "00"}
            ])
        );
        assert!(
            !fs::read_to_string(private_path(&path))
                .unwrap()
                .contains("value-for-this-user")
        );
        assert!(
            Settings::read(&path)
                .unwrap()
                .parameter_values
                .contains_key("local")
        );
    }

    #[test]
    fn failed_migration_preserves_legacy_values_and_loads_connections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let input = serde_json::json!({
            "profiles": [Profile::default()],
            "parameter_values": {"before": {":a":"old value"}}
        });
        fs::write(&path, input.to_string()).unwrap();
        // Opening a directory as the lock file fails before any write.
        let lock = path.with_extension("lock");
        fs::create_dir(&lock).unwrap();
        let loaded = Settings::read(&path).unwrap();
        assert!(loaded.private_warning.is_some());
        assert_eq!(loaded.profiles.len(), 1);
        assert!(loaded.parameter_values["before"].contains_key(":a"));
        assert_eq!(read_document(&path).unwrap(), *input.as_object().unwrap());

        fs::remove_dir(&lock).unwrap();
        assert!(Settings::read(&path).unwrap().private_warning.is_none());
        let saved = read_document(&path).unwrap();
        assert!(!saved.contains_key(LEGACY_PARAMETERS));
        assert!(read_document(&private_path(&path)).unwrap()[PARAMETERS].is_string());
    }

    #[test]
    fn setup_completion_defaults_to_pending_and_persists_without_a_profile() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        assert!(!Settings::read(&file).unwrap().setup_completed);
        fs::write(&file, r#"{"dark":true}"#).unwrap();
        let mut settings = Settings::read(&file).unwrap();
        assert!(!settings.setup_completed);
        assert!(
            serde_json::to_value(&settings)
                .unwrap()
                .get("setup_completed")
                .is_none()
        );

        settings.setup_completed = true;
        settings.write(&file).unwrap();
        let loaded = Settings::read(&file).unwrap();
        assert!(loaded.setup_completed);
        assert!(loaded.dark && loaded.profiles.is_empty());
    }

    #[test]
    fn font_preferences_default_independently_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, r#"{"dark":true}"#).unwrap();
        let mut settings = Settings::read(&file).unwrap();
        assert!(settings.dark);
        assert_eq!(settings.fonts, FontPreferences::default());

        fs::write(
            &file,
            r#"{"dark":true,"fonts":{"grid":"monospace","editor":"unknown"}}"#,
        )
        .unwrap();
        let updated = Settings::read(&file).unwrap();
        assert!(updated.dark);
        assert_eq!(
            updated.fonts,
            FontPreferences {
                grid: FontChoice::Monospace,
                ..Default::default()
            }
        );

        settings.fonts = FontPreferences {
            general: FontChoice::JetBrainsMonoNl,
            grid: FontChoice::Monospace,
            editor: FontChoice::JetBrainsMono,
            general_style: FontStyle {
                size: Some(FontStyle::MIN_SIZE),
                weight: FontWeight::Bold,
            },
            grid_style: FontStyle {
                size: None,
                weight: FontWeight::Semibold,
            },
            editor_style: FontStyle {
                size: Some(FontStyle::MAX_SIZE),
                weight: FontWeight::Regular,
            },
        };
        settings.write(&file).unwrap();
        assert_eq!(Settings::read(&file).unwrap().fonts, settings.fonts);
    }

    #[test]
    fn invalid_font_sizes_keep_other_preferences_and_use_the_surface_default() {
        for size in ["-1", "9", "25", "256", "1e30", "12.5", "null", "\"18\""] {
            let settings: Settings = serde_json::from_str(&format!(
                r#"{{"dark":true,"fonts":{{"grid_style":{{"size":{size},"weight":"light"}}}}}}"#,
            ))
            .unwrap();
            assert!(settings.dark);
            assert_eq!(settings.fonts.grid_style.size, None, "{size}");
            assert_eq!(settings.fonts.grid_style.weight, FontWeight::Light);
            assert_eq!(settings.fonts.grid_style.resolved_size(12.), 12.);
        }
        let invalid_style = FontStyle {
            size: Some(u8::MAX),
            ..Default::default()
        };
        assert_eq!(invalid_style.resolved_size(15.), 15.);
    }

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
    fn sql_server_profile_accepts_earlier_auth_flag_and_round_trips_current_modes() {
        use database::SqlServerAuth;
        let old = r#"{"engine":"SqlServer","name":"Local","host":"db","port":1433,"database":"a","user":"dev","tls":"VerifyFull","sql_server_integrated":true}"#;
        let mut p: Profile = serde_json::from_str(old).unwrap();
        assert!(p.windows_login());
        for mode in [
            SqlServerAuth::Entra,
            SqlServerAuth::Login,
            SqlServerAuth::Windows,
        ] {
            p.sql_server_auth = mode;
            let json = serde_json::to_string(&p).unwrap();
            assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), p);
        }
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

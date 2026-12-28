pub mod credentials;

use database::Profile;
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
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
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("Caminho inválido"))?;
        fs::create_dir_all(dir)?;
        let mut f = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(&mut f, self)?;
        f.flush()?;
        f.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_round_trip_without_password() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let mut settings = Settings::read(&file).unwrap();
        use database::TlsMode;
        for tls in [TlsMode::VerifyFull, TlsMode::Require, TlsMode::Disable] {
            settings.profiles.push(Profile {
                name: "produção".into(),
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
        assert_eq!(
            serde_json::from_value::<Profile>(legacy.clone())
                .unwrap()
                .engine,
            database::Engine::PostgreSql
        );
        let mut unknown = legacy.clone();
        unknown["engine"] = "not-installed".into();
        assert!(serde_json::from_value::<Profile>(unknown).is_err());
        assert!(
            !serde_json::from_value::<Profile>(legacy)
                .unwrap()
                .show_all_databases
        );
        assert!(loaded.dark);
        assert_eq!(loaded.postgres_bin, settings.postgres_bin);
        assert!(!fs::read_to_string(file).unwrap().contains("password"));
    }
}

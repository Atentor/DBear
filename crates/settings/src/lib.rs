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
        settings.profiles.push(Profile {
            name: "produção".into(),
            ..Default::default()
        });
        settings.write(&file).unwrap();
        settings.dark = true;
        settings.write(&file).unwrap();
        let loaded = Settings::read(&file).unwrap();
        assert_eq!(loaded.profiles, settings.profiles);
        assert!(loaded.dark);
        assert!(!fs::read_to_string(file).unwrap().contains("password"));
    }
}

//! Only an explicitly selected legacy profile may initialize ODPI-C. Oracle
//! loads a single client per process. Never switch it under an existing session.
use database::Profile;
use std::{
    env,
    path::{Path, PathBuf},
    sync::Mutex,
};

static ACTIVE: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(windows)]
const LIBRARY: &str = "oci.dll";
#[cfg(target_os = "macos")]
const LIBRARY: &str = "libclntsh.dylib";
#[cfg(all(not(windows), not(target_os = "macos")))]
const LIBRARY: &str = "libclntsh.so";

fn local_dir(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        matches!(
            path.components().next(),
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        )
    }
    #[cfg(not(windows))]
    true
}

fn locate(explicit: &str, path: Option<&std::ffi::OsStr>) -> Result<PathBuf, String> {
    let dir = if explicit.trim().is_empty() {
        path.into_iter()
            .flat_map(env::split_paths)
            .filter(|folder| local_dir(folder))
            .find(|folder| folder.join(LIBRARY).is_file())
            .ok_or_else(|| {
                format!(
                    "Oracle Instant Client não encontrado no PATH. Instale o pacote Basic de 64 bits \
                     e indique a pasta que contém {LIBRARY}."
                )
            })?
    } else {
        let dir = PathBuf::from(explicit.trim());
        if !local_dir(&dir) {
            return Err(
                "Indique o caminho absoluto de uma pasta local confiável do Oracle Instant Client."
                    .into(),
            );
        }
        if !dir.join(LIBRARY).is_file() {
            return Err(format!(
                "Não encontrei {LIBRARY} em {}. Informe a pasta do pacote Basic do Oracle Instant Client de 64 bits.",
                dir.display()
            ));
        }
        dir
    };
    let dir = dir
        .canonicalize()
        .map_err(|e| format!("Pasta do Oracle Instant Client inacessível. {e}"))?;
    if !local_dir(&dir) {
        return Err("Use uma pasta local para o Oracle Instant Client.".into());
    }
    Ok(dir)
}

#[cfg(windows)]
fn check_dll(dir: &Path) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    let check = || -> std::io::Result<bool> {
        let mut file = std::fs::File::open(dir.join(LIBRARY))?;
        let mut dos = [0; 64];
        file.read_exact(&mut dos)?;
        let offset = u32::from_le_bytes(dos[60..].try_into().unwrap());
        file.seek(SeekFrom::Start(offset.into()))?;
        let mut pe = [0; 6];
        file.read_exact(&mut pe)?;
        Ok(&dos[..2] == b"MZ" && &pe == b"PE\0\0\x64\x86")
    };
    if !check().unwrap_or(false) {
        return Err("oci.dll inválida ou de outra arquitetura. Use o Oracle Instant Client para Windows x64.".into());
    }
    Ok(())
}

pub(super) fn initialize(profile: &Profile) -> Result<(), String> {
    let dir = locate(&profile.oracle_client_dir, env::var_os("PATH").as_deref())?;
    let mut active = ACTIVE
        .lock()
        .map_err(|_| "Falha ao iniciar o Oracle Instant Client.")?;
    if let Some(current) = active.as_ref() {
        if *current != dir {
            return Err(format!(
                "O DBear já está usando o Oracle Instant Client em {}. Para trocar de cliente, feche e abra novamente o DBear.",
                current.display()
            ));
        }
        return Ok(());
    }
    #[cfg(windows)]
    check_dll(&dir)?;
    let mut init = oracle::InitParams::new();
    init.oracle_client_lib_dir(&dir)
        .map_err(|e| format!("Caminho do Oracle Instant Client inválido. {e}"))?;
    let initialized = init.init().map_err(|err| {
        format!(
            "Não foi possível carregar o Oracle Instant Client de {}. Confira a versão de 64 bits, \
             as dependências do Visual C++ e se o pacote Basic está completo. {err}",
            dir.display()
        )
    })?;
    if !initialized {
        return Err(
            "Outra biblioteca já inicializou o Oracle Instant Client. Reinicie o DBear.".into(),
        );
    }
    *active = Some(dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lookup_skips_relative_directories_and_never_overrides_explicit_path() {
        let client = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let path = env::join_paths([Path::new("."), empty.path(), client.path()]).unwrap();
        assert!(locate("", Some(&path)).is_err());
        std::fs::write(client.path().join(LIBRARY), b"not a dll").unwrap();
        assert_eq!(
            locate("", Some(&path)).unwrap(),
            client.path().canonicalize().unwrap()
        );
        assert!(locate("relative/path", Some(&path)).is_err());
        assert!(locate(empty.path().to_str().unwrap(), Some(&path)).is_err());
        #[cfg(windows)]
        {
            assert!(check_dll(client.path()).is_err());
            assert!(locate(r"\\server\share", None).is_err());
        }
    }
}

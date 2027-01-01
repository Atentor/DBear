//! Only an explicitly selected legacy profile may initialize ODPI-C. Oracle
//! loads a single client per process. Never switch it under an existing session.
use database::Profile;
use std::{
    env,
    path::{Path, PathBuf},
    sync::Mutex,
};

static ACTIVE: Mutex<Option<PathBuf>> = Mutex::new(None);

pub const ORACLE_CLIENT_LOAD_ERROR_PREFIX: &str =
    "Não foi possível carregar o Oracle Instant Client de ";

#[cfg(windows)]
const LIBRARY: &str = "oci.dll";
#[cfg(target_os = "macos")]
const LIBRARY: &str = "libclntsh.dylib";
#[cfg(all(not(windows), not(target_os = "macos")))]
const LIBRARY: &str = "libclntsh.so";

fn local_dir(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        path.is_absolute()
            && matches!(
                path.components().next(),
                Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            )
    }
    #[cfg(not(windows))]
    path.is_absolute()
}

fn library_dir(dir: &Path) -> Result<PathBuf, String> {
    if !local_dir(dir) {
        return Err("Selecione uma pasta local do Oracle Client.".into());
    }
    if !dir.join(LIBRARY).is_file() {
        return Err(format!(
            "Não encontrei {LIBRARY} em {}. Selecione a pasta do Oracle Client ou Instant Client de 64 bits.",
            dir.display()
        ));
    }
    #[cfg(windows)]
    let canonical = dunce::canonicalize(dir);
    #[cfg(not(windows))]
    let canonical = dir.canonicalize();
    let dir = canonical.map_err(|e| format!("Pasta do Oracle Instant Client inacessível. {e}"))?;
    if !local_dir(&dir) {
        return Err("Use uma pasta local para o Oracle Instant Client.".into());
    }
    #[cfg(windows)]
    check_dll(&dir)?;
    Ok(dir)
}

fn locate(explicit: &str) -> Result<PathBuf, String> {
    if !explicit.trim().is_empty() {
        let dir = Path::new(explicit.trim());
        #[cfg(windows)]
        let home_lib = dir.join("bin");
        #[cfg(not(windows))]
        let home_lib = dir.join("lib");
        if local_dir(dir) && !dir.join(LIBRARY).is_file() && home_lib.join(LIBRARY).is_file() {
            return library_dir(&home_lib);
        }
        return library_dir(dir);
    }
    let path = env::var_os("PATH").unwrap_or_default();
    #[cfg(windows)]
    let candidates = env::var_os("ORACLE_HOME")
        .map(PathBuf::from)
        .map(|p| p.join("bin"))
        .into_iter()
        .chain(env::split_paths(&path))
        .chain(std::iter::once_with(registered_and_private_clients).flatten());
    #[cfg(not(windows))]
    let candidates = unix_client_directories().into_iter();
    #[cfg(target_os = "linux")]
    let candidates = candidates.chain(std::iter::once_with(linker_cache_clients).flatten());
    #[cfg(not(windows))]
    let candidates = candidates.chain(env::split_paths(&path));
    first_client(candidates)
}

#[cfg(not(windows))]
fn unix_client_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = env::var_os("ORACLE_HOME") {
        dirs.push(PathBuf::from(home).join("lib"));
    }
    #[cfg(not(target_os = "macos"))]
    let variables = ["LD_LIBRARY_PATH"].as_slice();
    #[cfg(target_os = "macos")]
    let variables = ["DYLD_LIBRARY_PATH", "DYLD_FALLBACK_LIBRARY_PATH"].as_slice();
    for variable in variables {
        if let Some(paths) = env::var_os(variable) {
            dirs.extend(env::split_paths(&paths));
        }
    }
    // Oracle RPMs put the Basic library below a versioned client64 directory.
    #[cfg(target_os = "linux")]
    if let Ok(entries) = Path::new("/usr/lib/oracle").read_dir() {
        let mut versions: Vec<_> = entries
            .flatten()
            .filter_map(|entry| {
                let version = entry
                    .file_name()
                    .to_str()?
                    .split('.')
                    .map(str::parse::<u32>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                Some((version, entry.path().join("client64/lib")))
            })
            .collect();
        versions.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        dirs.extend(versions.into_iter().map(|(_, path)| path));
    }
    dirs.extend(["/usr/local/lib", "/usr/lib"].map(PathBuf::from));
    dirs
}

#[cfg(target_os = "linux")]
fn linker_cache_clients() -> Vec<PathBuf> {
    let Ok(output) = std::process::Command::new("/sbin/ldconfig")
        .arg("-p")
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (name, path) = line.trim().split_once(" => ")?;
            let suffix = name.split_whitespace().next()?.strip_prefix(LIBRARY)?;
            if suffix.is_empty() || suffix.starts_with('.') {
                return Path::new(path).parent().map(Path::to_owned);
            }
            None
        })
        .collect()
}

fn first_client(mut candidates: impl Iterator<Item = PathBuf>) -> Result<PathBuf, String> {
    candidates.find_map(|dir| library_dir(&dir).ok()).ok_or_else(|| {
        if cfg!(all(windows, target_arch = "x86_64")) {
            "O DBear não encontrou um Oracle Client de 64 bits. Use Baixar Instant Client na janela de conexão ou selecione a pasta de um cliente já instalado.".into()
        } else {
            "O DBear não encontrou um Oracle Client de 64 bits. Instale o Instant Client Basic de 64 bits ou selecione a pasta de um cliente já instalado.".into()
        }
    })
}

#[cfg(windows)]
/// Per-user location scanned for private Instant Client installations on Windows.
pub fn instant_client_install_root() -> Result<PathBuf, String> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| local_dir(path))
        .map(|path| path.join(r"Atentor\RestGO DBAdmin\oracle"))
        .ok_or_else(|| "A pasta de aplicativos local do Windows está indisponível.".into())
}

#[cfg(windows)]
fn registered_and_private_clients() -> Vec<PathBuf> {
    let mut clients = Vec::new();
    if let Ok(oracle) = windows_registry::LOCAL_MACHINE.open(r"SOFTWARE\ORACLE")
        && let Ok(keys) = oracle.keys()
    {
        for name in keys {
            if let Ok(home) = oracle
                .open(name)
                .and_then(|key| key.get_string("ORACLE_HOME"))
            {
                clients.push(PathBuf::from(home).join("bin"));
            }
        }
    }
    if let Ok(root) = instant_client_install_root()
        && let Ok(entries) = root.read_dir()
    {
        let mut private: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("instantclient_"))
            })
            .collect();
        private.sort();
        clients.extend(private.into_iter().rev());
    }
    clients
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

fn resolve(explicit: &str, active: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(current) = active
        && explicit.trim().is_empty()
    {
        return Ok(current.to_owned());
    }
    let dir = locate(explicit)?;
    if let Some(current) = active
        && current != dir
    {
        return Err(format!(
            "O DBear já está usando o Oracle Instant Client em {}. Para trocar de cliente, feche e abra novamente o DBear.",
            current.display()
        ));
    }
    Ok(dir)
}

/// Finds the same library as a legacy login without loading OCI or changing its environment.
pub fn instant_client_directory(explicit: &str) -> Result<PathBuf, String> {
    let active = ACTIVE
        .lock()
        .map_err(|_| "Falha ao localizar o Oracle Instant Client.")?
        .clone();
    resolve(explicit, active.as_deref())
}

pub(super) fn initialize(profile: &Profile) -> Result<(), String> {
    let mut active = ACTIVE
        .lock()
        .map_err(|_| "Falha ao iniciar o Oracle Instant Client.")?;
    let dir = resolve(&profile.oracle_client_dir, active.as_deref())?;
    if active.is_some() {
        return Ok(());
    }
    let mut init = oracle::InitParams::new();
    init.oracle_client_lib_dir(&dir)
        .map_err(|e| format!("Caminho do Oracle Instant Client inválido. {e}"))?;
    #[cfg(windows)]
    let mut environment = ClientEnvironment::prepare(&dir)?;
    let initialized = init.init().map_err(|err| {
        #[cfg(windows)]
        let hint = "Confira a versão de 64 bits, as dependências do Visual C++ e se o pacote Basic está completo.";
        #[cfg(target_os = "macos")]
        let hint = "Confira se o pacote Basic está completo e corresponde à arquitetura do DBear (Intel ou Apple Silicon).";
        #[cfg(not(any(windows, target_os = "macos")))]
        let hint = "Confira a arquitetura e as dependências do pacote Basic. Configure a pasta no carregador de bibliotecas (ldconfig ou LD_LIBRARY_PATH) antes de abrir o DBear.";
        format!(
            "{ORACLE_CLIENT_LOAD_ERROR_PREFIX}{}. {hint} {err}",
            dir.display()
        )
    })?;
    if !initialized {
        return Err(
            "Outra biblioteca já inicializou o Oracle Instant Client. Reinicie o DBear.".into(),
        );
    }
    #[cfg(windows)]
    environment.previous.clear(); // OCI also needs this environment for later logins.
    *active = Some(dir);
    Ok(())
}

#[cfg(windows)]
struct ClientEnvironment {
    previous: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

#[cfg(windows)]
impl ClientEnvironment {
    fn prepare(dir: &Path) -> Result<Self, String> {
        let mut environment = Self {
            previous: Vec::new(),
        };
        let path = env::var_os("PATH").unwrap_or_default();
        if env::split_paths(&path).next().as_deref() != Some(dir) {
            let mut updated = env::join_paths([dir]).map_err(|err| err.to_string())?;
            if !path.is_empty() {
                updated.push(";");
                updated.push(path);
            }
            environment.set("PATH", &updated);
        }
        // A full Oracle Home reads timezone data from oracore/zoneinfo. An
        // Instant Client ships those resources in its own data library.
        if dir
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("bin"))
            && let Some(home) = dir.parent()
            && home.join("oracore/zoneinfo").is_dir()
        {
            environment.set("ORACLE_HOME", home.as_os_str());
        }
        Ok(environment)
    }

    fn set(&mut self, key: &'static str, value: &std::ffi::OsStr) {
        self.previous.push((key, env::var_os(key)));
        // SAFETY: Windows supports process environment changes across threads.
        unsafe { env::set_var(key, value) };
    }
}

#[cfg(windows)]
impl Drop for ClientEnvironment {
    fn drop(&mut self) {
        for (key, value) in self.previous.drain(..).rev() {
            // SAFETY: Windows only. ACTIVE serializes all OCI setup attempts.
            unsafe {
                match value {
                    Some(value) => env::set_var(key, value),
                    None => env::remove_var(key),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn full_home_environment_is_scoped_to_oci_initialization() {
        // Change the environment only in a dedicated test process.
        const CASE: &str = "DBEAR_TEST_CLIENT_HOME";
        let Some(home) = env::var_os(CASE).map(PathBuf::from) else {
            let home = tempfile::tempdir().unwrap();
            let status = std::process::Command::new(env::current_exe().unwrap())
                .args([
                    "--exact",
                    "legacy_client::tests::full_home_environment_is_scoped_to_oci_initialization",
                ])
                .env(CASE, home.path())
                .env_remove("ORACLE_HOME")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        };
        let bin = home.join("bin");
        std::fs::create_dir_all(home.join("oracore/zoneinfo")).unwrap();
        std::fs::create_dir(&bin).unwrap();
        let before = env::var_os("PATH");
        {
            let _environment = ClientEnvironment::prepare(&bin).unwrap();
            assert_eq!(
                env::var_os("ORACLE_HOME").as_deref(),
                Some(home.as_os_str())
            );
            assert_eq!(
                env::split_paths(&env::var_os("PATH").unwrap()).next(),
                Some(bin)
            );
        }
        assert_eq!(env::var_os("PATH"), before);
        assert!(env::var_os("ORACLE_HOME").is_none());
        let _environment = ClientEnvironment::prepare(&home).unwrap();
        assert!(env::var_os("ORACLE_HOME").is_none());
    }

    #[test]
    fn lookup_skips_relative_directories_and_never_overrides_explicit_path() {
        let client = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        let candidates = || {
            [Path::new("."), empty.path(), client.path()]
                .map(Path::to_owned)
                .into_iter()
        };
        assert!(first_client(candidates()).is_err());
        assert!(locate("relative/path").is_err());
        assert!(locate(empty.path().to_str().unwrap()).is_err());
        let mut dll = [0; 70];
        dll[..2].copy_from_slice(b"MZ");
        dll[60] = 64;
        dll[64..].copy_from_slice(b"PE\0\0\x64\x86");
        std::fs::write(client.path().join(LIBRARY), dll).unwrap();
        #[cfg(windows)]
        {
            dll[68..].copy_from_slice(b"\x4c\x01");
            std::fs::write(empty.path().join(LIBRARY), dll).unwrap();
            assert!(locate(empty.path().to_str().unwrap()).is_err());
            assert!(locate(r"\\server\share").is_err());
            let home = tempfile::tempdir().unwrap();
            std::fs::create_dir(home.path().join("bin")).unwrap();
            std::fs::copy(
                client.path().join(LIBRARY),
                home.path().join("bin").join(LIBRARY),
            )
            .unwrap();
            assert_eq!(
                locate(home.path().to_str().unwrap()).unwrap(),
                library_dir(&home.path().join("bin")).unwrap()
            );
        }
        #[cfg(unix)]
        {
            let home = tempfile::tempdir().unwrap();
            let lib = home.path().join("lib");
            std::fs::create_dir(&lib).unwrap();
            std::fs::copy(client.path().join(LIBRARY), lib.join(LIBRARY)).unwrap();
            assert_eq!(
                locate(home.path().to_str().unwrap()).unwrap(),
                lib.canonicalize().unwrap()
            );
        }
        assert_eq!(
            first_client(candidates()).unwrap(),
            library_dir(client.path()).unwrap()
        );

        // The UI probe accepts an existing client, and automatic profiles keep
        // using the active client even when a new installation is available.
        let existing = instant_client_directory(client.path().to_str().unwrap()).unwrap();
        assert_eq!(resolve(" ", Some(&existing)).unwrap(), existing);
        assert_eq!(
            resolve(client.path().to_str().unwrap(), Some(&existing)).unwrap(),
            existing
        );
        let replacement = tempfile::tempdir().unwrap();
        std::fs::copy(
            client.path().join(LIBRARY),
            replacement.path().join(LIBRARY),
        )
        .unwrap();
        assert!(
            resolve(replacement.path().to_str().unwrap(), Some(&existing))
                .unwrap_err()
                .contains("feche e abra novamente")
        );
    }
}

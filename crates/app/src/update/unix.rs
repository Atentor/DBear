use super::{feed::stable_version, http::get};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

pub(super) const MAX_PACKAGE: u64 = 256 * 1024 * 1024;
pub(super) const PACKAGE: &str = if cfg!(target_os = "linux") {
    "DBear-linux-x86_64.AppImage"
} else if cfg!(target_arch = "aarch64") {
    "DBear-macos-arm64.dmg"
} else {
    "DBear-macos-x86_64.dmg"
};

static ORIGINAL: OnceLock<(u64, u64)> = OnceLock::new();

pub(super) fn public_key() -> Option<[u8; 32]> {
    let hex = option_env!("DBEAR_UPDATE_PUBLIC_KEY")?;
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut bytes = [0; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(bytes)
}

pub(super) fn target() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    let path = {
        if !cfg!(target_arch = "x86_64") {
            return None;
        }
        let path = PathBuf::from(std::env::var_os("APPIMAGE")?)
            .canonicalize()
            .ok()?;
        use std::io::Read;
        let mut header = [0; 11];
        if !path.is_file() || std::env::current_exe().ok()?.file_name()? != "AppRun" {
            return None;
        }
        fs::File::open(&path).ok()?.read_exact(&mut header).ok()?;
        if !header.starts_with(b"\x7fELF") || &header[8..] != b"AI\x02" {
            return None;
        }
        path
    };
    #[cfg(target_os = "macos")]
    let path = {
        let exe = std::env::current_exe().ok()?;
        if !exe.ends_with("Contents/MacOS/DBear") {
            return None;
        }
        let bundle = exe.ancestors().nth(3)?;
        if bundle.extension()? != "app" {
            return None;
        }
        bundle.canonicalize().ok()?
    };
    let m = fs::symlink_metadata(&path).ok()?;
    ORIGINAL.get_or_init(|| (m.dev(), m.ino()));
    Some(path)
}

pub(super) fn check(
    current: &Version,
    target: &Path,
    open: &Mutex<bool>,
    downloading: impl FnOnce(Version),
) -> Result<Option<Version>, String> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
        draft: bool,
        prerelease: bool,
    }
    let json = get(
        "https://api.github.com/repos/Atentor/DBear/releases/latest",
        1024 * 1024,
    )?;
    let release: Release =
        serde_json::from_slice(&json).map_err(|_| "Resposta inválida do GitHub.")?;
    let Some(next) = stable_version(&release.tag_name) else {
        return Ok(None);
    };
    if release.draft || release.prerelease || &next <= current {
        return Ok(None);
    }
    downloading(next.clone());
    let tag = &release.tag_name;
    let url = format!("https://github.com/Atentor/DBear/releases/download/{tag}/{PACKAGE}");
    let sig = get(&format!("{url}.sig"), 64)?;
    let bytes = get(&url, MAX_PACKAGE)?;
    verify(
        tag,
        &bytes,
        &sig,
        public_key().ok_or("Chave indisponível.")?,
    )?;
    let identity = *ORIGINAL.get().ok_or("Instalação não identificada.")?;
    if !*open.lock().map_err(|_| "Sessão encerrada")? {
        return Ok(None);
    }
    match install(target, identity, &bytes, open) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            let active = open.lock().map_err(|_| "Sessão encerrada")?;
            if !*active {
                return Ok(None);
            }
            super::elevation::request(target, identity, tag, &sig, &bytes)?;
        }
        Err(e) => {
            return Err(format!(
                "Não foi possível atualizar o DBear em {}. {e}",
                target.display()
            ));
        }
    }
    Ok(Some(next))
}

pub(super) fn verify(tag: &str, bytes: &[u8], sig: &[u8], key: [u8; 32]) -> Result<(), String> {
    use std::fmt::Write;
    let mut digest = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(digest, "{byte:02x}").unwrap();
    }
    let message = format!("DBear package v1\n{tag}\n{PACKAGE}\n{digest}\n");
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(message.as_bytes(), sig)
        .map_err(|_| "Assinatura do pacote inválida.".to_owned())
}

pub(super) fn identity(path: &Path) -> io::Result<(u64, u64)> {
    let m = fs::symlink_metadata(path)?;
    if m.is_symlink() {
        return Err(io::Error::other("Caminho inválido."));
    }
    Ok((m.dev(), m.ino()))
}

pub(super) fn install(
    target: &Path,
    original: (u64, u64),
    bytes: &[u8],
    open: &Mutex<bool>,
) -> io::Result<()> {
    let parent = target
        .parent()
        .ok_or_else(|| io::Error::other("Pasta indisponível"))?;
    let stage = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir_in(parent)?;
    let file = stage.path().join(PACKAGE);
    fs::write(&file, bytes)?;
    let replacement = prepare(&file, stage.path())?;
    let lock = fs::File::open(parent)?;
    lock.try_lock()?;
    if identity(target)? != original {
        return Err(io::Error::other(
            "A instalação já foi alterada. Reabra o DBear.",
        ));
    }
    let active = open
        .lock()
        .map_err(|_| io::Error::other("Sessão encerrada"))?;
    if !*active {
        return Err(io::Error::other("Sessão encerrada"));
    }
    swap(&replacement, target)
}

#[cfg(target_os = "linux")]
fn prepare(file: &Path, _: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(file, fs::Permissions::from_mode(0o755))?;
    Ok(file.to_owned())
}
#[cfg(target_os = "linux")]
fn swap(source: &Path, target: &Path) -> io::Result<()> {
    fs::rename(source, target)
}

#[cfg(target_os = "macos")]
fn prepare(file: &Path, stage: &Path) -> io::Result<PathBuf> {
    use std::process::Command;
    fn run(command: &mut Command) -> io::Result<()> {
        if command.status()?.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "Falha ao executar {}",
                command.get_program().to_string_lossy()
            )))
        }
    }
    let mount = stage.join("volume");
    fs::create_dir(&mount)?;
    run(Command::new("/usr/bin/hdiutil")
        .args(["attach", "-readonly", "-nobrowse", "-mountpoint"])
        .arg(&mount)
        .arg(file))?;
    let app = stage.join("DBear.app");
    let copy = run(Command::new("/usr/bin/ditto")
        .arg(mount.join("DBear.app"))
        .arg(&app));
    run(Command::new("/usr/bin/hdiutil")
        .args(["detach", "-force"])
        .arg(&mount))?;
    copy?;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&app))?;
    Ok(app)
}
#[cfg(target_os = "macos")]
fn swap(source: &Path, target: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    unsafe extern "C" {
        fn renamex_np(
            from: *const std::ffi::c_char,
            to: *const std::ffi::c_char,
            flags: u32,
        ) -> i32;
    }
    let from = CString::new(source.as_os_str().as_bytes())?;
    let to = CString::new(target.as_os_str().as_bytes())?;
    // Both paths are live C strings. RENAME_SWAP exchanges the bundles atomically.
    if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), 2) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Uses the native package produced by the release workflow"]
    fn installs_native_release_package() {
        let package = PathBuf::from(std::env::var_os("DBEAR_TEST_PACKAGE").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let bytes = fs::read(package).unwrap();
        let target = dir.path().join("installed");
        #[cfg(target_os = "linux")]
        fs::write(&target, b"previous").unwrap();
        #[cfg(target_os = "macos")]
        fs::create_dir(&target).unwrap();
        let before = identity(&target).unwrap();
        install(&target, before, &bytes, &Mutex::new(true)).unwrap();
        assert_ne!(identity(&target).unwrap(), before);
        #[cfg(target_os = "macos")]
        assert!(target.join("Contents/MacOS/DBear").is_file());
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            let installed = fs::metadata(target).unwrap();
            assert!(installed.len() > 1024);
            assert_ne!(installed.permissions().mode() & 0o111, 0);
        }
    }
}

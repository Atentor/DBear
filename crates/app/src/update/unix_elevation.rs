//! The installed application handles only a signed update before GUI startup.
use super::{download, feed::stable_version};
use std::{
    fs::File,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
};

const FLAG: &str = "--install-signed-update";
pub(super) const CANCELLED: &str = "Autorização cancelada.";
const CHANGED: &str = "A instalação mudou. Reabra o DBear.";
const FAILED: &str = "Não foi possível instalar a atualização com autorização administrativa.";

#[cfg(target_os = "linux")]
fn launcher(target: &Path) -> Result<Command, String> {
    if !Path::new("/usr/bin/pkexec").is_file() {
        return Err("Polkit (pkexec) indisponível. Instale o AppImage em uma pasta com permissão de gravação.".into());
    }
    let mut cmd = Command::new("/usr/bin/pkexec");
    cmd.arg("--disable-internal-agent")
        .arg(target)
        .arg("--appimage-extract-and-run");
    Ok(cmd)
}

#[cfg(target_os = "macos")]
fn launcher(target: &Path) -> Result<Command, String> {
    // Pass every value as an argv item, never interpolate paths into AppleScript.
    const SCRIPT: &str = r#"on run argv
        set lineToRun to ""
        repeat with argValue in argv
            set lineToRun to lineToRun & " " & quoted form of (contents of argValue)
        end repeat
        try
            do shell script lineToRun with administrator privileges
            return "installed"
        on error messageText number errorNumber
            if errorNumber is -128 or errorNumber is -60006 then return "cancelled"
            error messageText number errorNumber
        end try
    end run"#;
    let mut cmd = Command::new("/usr/bin/osascript");
    cmd.args(["-e", SCRIPT])
        .arg(target.join("Contents/MacOS/DBear"));
    Ok(cmd)
}

pub(super) fn request(
    target: &Path,
    original: (u64, u64),
    tag: &str,
    sig: &[u8],
    bytes: &[u8],
) -> Result<(), String> {
    let mut command = launcher(target)?;
    let mut payload = tempfile::NamedTempFile::new().map_err(|e| e.to_string())?;
    payload
        .write_all(sig)
        .and_then(|_| payload.write_all(bytes))
        .and_then(|_| payload.as_file().sync_all())
        .map_err(|e| e.to_string())?;
    if download::identity(target).ok() != Some(original) {
        return Err(CHANGED.into());
    }
    let out = command
        .arg(FLAG)
        .arg(tag)
        .arg(original.0.to_string())
        .arg(original.1.to_string())
        .arg(payload.path())
        .output()
        .map_err(|e| format!("Não foi possível solicitar autorização. {e}"))?;
    #[cfg(target_os = "linux")]
    let cancelled = out.status.code() == Some(126);
    #[cfg(target_os = "linux")]
    if out.status.code() == Some(127) {
        return Err("O Polkit não autorizou a instalação. Verifique se há um agente de autenticação ativo na sessão gráfica.".into());
    }
    #[cfg(target_os = "macos")]
    let cancelled = String::from_utf8_lossy(&out.stdout).trim() == "cancelled";
    if cancelled {
        return Err(CANCELLED.into());
    }
    if !out.status.success() || !matches!(download::identity(target), Ok(id) if id != original) {
        return Err(FAILED.into());
    }
    Ok(())
}

fn read_verified(path: &Path, tag: &str, key: [u8; 32]) -> Option<Vec<u8>> {
    let mut file = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || !(65..=download::MAX_PACKAGE + 64).contains(&meta.len()) {
        return None;
    }
    let mut signature = [0; 64];
    file.read_exact(&mut signature).ok()?;
    let mut bytes = Vec::new();
    file.take(download::MAX_PACKAGE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 + 64 != meta.len() {
        return None;
    }
    download::verify(tag, &bytes, &signature, key).ok()?;
    Some(bytes)
}

#[allow(dead_code, reason = "Desktop examples omit the CLI entry point")]
pub(crate) fn installer_exit_code() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()?.as_os_str() != FLAG {
        return None;
    }
    let mut run = || {
        let tag = args.next()?;
        let tag = tag.to_str()?;
        let current = stable_version(option_env!("DBEAR_RELEASE_VERSION")?)?;
        let original = (
            args.next()?.to_str()?.parse().ok()?,
            args.next()?.to_str()?.parse().ok()?,
        );
        let payload = PathBuf::from(args.next()?);
        if args.next().is_some() || !payload.is_absolute() || stable_version(tag)? <= current {
            return None;
        }
        // Never accept a destination from the command line.
        let target = download::target()?;
        if download::identity(&target).ok()? != original {
            return None;
        }
        let bytes = read_verified(&payload, tag, download::public_key()?)?;
        download::install(&target, original, &bytes, &Mutex::new(true)).ok()
    };
    Some(if run().is_some() { 0 } else { 10 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[cfg(target_os = "macos")]
    #[test]
    fn compile_authorization_script_without_running_it() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = launcher(Path::new("/Applications/DBear.app")).unwrap();
        assert!(
            Command::new("/usr/bin/osacompile")
                .arg("-o")
                .arg(dir.path().join("install.scpt"))
                .args(cmd.get_args().take(2))
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn helper_rechecks_signature_tag_and_file_type() {
        let pair = Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap();
        let key = pair.public_key().as_ref().try_into().unwrap();
        let data = b"sample package";
        let digest = "b4d17794577d6badbd7a0e7882628f630a013f3a5e94ff4116e2b441201227ff";
        let message = format!(
            "DBear package v1\nv1.2.3\n{}\n{digest}\n",
            download::PACKAGE
        );
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(pair.sign(message.as_bytes()).as_ref())
            .unwrap();
        file.write_all(data).unwrap();
        assert_eq!(read_verified(file.path(), "v1.2.3", key).unwrap(), data);
        assert!(read_verified(file.path(), "v1.2.4", key).is_none());
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(file.path(), &link).unwrap();
        assert!(read_verified(&link, "v1.2.3", key).is_none());
        file.write_all(b"changed").unwrap();
        assert!(read_verified(file.path(), "v1.2.3", key).is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn stale_or_closed_session_cannot_replace_the_installed_image() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("DBear.AppImage");
        std::fs::write(&target, b"original").unwrap();
        let original = download::identity(&target).unwrap();
        assert!(download::install(&target, original, b"new", &Mutex::new(false)).is_err());
        assert!(download::install(&target, (0, 0), b"new", &Mutex::new(true)).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

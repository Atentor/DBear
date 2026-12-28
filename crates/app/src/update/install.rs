//! Windows can rename a mapped image while it is running. The current session
//! keeps its old image, and the next launch opens the replacement.
use super::trust::Verified;
use semver::Version;
use std::{
    fs::{self, File},
    io::{self, Read},
    os::windows::{ffi::OsStrExt, fs::MetadataExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::Path,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::ERROR_UNABLE_TO_MOVE_REPLACEMENT_2,
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_DELETE_ON_CLOSE,
            FILE_FLAG_OPEN_REPARSE_POINT, GetFileInformationByHandle, GetFileVersionInfoSizeW,
            GetFileVersionInfoW, MoveFileW, ReplaceFileW, VFT_APP, VS_FFI_SIGNATURE,
            VS_FIXEDFILEINFO, VerQueryValueW,
        },
    },
    w,
};

const PAUSE: &str = "DBear.exe.updates-paused";

pub(super) fn paused(target: &Path) -> bool {
    !matches!(fs::symlink_metadata(target.with_file_name(PAUSE)), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

fn reserve(target: &Path, current: &Version) -> Result<File, String> {
    let dir = target.parent().ok_or("Diretório do DBear indisponível.")?;
    if !target
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("DBear.exe"))
        || !fs::symlink_metadata(dir)
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
    {
        return Err("Caminho ou versão inválida para a atualização do DBear.".into());
    }
    // One writer per portable installation. Windows releases the lock and
    // removes its file even if the process exits unexpectedly.
    let lock = File::options()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(dir.join("DBear.exe.update.lock"))
        .map_err(|e| format!("Não foi possível reservar a pasta para atualizar o DBear. {e}"))?;
    if version(target).as_ref() != Some(current) {
        return Err("O DBear instalado foi alterado durante a atualização.".into());
    }
    if paused(target) {
        return Err("Atualizações pausadas após a restauração da versão anterior.".into());
    }
    Ok(lock)
}

pub(super) fn replace(
    target: &Path,
    staged: Verified,
    current: &Version,
    next: &Version,
) -> Result<(), String> {
    let _lock = reserve(target, current)?;
    if staged.path().parent() != target.parent()
        || next <= current
        || version(staged.path()).as_ref() != Some(next)
    {
        return Err("O executável do pacote não corresponde à versão publicada.".into());
    }
    let backup = target.with_file_name("DBear.exe.bak");
    match fs::symlink_metadata(&backup) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Ok(_) if version(&backup).is_some() => {}
        _ => return Err("O arquivo DBear.exe.bak não é um backup válido do DBear.".into()),
    }
    swap(target, &staged.release(), &backup)
        .map_err(|e| format!("Não foi possível atualizar o DBear. {e}"))
}

#[allow(
    dead_code,
    reason = "The desktop smoke example omits the CLI entry point"
)]
pub(super) fn rollback(
    target: &Path,
    current: &Version,
    verify: impl FnOnce(&Path) -> Result<Verified, String>,
) -> Result<Version, String> {
    let _lock = reserve(target, current)?;
    let backup = target.with_file_name("DBear.exe.bak");
    let previous = version(&backup)
        .filter(|v| v < current)
        .ok_or("Não foi encontrada uma cópia anterior válida em DBear.exe.bak.")?;
    // Stage a separate EXE so the same checks and backup semantics apply
    // in both directions. Never execute a backup directly.
    let failure = |e| format!("Não foi possível restaurar o DBear. {e}");
    let mut staged = tempfile::Builder::new()
        .prefix(".DBear-restore-")
        .suffix(".exe")
        .make_in(target.parent().unwrap(), |path| File::create_new(path))
        .map_err(failure)?;
    let mut source = File::open(&backup)
        .map_err(failure)?
        .take(super::download::MAX_EXE + 1);
    if io::copy(&mut source, &mut staged).map_err(failure)? > super::download::MAX_EXE {
        return Err("Cópia anterior maior que o limite de segurança.".into());
    }
    drop(source);
    staged.as_file().sync_all().map_err(failure)?;
    let path = staged.into_temp_path();
    let verified = verify(&path)?;
    if version(verified.path()).as_ref() != Some(&previous) {
        return Err("A cópia anterior foi alterada durante a restauração.".into());
    }
    // Old and new instances both check this marker under the writer lock.
    let marker = target.with_file_name(PAUSE);
    File::create_new(&marker).map_err(failure)?;
    if let Err(err) = swap(target, &verified.release(), &backup) {
        let _ = fs::remove_file(marker);
        return Err(failure(err));
    }
    Ok(previous)
}

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn version(path: &Path) -> Option<Version> {
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file handle stays open and info is valid for this call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.nNumberOfLinks != 1
    {
        return None;
    }
    let name = wide(path);
    // SAFETY: paths and keys are NUL-terminated. The DWORD-aligned buffer
    // outlives both query results. Check their lengths before reading them.
    unsafe {
        let size = GetFileVersionInfoSizeW(name.as_ptr(), null_mut());
        if !(1..=1024 * 1024).contains(&size) {
            return None;
        }
        let mut buffer = vec![0u32; size.div_ceil(4) as usize];
        let data = buffer.as_mut_ptr().cast();
        if GetFileVersionInfoW(name.as_ptr(), 0, size, data) == 0 {
            return None;
        }
        let mut value = null_mut();
        let mut len = 0;
        // winresource writes DBear's neutral Unicode string table (000004b0).
        let key = w!(r"\StringFileInfo\000004b0\ProductName");
        if VerQueryValueW(data, key, &mut value, &mut len) == 0
            || len != 6
            || !std::slice::from_raw_parts(value.cast::<u16>(), 6)
                .iter()
                .copied()
                .eq("DBear\0".encode_utf16())
            || VerQueryValueW(data, w!("\\"), &mut value, &mut len) == 0
            || (len as usize) < size_of::<VS_FIXEDFILEINFO>()
        {
            return None;
        }
        let fixed = value.cast::<VS_FIXEDFILEINFO>().read_unaligned();
        let (ms, ls) = (fixed.dwFileVersionMS, fixed.dwFileVersionLS);
        if fixed.dwSignature != VS_FFI_SIGNATURE as u32
            || fixed.dwFileType != VFT_APP as u32
            || (ms, ls) != (fixed.dwProductVersionMS, fixed.dwProductVersionLS)
            || ls & 0xffff != 0
        {
            return None;
        }
        Some(Version::new(
            (ms >> 16).into(),
            (ms & 0xffff).into(),
            (ls >> 16).into(),
        ))
    }
}

fn swap(target: &Path, staged: &Path, backup: &Path) -> io::Result<()> {
    let (target, staged, backup) = (wide(target), wide(staged), wide(backup));
    // SAFETY: the three paths are NUL-terminated and remain valid throughout.
    unsafe {
        if ReplaceFileW(
            target.as_ptr(),
            staged.as_ptr(),
            backup.as_ptr(),
            0,
            null(),
            null(),
        ) != 0
        {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        // In this specific failure mode Windows already renamed the original.
        // MoveFileW will never overwrite a file created by another process.
        if error.raw_os_error() == Some(ERROR_UNABLE_TO_MOVE_REPLACEMENT_2 as i32)
            && MoveFileW(backup.as_ptr(), target.as_ptr()) == 0
        {
            return Err(io::Error::other(format!(
                "Restaure o original em DBear.exe.bak. {}",
                io::Error::last_os_error()
            )));
        }
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };

    #[test]
    fn replacement_keeps_the_running_image_and_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("DBear.exe");
        let staged = dir.path().join("new.exe");
        let backup = dir.path().join("DBear.exe.bak");
        let windows = std::env::var_os("SystemRoot").unwrap();
        fs::copy(Path::new(&windows).join("System32/cmd.exe"), &old).unwrap();
        let original = fs::read(&old).unwrap();
        fs::write(&staged, b"replacement").unwrap();
        // The copied system shell waits for EOF on a pipe. No commands are sent.
        let mut child = Command::new(&old)
            .args(["/D", "/Q"])
            .creation_flags(0x08000000)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        let result = swap(&old, &staged, &backup);
        assert!(child.try_wait().unwrap().is_none());
        child.wait().unwrap();
        result.unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"replacement");
        assert_eq!(fs::read(&backup).unwrap(), original);

        fs::write(&staged, b"second release").unwrap();
        swap(&old, &staged, &backup).unwrap();
        assert_eq!(fs::read(&old).unwrap(), b"second release");
        assert_eq!(fs::read(&backup).unwrap(), b"replacement");
    }

    #[test]
    fn exclusive_open_prevents_replacement_without_losing_original() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("DBear.exe");
        let staged = dir.path().join("new.exe");
        let backup = dir.path().join("DBear.exe.bak");
        fs::write(&old, b"original").unwrap();
        fs::write(&staged, b"replacement").unwrap();
        let held = File::options().read(true).share_mode(0).open(&old).unwrap();
        assert!(swap(&old, &staged, &backup).is_err());
        drop(held);
        assert_eq!(fs::read(&old).unwrap(), b"original");
        assert_eq!(fs::read(&staged).unwrap(), b"replacement");
    }
}

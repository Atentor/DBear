//! Only the installed DBear runs with runas. The downloaded image is data.
use super::{download, feed, install, trust};
use semver::Version;
use std::{
    ffi::{OsStr, OsString},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_CANCELLED, WAIT_OBJECT_0},
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
            Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
        },
        UI::Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
            ShellExecuteExW,
        },
    },
    w,
};

const FLAG: &str = "--install-signed-update";
pub(super) const CANCELLED: &str = "Autorização do Windows cancelada.";
const INVALID: i32 = 10;
const COPY_FAILED: i32 = 11;
const INSTALL_FAILED: i32 = 12;

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

pub(super) fn request(
    target: &Path,
    source: &trust::Verified,
    current: &Version,
    next: &Version,
) -> Result<(), String> {
    if install::version(target).as_ref() != Some(current)
        || install::version(source.path()).as_ref() != Some(next)
        || next <= current
        || install::paused(target)
    {
        return Err("A instalação ou a versão da atualização mudou.".into());
    }
    let mut args = OsString::from(format!("{FLAG} {next} \""));
    args.push(source.path());
    args.push("\"");
    let code = run_as(target, &args).map_err(|e| {
        if e.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            CANCELLED.to_owned()
        } else {
            format!("Não foi possível solicitar autorização do Windows. {e}")
        }
    })?;
    match code as i32 {
        0 if install::version(target).as_ref() == Some(next) => Ok(()),
        INVALID => Err("O instalador recusou a assinatura ou a versão da atualização.".into()),
        COPY_FAILED => Err("O instalador não conseguiu copiar a atualização para a pasta do DBear.".into()),
        _ => Err("Não foi possível concluir a instalação. Verifique as permissões da pasta e o backup DBear.exe.bak.".into()),
    }
}

fn run_as(target: &Path, args: &OsStr) -> io::Result<u32> {
    let file = wide(target.as_os_str());
    let params = wide(args);
    let dir = wide(target.parent().unwrap().as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("runas"),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        lpDirectory: dir.as_ptr(),
        ..Default::default()
    };
    // SAFETY: synchronous Shell call on the update worker, with live UTF-16 buffers.
    // Balance every successful COM initialization and own the returned process handle.
    unsafe {
        let hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        if hr < 0 {
            return Err(io::Error::other(format!("COM 0x{hr:08X}")));
        }
        let started = ShellExecuteExW(&mut info);
        let error = io::Error::last_os_error();
        CoUninitialize();
        if started == 0 || info.hProcess.is_null() {
            return Err(error);
        }
        let child = OwnedHandle::from_raw_handle(info.hProcess);
        let mut code = 0;
        if WaitForSingleObject(child.as_raw_handle(), INFINITE) != WAIT_OBJECT_0
            || GetExitCodeProcess(child.as_raw_handle(), &mut code) == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(code)
    }
}

// Dispatch before loading preferences, credentials or the workspace. The caller
// cannot choose a destination or supply a version for the installed application.
#[allow(dead_code, reason = "Desktop examples omit the CLI entry point")]
pub(crate) fn installer_exit_code() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next()?.as_os_str() != FLAG {
        return None;
    }
    let mut run = || {
        let target = std::env::current_exe().ok()?;
        let current = feed::stable_version(option_env!("DBEAR_RELEASE_VERSION")?)?;
        let next = feed::stable_version(args.next()?.to_str()?)?;
        let source = PathBuf::from(args.next()?);
        if args.next().is_some() || !source.is_absolute() || next <= current {
            return None;
        }
        Some(apply(&target, &source, &current, &next))
    };
    Some(run().unwrap_or(INVALID))
}

fn apply(target: &Path, source: &Path, current: &Version, next: &Version) -> i32 {
    let Some(folder) = target.parent() else {
        return INVALID;
    };
    if next <= current
        || install::version(target).as_ref() != Some(current)
        || install::paused(target)
        || trust::verify(target).is_err()
    {
        return INVALID;
    }
    let Ok(verified) = trust::verify(source) else {
        return INVALID;
    };
    if install::version(verified.path()).as_ref() != Some(next) {
        return INVALID;
    }
    let copy = || {
        let file = std::fs::File::open(verified.path())?;
        let size = file.metadata()?.len();
        download::stage_executable(file, size, folder)
    };
    let Ok(staged) = copy() else {
        return COPY_FAILED;
    };
    let Ok(image) = trust::verify(&staged) else {
        return INVALID;
    };
    match install::replace(target, image, current, next) {
        Ok(()) => 0,
        Err(_) => INSTALL_FAILED,
    }
}

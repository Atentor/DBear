//! Authenticode establishes trust in the file. Pin the actual signer chosen by
//! Windows, never a name from the EXE resources or from the release feed.
use std::{
    fs::File,
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    Security::WinTrust::*,
    Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ},
};

fn pins(value: Option<&str>) -> Option<&str> {
    value.filter(|list| {
        list.split(',')
            .all(|pin| pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

pub(super) fn publishers() -> Option<&'static str> {
    pins(option_env!("DBEAR_PUBLISHER_SHA256"))
}

/// Refuse writes and renames during verification, until ReplaceFileW needs
/// exclusive access. Only the path backed by this handle can be installed.
pub(super) struct Verified {
    handle: File,
    path: PathBuf,
}

impl Verified {
    fn lock(path: &Path) -> Result<Self, String> {
        let handle = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("Não foi possível reservar o executável. {e}"))?;
        if !handle.metadata().is_ok_and(|info| info.is_file()) {
            return Err("Executável de atualização inválido.".into());
        }
        Ok(Self {
            handle,
            path: path.to_owned(),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn release(self) -> PathBuf {
        self.path
    }

    #[cfg(test)]
    pub(super) fn unsigned_fixture(path: &Path) -> Result<Self, String> {
        Self::lock(path)
    }
}

pub(super) fn verify(path: &Path) -> Result<Verified, String> {
    let publishers =
        publishers().ok_or("Esta compilação não tem editor de confiança configurado.")?;
    check(path, publishers)
}

fn check(path: &Path, publishers: &str) -> Result<Verified, String> {
    let file = Verified::lock(path)?;
    let actual = fingerprint(&file)?;
    if !publishers
        .split(',')
        .any(|pin| actual.eq_ignore_ascii_case(pin))
    {
        return Err("O certificado que assinou o executável não pertence aos editores autorizados do DBear.".into());
    }
    Ok(file)
}

fn fingerprint(file: &Verified) -> Result<String, String> {
    let path: Vec<_> = file.path.as_os_str().encode_wide().chain([0]).collect();
    let mut info = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: path.as_ptr(),
        hFile: file.handle.as_raw_handle(),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut info },
        dwStateAction: WTD_STATEACTION_VERIFY,
        dwProvFlags: WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT | WTD_DISABLE_MD2_MD4,
        ..Default::default()
    };
    let mut policy = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let raw = (&raw mut data).cast();
    // SAFETY: handle, NUL-terminated path and backing structures remain valid
    // until CLOSE. Every VERIFY is paired with CLOSE, including failed checks.
    unsafe {
        let status = WinVerifyTrust(INVALID_HANDLE_VALUE, &mut policy, raw);
        let result = if status == 0 {
            signer(data.hWVTStateData)
                .ok_or_else(|| "Não foi possível identificar o editor da assinatura.".into())
        } else {
            Err(format!(
                "O Windows não validou a assinatura digital do executável (0x{status:08X})."
            ))
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(INVALID_HANDLE_VALUE, &mut policy, (&raw mut data).cast());
        result
    }
}

/// Safety: state must come from a successful WinVerifyTrust VERIFY and stay
/// open until we finish reading the provider's certificate chain.
unsafe fn signer(state: HANDLE) -> Option<String> {
    if state.is_null() {
        return None;
    }
    // SAFETY: null pointers are rejected at each step. Index zero identifies
    // the primary signer and leaf, not the timestamping authority.
    unsafe {
        let provider = WTHelperProvDataFromStateData(state);
        if provider.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, 0, 0);
        if signer.is_null() {
            return None;
        }
        let leaf = WTHelperGetProvCertFromChain(signer, 0).as_ref()?;
        let cert = leaf.pCert.as_ref()?;
        if leaf.dwError != 0 || cert.pbCertEncoded.is_null() || cert.cbCertEncoded == 0 {
            return None;
        }
        let der = std::slice::from_raw_parts(cert.pbCertEncoded, cert.cbCertEncoded as usize);
        Some(super::download::sha256(der))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publisher_missing_malformed_or_unsigned_is_rejected() {
        let pin = "a".repeat(64);
        let pair = format!("{pin},{}", "B".repeat(64));
        assert!(pins(Some(&pair)).is_some());
        for invalid in [
            None,
            Some(""),
            Some("abc"),
            Some(&format!("{pin},")),
            Some(&"z".repeat(64)),
        ] {
            assert!(pins(invalid).is_none());
        }
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("DBear.exe");
        std::fs::write(&exe, b"unsigned").unwrap();
        assert!(matches!(check(&exe, &pin), Err(e) if e.contains("assinatura")));
        std::fs::remove_file(exe).unwrap();
    }

    #[test]
    #[ignore = "Requires an Authenticode-signed Windows file and its certificate SHA-256"]
    fn verifies_windows_signature_and_rejects_another_publisher() {
        let path = PathBuf::from(std::env::var_os("DBEAR_TEST_TRUSTED_FILE").unwrap());
        let pin = std::env::var("DBEAR_TEST_TRUSTED_SHA256").unwrap();
        let file = check(&path, &pin).unwrap();
        assert_eq!(file.path(), path);
        drop(file);
        let wrong = "0".repeat(64);
        assert!(matches!(check(&path, &wrong), Err(e) if e.contains("editores autorizados")));
        check(&path, &format!("{wrong},{pin}")).unwrap();
    }
}

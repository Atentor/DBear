use std::{fs, io, path::PathBuf};

/// Kept separate from the profiles because SQL drafts can contain private data.
#[derive(Clone)]
pub struct WorkspaceFile(PathBuf);

impl WorkspaceFile {
    pub fn local() -> io::Result<Self> {
        Ok(Self::at(super::location()?.with_file_name("workspace.dat")))
    }

    pub fn at(path: PathBuf) -> Self {
        Self(path)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }

    pub fn read(&self) -> io::Result<Option<Vec<u8>>> {
        let bytes = match fs::read(&self.0) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        #[cfg(windows)]
        let bytes = dpapi(&bytes, Operation::Unprotect)?;
        Ok(Some(bytes))
    }

    /// Bound the read even when a selected file grows after the user opens it.
    #[cfg(windows)]
    pub fn read_protected_limited(&self, limit: usize) -> io::Result<Vec<u8>> {
        use io::Read;
        let mut bytes = Vec::new();
        let file = fs::File::open(&self.0)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("Selecione um arquivo regular."));
        }
        file.take(limit.saturating_add(1) as u64)
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(io::Error::other("Arquivo protegido acima do limite."));
        }
        dpapi(&bytes, Operation::Unprotect)
    }

    pub fn write(&self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(windows)]
        let bytes = &dpapi(bytes, Operation::Protect)?;
        super::write_atomic(&self.0, bytes)
    }
}

#[cfg(windows)]
pub(super) enum Operation {
    Protect,
    Unprotect,
}

#[cfg(windows)]
pub(super) fn dpapi(bytes: &[u8], operation: Operation) -> io::Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
    };
    use zeroize::Zeroize;

    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Sessão muito grande para o Windows.",
            )
        })?,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let flags = CRYPTPROTECT_UI_FORBIDDEN;
    // SAFETY: DPAPI only reads input during the call. The successful output
    // belongs to this function and must be released once with LocalFree.
    unsafe {
        let ok = match operation {
            Operation::Protect => {
                CryptProtectData(&input, null(), null(), null(), null(), flags, &mut output)
            }
            Operation::Unprotect => CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                flags,
                &mut output,
            ),
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut result = Vec::new();
        if output.cbData > 0 {
            let data = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
            result.extend_from_slice(data);
            if matches!(operation, Operation::Unprotect) {
                data.zeroize();
            }
        }
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_workspace_is_absent_and_replaced_on_each_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/workspace.dat");
        let file = WorkspaceFile::at(path.clone());
        assert!(file.read().unwrap().is_none());
        file.write("SELECT 'edição'".as_bytes()).unwrap();
        assert_eq!(file.read().unwrap().unwrap(), "SELECT 'edição'".as_bytes());
        file.write(b"SELECT 2").unwrap();
        assert_eq!(
            WorkspaceFile::at(path.clone()).read().unwrap().unwrap(),
            b"SELECT 2"
        );
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[cfg(windows)]
    #[test]
    fn failed_replacement_keeps_the_previous_workspace() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.dat");
        let file = WorkspaceFile::at(path.clone());
        file.write(b"previous").unwrap();
        let lock = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(file.write(b"next").is_err());
        drop(lock);
        assert_eq!(file.read().unwrap().unwrap(), b"previous");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_protects_drafts_and_rejects_unreadable_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.dat");
        let file = WorkspaceFile::at(path.clone());
        let sql = b"SELECT 'rascunho privado'";
        file.write(sql).unwrap();
        let protected = fs::read(&path).unwrap();
        assert!(!protected.windows(sql.len()).any(|window| window == sql));
        assert_eq!(file.read().unwrap().unwrap(), sql);
        fs::write(&path, &protected[..protected.len() / 2]).unwrap();
        assert!(file.read().is_err());
        fs::write(&path, sql).unwrap();
        assert!(file.read().is_err());
        assert_eq!(fs::read(path).unwrap(), sql);
    }
}

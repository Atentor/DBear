use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// Stage the complete UTF-8 script on the same volume, then replace the destination.
pub(super) fn save(
    path: &Path,
    expected: Option<&str>,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    let target = match fs::canonicalize(path) {
        Ok(path) => path,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !path.is_symlink() => path.to_owned(),
        Err(e) => return Err(e),
    };
    let dir = target
        .parent()
        .ok_or_else(|| io::Error::other("Caminho inválido"))?;
    let mut staging = tempfile::NamedTempFile::new_in(dir)?;
    write(staging.as_file_mut())?;
    if let Ok(metadata) = fs::metadata(&target) {
        if !metadata.is_file() || metadata.permissions().readonly() {
            return Err(io::Error::other("Arquivo indisponível para escrita."));
        }
        #[cfg(unix)]
        staging.as_file().set_permissions(metadata.permissions())?;
    }
    staging.as_file().sync_all()?;
    if let Some(expected) = expected
        && fs::read_to_string(&target)? != expected
    {
        return Err(io::Error::other(
            "O arquivo mudou. Use Salvar como para guardar a edição.",
        ));
    }
    staging.persist(&target)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_write_and_concurrent_edit_keep_the_last_valid_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.sql");
        fs::write(&path, "original").unwrap();
        let result = save(&path, Some("original"), |out| {
            out.write_all(b"half")?;
            Err(io::ErrorKind::StorageFull.into())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::StorageFull);
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        assert!(
            save(&path, Some("original"), |out| {
                out.write_all(b"new")?;
                fs::write(&path, "external")
            })
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "external");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}

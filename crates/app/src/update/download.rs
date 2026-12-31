use super::{
    MAX_EXE,
    feed::{self, Format},
    install, trust,
};
use semver::Version;
use sha2::{Digest, Sha256};
use std::{
    fmt::Write,
    io::{self, Cursor, Read},
    path::Path,
    sync::Mutex,
    time::Duration,
};

const RELEASES: &str = "https://api.github.com/repos/Atentor/DBear/releases?per_page=30";

pub(super) fn sha256(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

fn get(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let api = url == RELEASES;
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(if api { 0 } else { 5 })
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(if api { 20 } else { 180 })))
        .user_agent("DBear (Atentor/DBear)")
        .build()
        .new_agent();
    let mut response = agent.get(url).call().map_err(
        |_| "Não foi possível acessar o GitHub. A verificação será repetida automaticamente.",
    )?;
    if response.status() != 200 {
        return Err("Resposta inesperada do GitHub.".into());
    }
    response
        .body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|_| "Falha ao baixar os dados da atualização.".into())
}

pub(super) fn check(
    current: &Version,
    target: &Path,
    open: &Mutex<bool>,
    downloading: impl FnOnce(Version),
) -> Result<Option<Version>, String> {
    update_with(current, target, open, downloading, get)
}

fn update_with(
    current: &Version,
    target: &Path,
    open: &Mutex<bool>,
    downloading: impl FnOnce(Version),
    fetch: impl Fn(&str, u64) -> Result<Vec<u8>, String>,
) -> Result<Option<Version>, String> {
    let releases = fetch(RELEASES, 4 * 1024 * 1024)?;
    let Some(release) = feed::select(&releases, current)? else {
        return Ok(None);
    };
    downloading(release.version.clone());
    if release.format == Format::LegacyZip {
        let checksum = fetch(&format!("{}.sha256", release.url), 256)?;
        let expected = format!("{}  {}", release.sha256, release.format.filename());
        if checksum.trim_ascii_end() != expected.as_bytes() {
            return Err("O SHA-256 publicado não corresponde ao pacote do GitHub.".into());
        }
    }
    let package = fetch(&release.url, release.size)?;
    if package.len() as u64 != release.size || sha256(&package) != release.sha256 {
        return Err("O arquivo baixado está incompleto ou foi alterado.".into());
    }
    if !*open.lock().map_err(|_| "Atualização interrompida.")? {
        return Ok(None);
    }
    let folder = target.parent().ok_or("Pasta do DBear indisponível.")?;
    let staged = match release.format {
        Format::Executable => stage_executable(package.as_slice(), release.size, folder),
        Format::LegacyZip => unpack(&package, folder),
    }?;
    drop(package);
    // Closing can abandon a download or verification. Only replacement
    // needs the exit lock.
    let verified = trust::verify(&staged)?;
    let open = open.lock().map_err(|_| "Atualização interrompida.")?;
    if !*open {
        return Ok(None);
    }
    install::replace(target, verified, current, &release.version)?;
    Ok(Some(release.version))
}

fn unpack(package: &[u8], folder: &Path) -> Result<tempfile::TempPath, String> {
    let invalid = "Pacote de atualização inválido.";
    let mut archive = zip::ZipArchive::new(Cursor::new(package)).map_err(|_| invalid)?;
    if archive.has_duplicate_names() {
        return Err(invalid.into());
    }
    // Never use an archive entry as a path on the user's machine.
    let entry = archive.by_name("DBear.exe").map_err(|_| invalid)?;
    let size = entry.size();
    if !entry.is_file() || entry.is_symlink() || !(1..=MAX_EXE).contains(&size) {
        return Err(invalid.into());
    }
    stage_executable(entry, size, folder)
}

fn stage_executable(
    executable: impl Read,
    size: u64,
    folder: &Path,
) -> Result<tempfile::TempPath, String> {
    let write_error = |e| format!("Não foi possível gravar na pasta do DBear. {e}");
    // ReplaceFileW keeps the staged file's attributes. Use a normal file
    // with automatic cleanup instead of marking the installed EXE temporary.
    let mut file = tempfile::Builder::new()
        .prefix(".DBear-update-")
        .suffix(".exe")
        .make_in(folder, |path| std::fs::File::create_new(path))
        .map_err(write_error)?;
    if io::copy(&mut executable.take(size + 1), &mut file).map_err(write_error)? != size {
        return Err("Tamanho inválido do executável de atualização.".into());
    }
    file.as_file().sync_all().map_err(write_error)?;
    Ok(file.into_temp_path())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, io::Write};

    // Only GitHub responses are simulated. Verification and installation use
    // the same code as DBear.
    fn simulate(
        target: &Path,
        package: &[u8],
        digest: &str,
        checksum: Option<&str>,
        open: bool,
    ) -> Result<Option<Version>, String> {
        let format = if checksum.is_some() {
            Format::LegacyZip
        } else {
            Format::Executable
        };
        let mut assets = vec![json!({
            "name": format.filename(), "state": "uploaded", "size": package.len(),
            "digest": format!("sha256:{digest}")
        })];
        if checksum.is_some() {
            assets.push(json!({"name": feed::ZIP_CHECKSUM, "state": "uploaded", "size": 85}));
        }
        let releases = json!([{
            "tag_name": "v0.1.1", "draft": false, "prerelease": false,
            "assets": assets
        }]);
        update_with(
            &Version::new(0, 1, 0),
            target,
            &Mutex::new(open),
            |v| assert_eq!(v, Version::new(0, 1, 1)),
            |url, limit| {
                let bytes = match (url, checksum) {
                    (RELEASES, _) => serde_json::to_vec(&releases).unwrap(),
                    (
                        "https://github.com/Atentor/DBear/releases/download/v0.1.1/DBear-portable.zip.sha256",
                        Some(checksum),
                    ) => format!("{checksum}  DBear-portable.zip\n").into_bytes(),
                    (
                        "https://github.com/Atentor/DBear/releases/download/v0.1.1/DBear-portable.zip",
                        Some(_),
                    )
                    | (
                        "https://github.com/Atentor/DBear/releases/download/v0.1.1/DBear.exe",
                        None,
                    ) => package.to_vec(),
                    _ => panic!("unexpected URL {url}"),
                };
                assert!(bytes.len() as u64 <= limit);
                Ok(bytes)
            },
        )
    }

    #[test]
    fn rejects_changed_package_or_checksum_before_extraction() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("DBear.exe");
        fs::write(&target, b"original").unwrap();
        let package = b"corrupt";
        let digest = sha256(package);
        let wrong = "a".repeat(64);
        let err = simulate(&target, package, &digest, Some(&wrong), true).unwrap_err();
        assert!(err.contains("SHA-256"));
        let err = simulate(&target, package, &wrong, Some(&wrong), true).unwrap_err();
        assert!(err.contains("alterado"));
        let err = simulate(&target, package, &wrong, None, true).unwrap_err();
        assert!(err.contains("alterado"));
        assert!(simulate(&target, package, &digest, Some(&digest), true).is_err());
        assert!(
            simulate(&target, package, &digest, Some(&digest), false)
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read(&target).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn extracts_only_the_top_level_binary_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [("nested/DBear.exe", "wrong"), ("DBear.exe", "right")] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes.as_bytes()).unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let path = unpack(&bytes, dir.path()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"right");
        drop(path);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    #[ignore = "Reads the public GitHub API; never downloads an executable"]
    fn github_feed() {
        let bytes = get(RELEASES, 4 * 1024 * 1024).unwrap();
        feed::select(&bytes, &Version::new(65535, 65535, 65535)).unwrap();
    }

    #[test]
    #[ignore = "Requires the signed Windows fixtures and test key from scripts/test-windows-update.ps1"]
    fn two_signed_releases() {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TEMPORARY;

        let source = std::path::PathBuf::from(std::env::var_os("DBEAR_TEST_PACKAGES").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("DBear.exe");
        let backup = dir.path().join("DBear.exe.bak");
        let mut executable = fs::read(source.join("next/DBear.exe")).unwrap();
        let mut old = fs::read(source.join("DBear.exe")).unwrap();
        fs::write(&target, &old).unwrap();
        drop(trust::verify(&target).unwrap());
        // A matching GitHub digest cannot authorize a modified executable.
        *executable.last_mut().unwrap() ^= 1;
        let err = simulate(&target, &executable, &sha256(&executable), None, true).unwrap_err();
        assert!(err.contains("assinatura"), "{err}");
        *executable.last_mut().unwrap() ^= 1;

        // Older stable releases remain usable through the original ZIP path.
        {
            let legacy_dir = tempfile::tempdir().unwrap();
            let legacy_target = legacy_dir.path().join("DBear.exe");
            fs::write(&legacy_target, &old).unwrap();
            let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("DBear.exe", options).unwrap();
            zip.write_all(&executable).unwrap();
            let package = zip.finish().unwrap().into_inner();
            let digest = sha256(&package);
            assert_eq!(
                simulate(&legacy_target, &package, &digest, Some(&digest), true).unwrap(),
                Some(Version::new(0, 1, 1))
            );
            assert_eq!(fs::read(&legacy_target).unwrap(), executable);
        }
        assert_eq!(fs::read(&target).unwrap(), old);
        assert!(!backup.exists());
        let digest = sha256(&executable);
        let run = || simulate(&target, &executable, &digest, None, true);
        fs::write(&backup, b"unrelated").unwrap();
        assert!(run().is_err());
        assert_eq!(fs::read(&backup).unwrap(), b"unrelated");
        assert_eq!(fs::read(&target).unwrap(), old);
        fs::remove_file(&backup).unwrap();
        assert_eq!(run().unwrap(), Some(Version::new(0, 1, 1)));
        let attributes = fs::metadata(&target).unwrap().file_attributes();
        assert_eq!(attributes & FILE_ATTRIBUTE_TEMPORARY, 0);
        assert_eq!(fs::read(&backup).unwrap(), old);
        assert_eq!(fs::read(&target).unwrap(), executable);
        // Another instance checking with the old version must leave both files alone.
        assert!(run().is_err());
        assert_eq!(fs::read(&backup).unwrap(), old);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        let next = Version::new(0, 1, 1);
        let newer = fs::read(&target).unwrap();
        // Keep valid Windows version resources but corrupt the signature.
        *old.last_mut().unwrap() ^= 1;
        fs::write(&backup, &old).unwrap();
        let err = install::rollback(&target, &next, trust::verify).unwrap_err();
        assert!(err.contains("assinatura"), "{err}");
        assert_eq!(fs::read(&backup).unwrap(), old);
        assert_eq!(fs::read(&target).unwrap(), newer);
        assert!(!install::paused(&target));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        *old.last_mut().unwrap() ^= 1;
        fs::write(&backup, &old).unwrap();
        assert_eq!(
            install::rollback(&target, &next, trust::verify).unwrap(),
            Version::new(0, 1, 0)
        );
        assert_eq!(fs::read(&target).unwrap(), old);
        assert_eq!(fs::read(&backup).unwrap(), newer);
        assert!(install::paused(&target));
        assert!(run().is_err());
        assert_eq!(fs::read(&target).unwrap(), old);
    }
}

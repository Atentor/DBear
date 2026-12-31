use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    fs::{self, File},
    io::{Read, Seek as _, Write as _},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const PACKAGE_NAME: &str = "Oracle Instant Client Basic 19.33 x64";
pub(crate) const PACKAGE_BYTES: u64 = 163_756_019;
pub(crate) const LICENSE_URL: &str =
    "https://www.oracle.com/downloads/licenses/oracle-free-license.html";
pub(crate) const DOWNLOADS_URL: &str =
    "https://www.oracle.com/br/database/technologies/instant-client/winx64-64-downloads.html";
pub(crate) const VC_REDIST_URL: &str = "https://aka.ms/vc14/vc_redist.x64.exe";

// Oracle publishes the SHA-256 and size alongside this exact Basic ZIP.
const PACKAGE_URL: &str = concat!(
    "https://download.oracle.com/otn_software/nt/instantclient/1933000/",
    "instantclient-basic-windows.x64-19.33.0.0.0dbru.zip"
);
const PACKAGE_SHA256: &str = "2f4df61a9d4be3d2227a7cbb540ec27780e6e4f7b2a274ca7a5c1d396377b3f6";
const ARCHIVE_DIR: &str = "instantclient_19_33";
const INSTALL_DIR: &str = "instantclient_19_33_dbear";

#[derive(Clone, Copy)]
pub(crate) enum InstallProgress {
    Download { received: u64, total: u64 },
    Extracting,
}

pub(crate) fn install(progress: impl FnMut(InstallProgress)) -> Result<PathBuf, String> {
    install_in(&dbear_oracle::instant_client_install_root()?, progress)
}

fn install_in(root: &Path, mut progress: impl FnMut(InstallProgress)) -> Result<PathBuf, String> {
    let destination = root.join(INSTALL_DIR);
    if has_basic_libraries(&destination) {
        return Ok(destination);
    }
    if destination
        .try_exists()
        .map_err(|err| format!("Não foi possível verificar a pasta do Instant Client. {err}"))?
    {
        return Err(format!(
            "A pasta {} contém uma instalação incompleta. Renomeie a pasta e tente novamente.",
            destination.display()
        ));
    }

    let create_error = |err| format!("Não foi possível preparar a pasta do Instant Client. {err}");
    fs::create_dir_all(root).map_err(create_error)?;
    // Windows removes the downloaded ZIP when the file handle closes.
    let mut package = tempfile::tempfile_in(root).map_err(create_error)?;
    download(&mut package, &mut progress)?;

    progress(InstallProgress::Extracting);
    let extract_error = |err: &dyn std::fmt::Display| {
        format!("Não foi possível extrair o Oracle Instant Client. {err}")
    };
    package.rewind().map_err(|err| extract_error(&err))?;
    // Discovery only considers instantclient_* directories. Publish the client
    // with a single rename after validation and extraction have succeeded.
    let stage = tempfile::Builder::new()
        .prefix(".dbear-oracle-")
        .tempdir_in(root)
        .map_err(create_error)?;
    let mut archive = zip::ZipArchive::new(package).map_err(|err| extract_error(&err))?;
    archive
        .extract(stage.path())
        .map_err(|err| extract_error(&err))?;
    let extracted = stage.path().join(ARCHIVE_DIR);
    if !has_basic_libraries(&extracted) {
        return Err("O pacote do Oracle Instant Client está incompleto.".into());
    }
    if let Err(err) = fs::rename(extracted, &destination)
        && !has_basic_libraries(&destination)
    {
        return Err(format!(
            "Não foi possível concluir a instalação do Oracle Instant Client. {err}"
        ));
    }
    Ok(destination)
}

fn has_basic_libraries(dir: &Path) -> bool {
    [
        "oci.dll",
        "oraociei19.dll",
        "orannzsbb19.dll",
        "BASIC_LICENSE",
    ]
    .iter()
    .all(|name| dir.join(name).is_file())
}

fn download(file: &mut File, progress: &mut impl FnMut(InstallProgress)) -> Result<(), String> {
    let mut downloaded = 0;
    progress(InstallProgress::Download {
        received: downloaded,
        total: PACKAGE_BYTES,
    });
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_global(Some(Duration::from_secs(30 * 60)))
        .user_agent("DBear (Atentor/DBear)")
        .build()
        .new_agent();
    let mut response = agent.get(PACKAGE_URL).call().map_err(|err| {
        format!("Não foi possível baixar o Instant Client do site da Oracle. {err}")
    })?;
    if response.status() != 200 {
        return Err("Resposta inesperada do servidor de downloads da Oracle.".into());
    }

    let write_error = |err| format!("Não foi possível gravar o pacote do Instant Client. {err}");
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(PACKAGE_BYTES + 1)
        .reader();
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut last_update = Instant::now();
    loop {
        let count = reader
            .read(&mut buffer)
            .map_err(|err| format!("O download do Instant Client foi interrompido. {err}"))?;
        if count == 0 {
            break;
        }
        downloaded += count as u64;
        if downloaded > PACKAGE_BYTES {
            break;
        }
        let chunk = &buffer[..count];
        file.write_all(chunk).map_err(write_error)?;
        hash.update(chunk);
        if last_update.elapsed() >= Duration::from_millis(150) || downloaded == PACKAGE_BYTES {
            progress(InstallProgress::Download {
                received: downloaded,
                total: PACKAGE_BYTES,
            });
            last_update = Instant::now();
        }
    }
    let mut digest = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(digest, "{byte:02x}").unwrap();
    }
    if downloaded != PACKAGE_BYTES || digest != PACKAGE_SHA256 {
        return Err("O pacote baixado diverge do tamanho ou SHA-256 publicado pela Oracle.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_files_in_an_existing_incomplete_installation() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join(INSTALL_DIR);
        fs::create_dir(&destination).unwrap();
        let license = destination.join("BASIC_LICENSE");
        fs::write(&license, "existing").unwrap();

        let error =
            install_in(root.path(), |_| panic!("Existe uma instalação incompleta.")).unwrap_err();
        assert!(error.contains("instalação incompleta"));
        assert_eq!(fs::read_to_string(license).unwrap(), "existing");
    }

    #[test]
    #[ignore = "baixa o pacote oficial da Oracle"]
    fn downloads_and_installs_the_official_client_in_an_empty_directory() {
        let root = tempfile::tempdir().unwrap();
        let mut complete_download = false;
        let installed = install_in(root.path(), |state| match state {
            InstallProgress::Download { received, total } => {
                assert_eq!(total, PACKAGE_BYTES);
                complete_download = received == total;
            }
            InstallProgress::Extracting => assert!(complete_download),
        })
        .unwrap();

        assert_eq!(installed, root.path().join(INSTALL_DIR));
        assert!(has_basic_libraries(&installed));
        assert!(complete_download);
        assert_eq!(root.path().read_dir().unwrap().count(), 1);
        assert_eq!(
            install_in(root.path(), |_| panic!("O cliente já está instalado.")).unwrap(),
            installed
        );
    }
}

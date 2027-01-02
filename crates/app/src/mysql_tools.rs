//! Optional Windows client tools, extracted from the official MySQL ZIP.
//! The worker sees neither a database profile nor its password.
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) const PACKAGE: &str = "mysql-8.4.13.1-winx64";
const URL: &str = "https://cdn.mysql.com/Downloads/MySQL-8.4/mysql-8.4.13.1-winx64.zip";
const BYTES: u64 = 281_355_352;
const DIGEST: &str = "b96b13299bd0e74deaf543ae77d7aea5dac57bfae24ae30902d8899912a43382";

pub(super) fn root() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or("Pasta local indisponível.")?;
    Ok(PathBuf::from(base).join("DBear/tools/mysql"))
}

pub(super) fn install(progress: impl Fn(f32) -> bool) -> Result<PathBuf, String> {
    install_in(&root()?, progress)
}

fn install_in(root: &Path, progress: impl Fn(f32) -> bool) -> Result<PathBuf, String> {
    let destination = root.join(PACKAGE);
    let bin = destination.join("bin");
    if bin.join("mysql.exe").is_file() && bin.join("mysqldump.exe").is_file() {
        return Ok(bin);
    }
    if destination.exists() {
        return Err(format!(
            "Instalação incompleta em {}. Selecione outra pasta.",
            destination.display()
        ));
    }
    let io = |e| format!("Erro ao preparar os utilitários MySQL. {e}");
    fs::create_dir_all(root).map_err(io)?;
    let mut file = tempfile::tempfile_in(root).map_err(io)?;
    if !progress(0.) {
        return Err("Download cancelado.".into());
    }
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(1800)))
        .user_agent("DBear (Atentor/DBear)")
        .build()
        .new_agent();
    let mut response = agent
        .get(URL)
        .call()
        .map_err(|e| format!("Falha ao baixar o pacote oficial MySQL. {e}"))?;
    if response.status() != 200 {
        return Err("Resposta inesperada do servidor de downloads MySQL.".into());
    }
    let mut reader = response.body_mut().with_config().limit(BYTES + 1).reader();
    let mut bytes = 0;
    let mut last = 0;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = reader.read(&mut buffer).map_err(io)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        file.write_all(&buffer[..n]).map_err(io)?;
        hash.update(&buffer[..n]);
        if bytes - last >= 1024 * 1024 || bytes == BYTES {
            if !progress(bytes as f32 / BYTES as f32) {
                return Err("Download cancelado.".into());
            }
            last = bytes;
        }
    }
    let digest: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if bytes != BYTES || digest != DIGEST {
        return Err("O tamanho ou SHA-256 do pacote MySQL diverge do esperado. Nenhum arquivo foi instalado.".into());
    }
    file.rewind().map_err(io)?;
    let temp = tempfile::tempdir_in(root).map_err(io)?;
    let stage = temp.path().join(PACKAGE);
    fs::create_dir_all(stage.join("bin")).map_err(io)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    // Extract only the client programs, runtime libraries and notices.
    for name in [
        "LICENSE",
        "README",
        "bin/mysql.exe",
        "bin/mysqldump.exe",
        "bin/libcrypto-3-x64.dll",
        "bin/libssl-3-x64.dll",
    ] {
        let mut member = archive
            .by_name(&format!("{PACKAGE}/{name}"))
            .map_err(|e| e.to_string())?;
        let mut output = File::create_new(stage.join(name)).map_err(io)?;
        std::io::copy(&mut member, &mut output).map_err(io)?;
    }
    if !progress(1.) {
        return Err("Download cancelado.".into());
    }
    fs::rename(stage, destination).map_err(io)?;
    Ok(bin)
}

#[cfg(test)]
#[test]
#[ignore = "downloads the official MySQL Community ZIP"]
fn mysql_tools_install_and_start() {
    let temp = tempfile::tempdir().unwrap();
    // The complete integration run also exercises these exact binaries
    // against a live server. Never reuse an existing installation for this test.
    let root = std::env::var_os("DBEAR_MYSQL_TEST_TOOLS")
        .map(PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    assert!(!root.join(PACKAGE).exists());
    let bin = install_in(&root, |_| true).unwrap();
    assert_eq!(install_in(&root, |_| false).unwrap(), bin);
    for name in ["mysql.exe", "mysqldump.exe"] {
        let version = std::process::Command::new(bin.join(name))
            .args(["--no-defaults", "--no-login-paths", "--version"])
            .output()
            .unwrap();
        assert!(version.status.success());
        assert!(String::from_utf8_lossy(&version.stdout).contains("8.4.13"));
    }
}

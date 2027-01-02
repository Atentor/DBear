//! Optional official clients. Only the six pinned files of a verified archive
//! enter a fresh staging directory. Neither profile nor password is needed.
use dbear_mysql::backup::{Dump, Operation};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    time::Duration,
};

struct Package {
    id: &'static str,
    url: &'static str,
    bytes: u64,
    digest: &'static str,
    installed_digest: &'static str,
    files: [&'static str; 6],
}

const MAC_FILES: [&str; 6] = [
    "LICENSE",
    "README",
    "bin/mysql",
    "bin/mysqldump",
    "lib/libcrypto.3.dylib",
    "lib/libssl.3.dylib",
];

// Package hashes pinned after checking the MySQL Release Engineering detached
// signatures (BCA43417C3B485DD128EC6D4B7B3B788A8D3785C). Keep the archive URL
// for Intel Macs, for which 8.4.13.1 has no official binary.
fn package_for(os: &str, arch: &str, macos: Option<&str>) -> Option<&'static Package> {
    if os == "macos"
        && macos
            .and_then(|s| s.trim().split('.').next()?.parse::<u32>().ok())
            .is_none_or(|major| major < 14)
    {
        return None;
    }
    Some(match (os, arch) {
        ("windows", "x86_64") => &Package {
            id: "mysql-8.4.13.1-winx64",
            url: "https://cdn.mysql.com/Downloads/MySQL-8.4/mysql-8.4.13.1-winx64.zip",
            bytes: 281_355_352,
            digest: "b96b13299bd0e74deaf543ae77d7aea5dac57bfae24ae30902d8899912a43382",
            installed_digest: "464e00214a0c9d015edf7c8e7a4cd05e10f1efde6cf9fd20fd52803e0bd3aa4b",
            files: [
                "LICENSE",
                "README",
                "bin/mysql.exe",
                "bin/mysqldump.exe",
                "bin/libcrypto-3-x64.dll",
                "bin/libssl-3-x64.dll",
            ],
        },
        ("linux", "x86_64") => &Package {
            id: "mysql-8.4.13.1-linux-glibc2.28-x86_64-minimal",
            url: "https://cdn.mysql.com/Downloads/MySQL-8.4/mysql-8.4.13.1-linux-glibc2.28-x86_64-minimal.tar.xz",
            bytes: 79_749_324,
            digest: "88a70ec3dd9b55a79c0767b352022de95ff9b6ba7db439b6a7577544b4dce160",
            installed_digest: "4ea562f327e78cfda7012bf90cf767a9de514ab7826c93814ffb4b7c067372cb",
            files: [
                "LICENSE",
                "README",
                "bin/mysql",
                "bin/mysqldump",
                "lib/private/libcrypto.so.3",
                "lib/private/libssl.so.3",
            ],
        },
        ("macos", "aarch64") => &Package {
            id: "mysql-8.4.13.1-macos15-arm64",
            url: "https://cdn.mysql.com/Downloads/MySQL-8.4/mysql-8.4.13.1-macos15-arm64.tar.gz",
            bytes: 165_361_031,
            digest: "037e10356421005ad693e62dba823912861f5949facfe7aeca56626d29e01b89",
            installed_digest: "33a52d747c72f85d4ae5293021424a0a93e8b56164a2d72dfdb2c5507c208adc",
            files: MAC_FILES,
        },
        ("macos", "x86_64") => &Package {
            id: "mysql-8.4.11-macos15-x86_64",
            url: "https://cdn.mysql.com/archives/mysql-8.4/mysql-8.4.11-macos15-x86_64.tar.gz",
            bytes: 171_974_960,
            digest: "90e8aea10698d01b978f0179e72e8d5e2cbe9f9bd5771e88b0b75d7c82244d3f",
            installed_digest: "4325d7ed44728205028ec17411c2ab1cbe20734424e8e2e8939c9ecf76ca16b0",
            files: MAC_FILES,
        },
        _ => return None,
    })
}

// Only the background discovery/installation worker initializes this cell.
// Rendering must neither start a process nor wait for its result.
static PACKAGE: std::sync::OnceLock<Option<&'static Package>> = std::sync::OnceLock::new();

fn package() -> Option<&'static Package> {
    *PACKAGE.get_or_init(|| {
        let version = if cfg!(target_os = "macos") {
            std::process::Command::new("/usr/bin/sw_vers")
                .arg("-productVersion")
                .output()
                .ok()
                .filter(|v| v.status.success())
                .and_then(|v| String::from_utf8(v.stdout).ok())
        } else {
            None
        };
        package_for(
            std::env::consts::OS,
            std::env::consts::ARCH,
            version.as_deref(),
        )
    })
}

pub(super) fn label() -> Option<String> {
    let p = PACKAGE.get().copied().flatten()?;
    let version = p.id.split('-').nth(1)?;
    Some(format!(
        "Baixar utilitários MySQL {version} · {:.0} MiB",
        p.bytes as f64 / 1048576.
    ))
}

fn root() -> Result<PathBuf, String> {
    let base = match std::env::consts::OS {
        "windows" => std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("DBear")),
        "linux" => std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::home_dir().map(|p| p.join(".local/share")))
            .map(|p| p.join("dbear")),
        "macos" => std::env::home_dir().map(|p| p.join("Library/Application Support/DBear")),
        _ => None,
    };
    base.filter(|p| p.is_absolute())
        .map(|p| p.join("tools/mysql"))
        .ok_or_else(|| "Pasta local indisponível.".into())
}

fn io(e: impl std::fmt::Display) -> String {
    format!("Erro ao preparar os utilitários MySQL. {e}")
}

fn hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

const MAX_FILE: u64 = 32 * 1024 * 1024;

// Hash length-prefixed contents in manifest order before running anything,
// including on reuse of a per-user installation.
fn check_files(pkg: &Package, dir: &Path) -> Result<(), String> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    for name in pkg.files {
        let path = dir.join(name);
        let meta = path.symlink_metadata().map_err(io)?;
        if !meta.is_file() || meta.len() > MAX_FILE {
            return Err(format!("Arquivo MySQL inválido em {}.", path.display()));
        }
        let mut file = File::open(&path).map_err(io)?.take(MAX_FILE + 1);
        hash.update(meta.len().to_le_bytes());
        loop {
            let n = file.read(&mut buffer).map_err(io)?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
    }
    if hex(hash) != pkg.installed_digest {
        return Err(format!(
            "Os arquivos em {} divergem do pacote oficial. Selecione outra instalação confiável.",
            dir.display()
        ));
    }
    Ok(())
}

fn verified_bin(pkg: &Package, dir: &Path) -> Result<PathBuf, String> {
    check_files(pkg, dir)?;
    let bin = dir.join("bin");
    for op in [Operation::Dump(Dump::default()), Operation::Restore] {
        op.validate_bin(&bin)?;
    }
    Ok(bin)
}

pub(super) fn cached() -> Option<Result<PathBuf, String>> {
    let pkg = package()?;
    let dir = root().ok()?.join(pkg.id);
    dir.exists().then(|| verified_bin(pkg, &dir))
}

pub(super) fn install(progress: impl Fn(f32) -> bool) -> Result<PathBuf, String> {
    install_in(&root()?, progress)
}

fn install_in(root: &Path, progress: impl Fn(f32) -> bool) -> Result<PathBuf, String> {
    let pkg = package().ok_or("Selecione os clientes MySQL instalados nesta plataforma.")?;
    let destination = root.join(pkg.id);
    if destination.exists() {
        return verified_bin(pkg, &destination);
    }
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
        .get(pkg.url)
        .call()
        .map_err(|e| format!("Falha ao baixar o pacote oficial MySQL. {e}"))?;
    if response.status() != 200 {
        return Err("Resposta inesperada do servidor de downloads MySQL.".into());
    }
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(pkg.bytes + 1)
        .reader();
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
        if bytes - last >= 1024 * 1024 || bytes == pkg.bytes {
            if !progress(bytes as f32 / pkg.bytes as f32) {
                return Err("Download cancelado.".into());
            }
            last = bytes;
        }
    }
    if bytes != pkg.bytes || hex(hash) != pkg.digest {
        return Err("O tamanho ou SHA-256 do pacote MySQL diverge do esperado. Nenhum arquivo foi instalado.".into());
    }
    file.rewind().map_err(io)?;
    let temp = tempfile::tempdir_in(root).map_err(io)?;
    let stage = temp.path().join(pkg.id);
    fs::create_dir(&stage).map_err(io)?;
    extract(pkg, file, &stage)?;
    verified_bin(pkg, &stage)?;
    if !progress(1.) {
        return Err("Download cancelado.".into());
    }
    fs::rename(stage, &destination).map_err(io)?;
    Ok(destination.join("bin"))
}

fn write_file(stage: &Path, name: &str, reader: impl Read) -> Result<(), String> {
    let path = stage.join(name);
    fs::create_dir_all(path.parent().unwrap()).map_err(io)?;
    let mut options = File::options();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if name.starts_with("bin/") {
            0o700
        } else {
            0o600
        });
    }
    let mut out = options.open(path).map_err(io)?;
    let size = std::io::copy(&mut reader.take(MAX_FILE + 1), &mut out).map_err(io)?;
    if size == 0 || size > MAX_FILE {
        return Err(format!("Tamanho inválido para {name}."));
    }
    Ok(())
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn extract(pkg: &Package, file: File, stage: &Path) -> Result<(), String> {
    let mut archive = zip::ZipArchive::new(file).map_err(io)?;
    for name in pkg.files {
        let member = archive.by_name(&format!("{}/{name}", pkg.id)).map_err(io)?;
        if !member.is_file() || member.is_symlink() {
            return Err(format!("Entrada inválida no pacote MySQL para {name}."));
        }
        write_file(stage, name, member)?;
    }
    Ok(())
}

#[cfg(unix)]
fn extract(pkg: &Package, file: File, stage: &Path) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if pkg.url.ends_with(".tar.xz") {
        return extract_tar(
            pkg,
            lzma_rust2::XzReader::new(std::io::BufReader::new(file), false),
            stage,
        );
    }
    extract_tar(pkg, flate2::read::GzDecoder::new(file), stage)
}

#[cfg(unix)]
fn extract_tar(pkg: &Package, reader: impl Read, stage: &Path) -> Result<(), String> {
    // Do not unpack archive paths, links, permissions, owner or special files.
    // The only output paths ever used are literals in the local manifest.
    let names = pkg.files.map(|name| format!("{}/{name}", pkg.id));
    let mut archive = tar::Archive::new(reader.take(1024 * 1024 * 1024));
    let mut remaining = names.len();
    for member in archive.entries().map_err(io)? {
        let member = member.map_err(io)?;
        let Some(index) = names
            .iter()
            .position(|n| member.path_bytes().as_ref() == n.as_bytes())
        else {
            continue;
        };
        if !member.header().entry_type().is_file() || member.size() > MAX_FILE {
            return Err(format!(
                "Entrada inválida no pacote MySQL para {}.",
                pkg.files[index]
            ));
        }
        write_file(stage, pkg.files[index], member)?;
        remaining -= 1;
        if remaining == 0 {
            return Ok(());
        }
    }
    Err("Pacote MySQL incompleto.".into())
}

#[cfg(not(any(unix, all(windows, target_arch = "x86_64"))))]
fn extract(_: &Package, _: File, _: &Path) -> Result<(), String> {
    Err("Escolha uma instalação local.".into())
}

#[test]
fn mysql_tools_only_offer_macos_downloads_where_the_official_clients_can_run() {
    for arch in ["aarch64", "x86_64"] {
        for old in [
            None,
            Some(""),
            Some("unknown"),
            Some("12.7.6"),
            Some("13.7.8\n"),
        ] {
            assert!(package_for("macos", arch, old).is_none());
        }
        for supported in ["14.0\n", "15.3.2", "26.1"] {
            assert!(package_for("macos", arch, Some(supported)).is_some());
        }
    }
}

#[test]
fn mysql_tools_manifests_pin_both_the_archive_and_the_installed_files() {
    for (os, arch) in [
        ("windows", "x86_64"),
        ("linux", "x86_64"),
        ("macos", "x86_64"),
        ("macos", "aarch64"),
    ] {
        let pkg = package_for(os, arch, Some("15.0")).unwrap();
        assert!(pkg.url.starts_with("https://cdn.mysql.com/"));
        assert!(pkg.url.contains(pkg.id));
        for digest in [pkg.digest, pkg.installed_digest] {
            assert_eq!(digest.len(), 64);
            assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        assert_ne!(pkg.digest, pkg.installed_digest);
        let dir = tempfile::tempdir().unwrap();
        for name in pkg.files {
            assert!(
                Path::new(name)
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
            );
            write_file(dir.path(), name, &b"not the original bytes"[..]).unwrap();
        }
        assert!(check_files(pkg, dir.path()).is_err());
    }
    assert!(package_for("linux", "unknown", None).is_none());
}

#[cfg(unix)]
#[test]
fn mysql_tools_tar_never_extracts_links_or_unlisted_files() {
    use std::os::unix::fs::PermissionsExt;
    let pkg = package_for("macos", "aarch64", Some("14.0")).unwrap();
    for linked in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let stage = temp.path().join("stage");
        let mut tar = tar::Builder::new(Vec::new());
        for name in ["unlisted.sql"].into_iter().chain(pkg.files) {
            let path = format!("{}/{name}", pkg.id);
            let mut header = tar::Header::new_ustar();
            header.set_mode(0o777);
            if linked && name == "bin/mysql" {
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                tar.append_link(&mut header, path, "../../outside").unwrap();
            } else {
                header.set_size(3);
                tar.append_data(&mut header, path, &b"abc"[..]).unwrap();
            }
        }
        let body = tar.into_inner().unwrap();
        let result = extract_tar(pkg, body.as_slice(), &stage);
        assert!(!stage.join("unlisted.sql").exists());
        assert!(!temp.path().join("outside").exists());
        let program = stage.join("bin/mysql");
        if linked {
            assert!(result.is_err());
            assert!(program.symlink_metadata().is_err());
        } else {
            result.unwrap();
            assert_eq!(
                program.metadata().unwrap().permissions().mode() & 0o777,
                0o700
            );
            assert_eq!(
                stage
                    .join("lib/libssl.3.dylib")
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
    }
}

#[test]
#[ignore = "downloads the official MySQL Community clients for this platform"]
fn mysql_tools_install_and_start() {
    let temp = tempfile::tempdir().unwrap();
    let root = std::env::var_os("DBEAR_MYSQL_TEST_TOOLS")
        .map(PathBuf::from)
        .unwrap_or_else(|| temp.path().to_owned());
    let pkg = package().unwrap();
    assert!(!root.join(pkg.id).exists());
    let bin = install_in(&root, |_| true).unwrap();
    assert_eq!(install_in(&root, |_| false).unwrap(), bin);
    assert_eq!(bin, root.join(pkg.id).join("bin"));
}

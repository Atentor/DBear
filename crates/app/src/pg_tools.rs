//! The helper runs outside the UI thread. Its only inputs are the embedded
//! package manifest and an isolated staging directory. No profile or password.
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

pub struct Installer {
    child: Child,
    work: tempfile::TempDir,
    started: Instant,
    pub progress: f32,
    pub message: String,
}

impl Installer {
    pub fn start(major: u32) -> Result<Self, String> {
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err("Escolha a pasta bin do PostgreSQL neste sistema.".into());
        }
        let root = std::env::var_os("LOCALAPPDATA").ok_or("Pasta local indisponível.")?;
        Self::in_dir(major, &PathBuf::from(root).join("DBear/tools/postgresql"))
    }

    fn in_dir(major: u32, root: &Path) -> Result<Self, String> {
        let packages: serde_json::Value =
            serde_json::from_str(include_str!("pg_tools.json")).map_err(|e| e.to_string())?;
        let package = packages
            .get(major.to_string())
            .ok_or_else(|| format!("Escolha a pasta bin manualmente para o PostgreSQL {major}."))?;
        let dir = root.join(major.to_string());
        let io = |e: std::io::Error| format!("Falha ao preparar os utilitários. {e}");
        fs::create_dir_all(&dir).map_err(io)?;
        let work = tempfile::tempdir_in(&dir).map_err(io)?;
        fs::write(work.path().join("package.json"), package.to_string()).map_err(io)?;
        let windows = std::env::var_os("SystemRoot").ok_or("Windows PowerShell indisponível.")?;
        let mut cmd = Command::new(
            PathBuf::from(windows).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        );
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("PG")
            {
                cmd.env_remove(name);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let child = cmd
            .current_dir(work.path())
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                include_str!("pg_tools.ps1"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(io)?;
        Ok(Self {
            child,
            work,
            started: Instant::now(),
            progress: 0.,
            message: format!("Preparando PostgreSQL {major}…"),
        })
    }

    pub fn poll(&mut self) -> Option<Result<PathBuf, String>> {
        let path = self.work.path();
        match self.child.try_wait() {
            Ok(None) if self.started.elapsed() < Duration::from_secs(180) => {
                if let Ok(text) = fs::read_to_string(path.join("progress"))
                    && let Some((percent, message)) = text.split_once('|')
                    && let Ok(percent) = percent.parse::<f32>()
                {
                    self.progress = percent / 100.;
                    self.message = message.to_owned();
                }
                None
            }
            Ok(None) => Some(Err("Tempo esgotado ao preparar os utilitários.".into())),
            Ok(Some(status)) if status.success() => Some(Ok(path.parent().unwrap().join("bin"))),
            Ok(Some(_)) => Some(Err(fs::read_to_string(path.join("error")).unwrap_or_else(
                |_| {
                    "Falha ao instalar. Verifique o Windows PowerShell ou selecione a pasta bin."
                        .into()
                },
            ))),
            Err(e) => Some(Err(e.to_string())),
        }
    }
}

impl Drop for Installer {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Downloads verified PostgreSQL utilities to a disposable directory"]
    fn download_and_reuse() {
        let root = tempfile::tempdir().unwrap();
        let install = |major| {
            let mut installer = Installer::in_dir(major, root.path()).unwrap();
            loop {
                if let Some(result) = installer.poll() {
                    return result.unwrap_or_else(|e| panic!("PostgreSQL {major}: {e}"));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        };
        for major in 15..=19 {
            let bin = install(major);
            let exe = bin.join("pg_dump.exe");
            let date = fs::metadata(&exe).unwrap().modified().unwrap();
            assert!(bin.join("pg_restore.exe").is_file());
            assert_eq!(install(major), bin);
            assert_eq!(fs::metadata(exe).unwrap().modified().unwrap(), date);
        }
        let dll = root.path().join("18/bin/libpq.dll");
        let bytes = fs::read(&dll).unwrap();
        fs::write(&dll, vec![0; bytes.len()]).unwrap();
        install(18);
        assert_eq!(fs::read(&dll).unwrap(), bytes);
    }

    #[test]
    fn unknown_versions_do_not_trigger_a_download() {
        let root = tempfile::tempdir().unwrap();
        assert!(Installer::in_dir(0, root.path()).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

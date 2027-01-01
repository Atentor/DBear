//! Discovery (including network shares), helper process, progress files and
//! cleanup belong to the worker. It never receives a profile or password.
use egui::Context;
use restgo_postgres::backup::Operation;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant},
};

type Outcome = Result<PathBuf, String>;

pub struct Installer {
    // Dropping this sender wakes the worker immediately, even on dialog close.
    _cancel: mpsc::Sender<()>,
    updates: mpsc::Receiver<(f32, String)>,
    result: mpsc::Receiver<Outcome>,
    pub progress: f32,
    pub message: String,
}

struct Worker {
    ctx: Context,
    cancel: mpsc::Receiver<()>,
    updates: mpsc::SyncSender<(f32, String)>,
}

impl Installer {
    pub fn discover(
        ctx: &Context,
        operation: Operation,
        major: u32,
        preferred: Option<PathBuf>,
    ) -> Result<Self, String> {
        Self::spawn(
            ctx,
            format!("Localizando {}…", operation.tool()),
            move |worker| {
                if let Some(dir) = preferred
                    .filter(|dir| dir.is_absolute() && operation.executable(dir).is_file())
                    .or_else(|| operation.find_bin(major))
                {
                    return Ok(dir);
                }
                worker.download(major)
            },
        )
    }

    pub fn selected(ctx: &Context, operation: Operation, bin: PathBuf) -> Result<Self, String> {
        Self::spawn(
            ctx,
            format!("Verificando {}…", operation.tool()),
            move |_| {
                if bin.is_absolute() && operation.executable(&bin).is_file() {
                    Ok(bin)
                } else {
                    Err(format!(
                        "A pasta escolhida não contém {}.",
                        operation.tool()
                    ))
                }
            },
        )
    }

    pub fn start(ctx: &Context, major: u32) -> Result<Self, String> {
        Self::spawn(
            ctx,
            format!("Preparando PostgreSQL {major}…"),
            move |worker| worker.download(major),
        )
    }

    fn spawn(
        ctx: &Context,
        message: String,
        run: impl FnOnce(&Worker) -> Outcome + Send + 'static,
    ) -> Result<Self, String> {
        let (stop, cancel) = mpsc::channel();
        let (send, updates) = mpsc::sync_channel(1);
        let (done, result) = mpsc::sync_channel(1);
        let worker = Worker {
            ctx: ctx.clone(),
            cancel,
            updates: send,
        };
        std::thread::Builder::new()
            .name("dbear-pg-tools".into())
            .spawn(move || {
                if done.send(run(&worker)).is_ok() {
                    worker.ctx.request_repaint();
                }
            })
            .map_err(|e| format!("Falha ao preparar os utilitários. {e}"))?;
        Ok(Self {
            _cancel: stop,
            updates,
            result,
            progress: 0.,
            message,
        })
    }

    pub fn poll(&mut self) -> Option<Outcome> {
        if let Ok((progress, message)) = self.updates.try_recv() {
            self.progress = progress;
            self.message = message;
        }
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some(Err("Preparação dos utilitários interrompida.".into()))
            }
        }
    }
}

impl Worker {
    fn download(&self, major: u32) -> Outcome {
        // A slow PATH lookup may outlive a manual selection. Do not start a
        // replacement download if the original dialog has already gone away.
        if !matches!(self.cancel.try_recv(), Err(TryRecvError::Empty)) {
            return Err("Preparação cancelada.".into());
        }
        if !cfg!(all(windows, target_arch = "x86_64")) {
            return Err(format!(
                "Instale os utilitários do PostgreSQL {major} e selecione a pasta que contém pg_dump e pg_restore."
            ));
        }
        let root = std::env::var_os("LOCALAPPDATA").ok_or("Pasta local indisponível.")?;
        self.wait(Download::in_dir(
            major,
            &PathBuf::from(root).join("DBear/tools/postgresql"),
        )?)
    }

    fn wait(&self, mut job: Download) -> Outcome {
        let mut last = String::new();
        let mut last_progress = 0.;
        loop {
            if let Some(result) = job.poll() {
                return result;
            }
            if (job.message != last || job.progress != last_progress)
                && self
                    .updates
                    .try_send((job.progress, job.message.clone()))
                    .is_ok()
            {
                last.clone_from(&job.message);
                last_progress = job.progress;
                self.ctx.request_repaint();
            }
            if !matches!(
                self.cancel.recv_timeout(Duration::from_millis(200)),
                Err(RecvTimeoutError::Timeout)
            ) {
                return Err("Preparação cancelada.".into());
            }
        }
    }
}

struct Download {
    child: Child,
    work: tempfile::TempDir,
    started: Instant,
    progress: f32,
    message: String,
}

impl Download {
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

    fn poll(&mut self) -> Option<Outcome> {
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

impl Drop for Download {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use restgo_postgres::backup::Scope;

    #[test]
    fn discovery_prefers_the_configured_path_and_selection_checks_the_right_executable() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().to_owned();
        let dump = Operation::Dump(Scope::All);
        let restore = Operation::Restore {
            clean: false,
            ownership: false,
        };
        fs::write(dump.executable(&bin), []).unwrap();
        let ctx = Context::default();
        let (wake, wakes) = mpsc::channel();
        ctx.set_repaint_observer(move |info| {
            let _ = wake.send(info.delay);
        });
        let finish = |mut installer: Installer| {
            assert_eq!(
                wakes.recv_timeout(Duration::from_secs(5)).unwrap(),
                Duration::ZERO
            );
            installer.poll().unwrap()
        };
        assert_eq!(
            finish(Installer::discover(&ctx, dump, 0, Some(bin.clone())).unwrap()).unwrap(),
            bin
        );
        assert!(
            finish(Installer::selected(&ctx, restore, bin.clone()).unwrap())
                .unwrap_err()
                .contains("pg_restore")
        );
        fs::write(restore.executable(&bin), []).unwrap();
        assert_eq!(
            finish(Installer::selected(&ctx, restore, bin.clone()).unwrap()).unwrap(),
            bin
        );
    }

    #[test]
    fn polling_and_closing_a_dialog_do_not_wait_for_the_worker() {
        let (started, ready) = mpsc::channel();
        let (done, closed) = mpsc::channel();
        let mut installer = Installer::spawn(&Context::default(), String::new(), move |worker| {
            worker.updates.send((0.25, "Lendo…".into())).unwrap();
            started.send(()).unwrap();
            let cancelled = worker.cancel.recv_timeout(Duration::from_secs(5));
            done.send(cancelled).unwrap();
            Err("cancelado".into())
        })
        .unwrap();
        ready.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(installer.poll().is_none());
        assert_eq!(installer.message, "Lendo…");
        assert_eq!(installer.progress, 0.25);
        drop(installer);
        assert_eq!(
            closed.recv_timeout(Duration::from_secs(5)).unwrap(),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    #[ignore = "Downloads verified PostgreSQL utilities to a disposable directory"]
    fn download_and_reuse() {
        let root = tempfile::tempdir().unwrap();
        let install = |major| {
            let dir = root.path().to_owned();
            let mut installer =
                Installer::spawn(&Context::default(), String::new(), move |worker| {
                    worker.wait(Download::in_dir(major, &dir)?)
                })
                .unwrap();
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
        assert!(Download::in_dir(0, root.path()).is_err());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }
}

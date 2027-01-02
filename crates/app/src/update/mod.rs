#[cfg(unix)]
#[path = "unix.rs"]
mod download;
#[cfg(windows)]
mod download;
#[cfg(windows)]
pub(crate) mod elevation;
#[cfg(unix)]
#[path = "unix_elevation.rs"]
pub(crate) mod elevation;
#[cfg(unix)]
#[path = "version.rs"]
mod feed;
#[cfg(windows)]
mod feed;
mod http;
#[cfg(windows)]
mod install;
#[cfg(windows)]
mod trust;

use egui::{Context, Label, RichText, Sense, Ui};
use semver::Version;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

const INTERVAL: Duration = Duration::from_secs(4 * 60 * 60);
const RETRY: Duration = Duration::from_secs(30 * 60);
#[cfg(windows)]
const MAX_EXE: u64 = 256 * 1024 * 1024;

enum Status {
    #[cfg(windows)]
    Paused,
    Checking,
    Current,
    Downloading(Version),
    Installed(Version),
    Declined,
    Failed(String),
}

pub(crate) struct Updater {
    current: Version,
    target: PathBuf,
    status: Status,
    next: Instant,
    worker: Option<mpsc::Receiver<Status>>,
    open: Arc<Mutex<bool>>,
}

fn release_version() -> Option<Version> {
    if cfg!(any(test, debug_assertions)) {
        return None;
    }
    #[cfg(unix)]
    download::public_key()?;
    #[cfg(windows)]
    trust::public_key()?;
    feed::stable_version(option_env!("DBEAR_RELEASE_VERSION")?)
}

impl Updater {
    pub(crate) fn for_release() -> Option<Self> {
        let current = release_version()?;
        #[cfg(unix)]
        let target = download::target()?;
        #[cfg(windows)]
        let target = std::env::current_exe().ok()?;
        #[cfg(windows)]
        if !target
            .file_name()?
            .to_str()?
            .eq_ignore_ascii_case("DBear.exe")
        {
            return None;
        }
        Some(Self {
            current,
            #[cfg(unix)]
            status: Status::Checking,
            #[cfg(windows)]
            status: if install::paused(&target) {
                Status::Paused
            } else {
                Status::Checking
            },
            target,
            next: Instant::now(),
            worker: None,
            open: Arc::new(Mutex::new(true)),
        })
    }

    fn start(&mut self, ctx: &Context) {
        let (tx, rx) = mpsc::channel();
        let current = self.current.clone();
        let target = self.target.clone();
        let open = Arc::clone(&self.open);
        let ctx = ctx.clone();
        let started = std::thread::Builder::new()
            .name("dbear-update".into())
            .spawn(move || {
                let report = |status| {
                    if tx.send(status).is_ok() {
                        ctx.request_repaint();
                    }
                };
                let result = download::check(&current, &target, &open, |version| {
                    report(Status::Downloading(version));
                });
                report(match result {
                    Ok(Some(version)) => Status::Installed(version),
                    Ok(None) => Status::Current,
                    Err(message) if message == elevation::CANCELLED => Status::Declined,
                    Err(message) => Status::Failed(message),
                });
            });
        if started.is_ok() {
            self.worker = Some(rx);
            self.status = Status::Checking;
        } else {
            self.status = Status::Failed("Não foi possível iniciar a atualização.".into());
            self.next = Instant::now() + RETRY;
        }
    }

    pub(crate) fn poll(&mut self, ctx: &Context) {
        while let Some(rx) = &self.worker {
            self.status = match rx.try_recv() {
                Ok(status) => status,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Status::Failed("A verificação foi interrompida.".into())
                }
            };
            if !matches!(self.status, Status::Downloading(_)) {
                self.worker = None;
                self.next = Instant::now()
                    + if matches!(self.status, Status::Failed(_)) {
                        RETRY
                    } else {
                        INTERVAL
                    };
            }
        }
        #[cfg(windows)]
        if matches!(self.status, Status::Paused) {
            return;
        }
        if matches!(self.status, Status::Installed(_) | Status::Declined) {
            return;
        }
        if Instant::now() >= self.next {
            self.start(ctx);
        }
        if self.worker.is_none() {
            ctx.request_repaint_after(self.next.saturating_duration_since(Instant::now()));
        } else {
            ctx.request_repaint_after(RETRY);
        }
    }

    pub(crate) fn status(&mut self, ui: &mut Ui) {
        let p = ui::palette(ui);
        let version = format!("DBear {}", self.current);
        let (text, color, hint) = match &self.status {
            #[cfg(windows)]
            Status::Paused => (
                "Atualizações pausadas".into(),
                p.warning,
                "Para reativar, remova DBear.exe.updates-paused da pasta do executável e reabra o DBear.".into(),
            ),
            Status::Checking => (
                "Verificando versão…".into(),
                p.muted,
                "Consultando o GitHub.".into(),
            ),
            Status::Current => (
                version.clone(),
                p.muted,
                "Versão atual. Clique para verificar novamente.".into(),
            ),
            Status::Downloading(v) => (
                format!("Baixando {v}…"),
                p.accent,
                "Você pode continuar trabalhando.".into(),
            ),
            Status::Installed(v) => (
                format!("Versão {v} instalada"),
                p.accent,
                "A nova versão será usada quando você reabrir o DBear.".into(),
            ),
            Status::Declined => (
                "Autorizar atualização".into(),
                p.warning,
                "Instalação cancelada. Clique para solicitar autorização novamente.".into(),
            ),
            Status::Failed(error) => (
                "Verificar atualização".into(),
                p.warning,
                format!("{error} Clique para tentar novamente."),
            ),
        };
        let clickable = matches!(
            self.status,
            Status::Current | Status::Failed(_) | Status::Declined
        );
        let sense = if clickable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui
            .add(
                Label::new(RichText::new(text).size(12.).color(color))
                    .truncate()
                    .sense(sense),
            )
            .on_hover_text(format!("{version}\n{hint}"));
        if clickable
            && response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        {
            self.status = Status::Checking;
            self.next = Instant::now();
            ui.ctx().request_repaint();
        }
    }
}

#[allow(
    dead_code,
    reason = "The desktop smoke example omits the CLI entry point"
)]
#[cfg(windows)]
pub(crate) fn rollback() {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
    let dialog = || MessageDialog::new().set_title("DBear · Restaurar versão anterior");
    if dialog()
        .set_level(MessageLevel::Warning)
        .set_buttons(MessageButtons::YesNo)
        .set_description("Feche as outras janelas do DBear antes de continuar. Restaurar a versão anterior e pausar as atualizações automáticas nesta pasta?")
        .show() != MessageDialogResult::Yes
    {
        return;
    }
    let restore = || {
        let current = release_version().ok_or(
            "A restauração requer uma versão estável do DBear com a chave de atualização.",
        )?;
        let target = std::env::current_exe().map_err(|e| e.to_string())?;
        install::rollback(&target, &current, trust::verify)
    };
    match restore() {
        Ok(version) => {
            dialog().set_description(format!("Versão {version} restaurada. Abra o DBear novamente. Para reativar as atualizações, remova DBear.exe.updates-paused da pasta do executável.")).show();
        }
        Err(error) => {
            dialog()
                .set_level(MessageLevel::Error)
                .set_description(error)
                .show();
        }
    }
}

impl Drop for Updater {
    fn drop(&mut self) {
        // Closing can abandon a network request, never a file replacement.
        if let Ok(mut open) = self.open.lock() {
            *open = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pending() -> (Updater, mpsc::Sender<Status>) {
        let (tx, rx) = mpsc::channel();
        (
            Updater {
                current: Version::new(1, 0, 0),
                target: PathBuf::new(),
                status: Status::Checking,
                next: Instant::now(),
                worker: Some(rx),
                open: Arc::new(Mutex::new(true)),
            },
            tx,
        )
    }

    #[test]
    fn declined_elevation_waits_for_manual_retry() {
        let (mut updater, tx) = pending();
        tx.send(Status::Declined).unwrap();
        let ctx = Context::default();
        updater.poll(&ctx);
        updater.next = Instant::now();
        updater.poll(&ctx);
        assert!(updater.worker.is_none());
        assert!(matches!(updater.status, Status::Declined));
    }

    #[test]
    fn automatic_checks_retry_on_failure_and_stop_after_installation() {
        let ctx = Context::default();
        for (status, delay) in [
            (Status::Current, INTERVAL),
            (Status::Failed("offline".into()), RETRY),
        ] {
            let (mut updater, tx) = pending();
            tx.send(status).unwrap();
            let start = Instant::now();
            updater.poll(&ctx);
            assert!(updater.worker.is_none());
            assert!((start + delay..=Instant::now() + delay).contains(&updater.next));
        }
        let (mut updater, tx) = pending();
        let newer = Version::new(1, 1, 0);
        tx.send(Status::Downloading(newer.clone())).unwrap();
        updater.poll(&ctx);
        assert!(updater.worker.is_some());
        tx.send(Status::Installed(newer)).unwrap();
        updater.poll(&ctx);
        updater.next = Instant::now();
        updater.poll(&ctx);
        assert!(updater.worker.is_none());
        assert!(matches!(updater.status, Status::Installed(_)));
        #[cfg(windows)]
        {
            updater.status = Status::Paused;
            updater.poll(&ctx);
            assert!(updater.worker.is_none());
        }
        let open = Arc::clone(&updater.open);
        drop(updater);
        assert!(!*open.lock().unwrap());
    }

    #[test]
    fn status_is_visible_in_a_small_window_and_can_trigger_a_check() {
        use egui::{Event, Modifiers, PointerButton, RawInput, Rect, epaint::Shape, vec2};
        let ctx = Context::default();
        let mut app = super::super::App::new(&ctx, Ok(settings::Settings::default()));
        assert!(app.updater.is_none());
        let (mut updater, tx) = pending();
        tx.send(Status::Current).unwrap();
        updater.poll(&ctx);
        app.updater = Some(updater);
        let mut frame = |events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
                    events,
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
        };
        frame(vec![]).drop_without_applying_deltas();
        let out = frame(vec![]);
        let pos = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "DBear 1.0.0" => {
                    // A right-aligned galley is anchored at the end of the row.
                    let rect = t.galley.rect.translate(t.pos.to_vec2());
                    assert!(
                        s.clip_rect.contains_rect(rect) && rect.top() >= 526.,
                        "label {rect:?} inside {:?}",
                        s.clip_rect
                    );
                    Some(rect.center())
                }
                _ => None,
            })
            .unwrap();
        out.drop_without_applying_deltas();
        let mut events = vec![Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        frame(events).drop_without_applying_deltas();
        assert!(app.updater.unwrap().next <= Instant::now());
    }
}

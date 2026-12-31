use super::preferences::Job;
use crate::provider;
use database::{Engine, Profile};
use std::path::{Path, PathBuf};
use ui::{ConnectionForm, OracleClientSetup};

#[cfg(all(windows, target_arch = "x86_64"))]
use crate::oracle_client;
#[cfg(all(windows, target_arch = "x86_64"))]
use std::sync::{Arc, Mutex};
#[cfg(all(windows, target_arch = "x86_64"))]
use ui::{OracleClientDownload, OracleClientProgress};

#[derive(Default)]
pub(super) struct Lookup {
    pending: Option<(String, Job<PathBuf>)>,
    checked: Option<(String, Result<PathBuf, String>)>,
}

impl Lookup {
    pub(super) fn poll(&mut self, ctx: &egui::Context, profile: &Profile) {
        if let Some(result) = self.pending.as_ref().and_then(|(_, job)| job.poll()) {
            let (explicit, _) = self.pending.take().unwrap();
            self.checked = Some((explicit, result));
        }
        let explicit = profile.oracle_client_dir.trim();
        if profile.engine == Engine::Oracle
            && profile.oracle_legacy
            && self.pending.is_none()
            && self.result(profile).is_none()
        {
            let path = explicit.to_owned();
            self.pending = Some((
                explicit.to_owned(),
                Job::start(ctx, move || provider::oracle_client_directory(&path)),
            ));
        }
    }

    fn result(&self, profile: &Profile) -> Option<Result<&Path, &str>> {
        let (explicit, result) = self.checked.as_ref()?;
        (profile.engine == Engine::Oracle
            && profile.oracle_legacy
            && profile.oracle_client_dir.trim() == explicit)
            .then(|| result.as_deref().map_err(String::as_str))
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
struct Installation {
    progress: Arc<Mutex<OracleClientProgress>>,
    job: Job<PathBuf>,
}

#[derive(Default)]
pub(super) struct Installer {
    #[cfg(all(windows, target_arch = "x86_64"))]
    running: Option<Installation>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    failure: Option<String>,
}

impl Installer {
    pub(super) fn setup<'a>(
        &'a self,
        lookup: &'a Lookup,
        form: &ConnectionForm,
    ) -> OracleClientSetup<'a> {
        OracleClientSetup {
            detection: lookup.result(&form.profile),
            #[cfg(all(windows, target_arch = "x86_64"))]
            download: Some(OracleClientDownload {
                package_name: oracle_client::PACKAGE_NAME,
                package_bytes: oracle_client::PACKAGE_BYTES,
                license_url: oracle_client::LICENSE_URL,
                downloads_url: oracle_client::DOWNLOADS_URL,
                progress: self
                    .running
                    .as_ref()
                    .map(|task| *task.progress.lock().unwrap_or_else(|err| err.into_inner())),
                failure: self.failure.as_deref(),
            }),
            #[cfg(all(windows, target_arch = "x86_64"))]
            visual_cpp_url: form
                .status
                .as_ref()
                .and_then(|status| status.as_ref().err())
                .filter(|status| status.starts_with(provider::ORACLE_CLIENT_LOAD_ERROR_PREFIX))
                .map(|_| oracle_client::VC_REDIST_URL),
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            download: None,
            #[cfg(not(all(windows, target_arch = "x86_64")))]
            visual_cpp_url: None,
        }
    }

    pub(super) fn poll(&mut self) -> bool {
        #[cfg(all(windows, target_arch = "x86_64"))]
        if let Some(result) = self.running.as_ref().and_then(|task| task.job.poll()) {
            self.running = None;
            self.failure = result.err();
            return true;
        }
        false
    }

    pub(super) fn start(&mut self, ctx: &egui::Context) {
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let _ = ctx;
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            if self.running.is_some() {
                return;
            }
            let progress = Arc::new(Mutex::new(OracleClientProgress::Starting));
            let worker_progress = progress.clone();
            let wake = ctx.clone();
            let job = Job::start(ctx, move || {
                let mut last_percent = None;
                oracle_client::install(|update| {
                    let update = match update {
                        oracle_client::InstallProgress::Download { received, total } => {
                            let percent = received.saturating_mul(100).checked_div(total);
                            if percent == last_percent {
                                return;
                            }
                            last_percent = percent;
                            OracleClientProgress::Downloading { received, total }
                        }
                        oracle_client::InstallProgress::Extracting => {
                            OracleClientProgress::Extracting
                        }
                    };
                    *worker_progress
                        .lock()
                        .unwrap_or_else(|err| err.into_inner()) = update;
                    wake.request_repaint();
                })
            });
            self.failure = None;
            self.running = Some(Installation { progress, job });
            ctx.request_repaint();
        }
    }
}

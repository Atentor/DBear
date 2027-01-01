use super::*;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OracleClientProgress {
    Starting,
    Downloading { received: u64, total: u64 },
    Extracting,
}

pub struct OracleClientDownload<'a> {
    pub package_name: &'static str,
    pub package_bytes: u64,
    pub license_url: &'static str,
    pub downloads_url: &'static str,
    pub progress: Option<OracleClientProgress>,
    pub failure: Option<&'a str>,
}

#[derive(Default)]
pub struct OracleClientSetup<'a> {
    pub detection: Option<Result<&'a Path, &'a str>>,
    pub download: Option<OracleClientDownload<'a>>,
    pub visual_cpp_url: Option<&'static str>,
}

impl OracleClientSetup<'_> {
    pub(super) fn installing(&self) -> bool {
        self.progress().is_some()
    }

    fn progress(&self) -> Option<OracleClientProgress> {
        self.download.as_ref()?.progress
    }

    pub(super) fn show_progress(&self, ui: &mut Ui) {
        match self.progress() {
            Some(OracleClientProgress::Downloading { received, total }) if total > 0 => {
                let fraction = received.min(total) as f32 / total as f32;
                ui.add(
                    egui::ProgressBar::new(fraction)
                        .text(format!("Baixando Instant Client… {:.0}%", fraction * 100.)),
                );
            }
            Some(progress) => {
                ui.horizontal(|ui| {
                    crate::busy(ui);
                    ui.label(if progress == OracleClientProgress::Extracting {
                        "Instalando Oracle Instant Client…"
                    } else {
                        "Iniciando download do Oracle Instant Client…"
                    });
                });
            }
            None => {}
        }
    }
}

impl ConnectionForm {
    pub(super) fn oracle_client_fields(
        &mut self,
        ui: &mut Ui,
        act: &mut Option<ConnectAction>,
        client: &OracleClientSetup<'_>,
    ) {
        let (dir, browse) = labeled_input(
            ui,
            "Pasta do cliente Oracle (opcional)",
            TextEdit::singleline(&mut self.profile.oracle_client_dir)
                .hint_text("Detectar automaticamente"),
            Some((Icon::FolderOpen, "Selecionar pasta do Oracle Client")),
        );
        let changed = dir.changed();
        if changed {
            self.clear_destination();
        }
        let automatic = self.profile.oracle_client_dir.trim().is_empty();
        if !automatic {
            dir.on_hover_text(&self.profile.oracle_client_dir);
        }
        if browse {
            *act = Some(ConnectAction::PickOracleClient);
        }
        if changed || (automatic && client.installing()) {
            return;
        }
        let p = palette(ui);
        match (client.detection, client.download.as_ref()) {
            (None, _) => {
                ui.colored_label(p.muted, "Verificando cliente Oracle…");
            }
            (Some(Ok(path)), _) => {
                ui.colored_label(p.muted, "Cliente Oracle detectado")
                    .on_hover_text(path.display().to_string());
            }
            (Some(Err(_)), Some(download)) if automatic => {
                ui.colored_label(p.warning, "Nenhum cliente Oracle x64 detectado.");
                show_download(ui, act, download);
            }
            (Some(Err(error)), _) => {
                ui.colored_label(p.warning, error);
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                if automatic {
                    let url = match (std::env::consts::OS, std::env::consts::ARCH) {
                        ("linux", "x86_64") => {
                            "https://www.oracle.com/database/technologies/instant-client/linux-x86-64-downloads.html"
                        }
                        ("linux", "aarch64") => {
                            "https://www.oracle.com/database/technologies/instant-client/linux-arm-aarch64-downloads.html"
                        }
                        ("macos", "x86_64") => {
                            "https://www.oracle.com/database/technologies/instant-client/macos-intel-x86-downloads.html"
                        }
                        ("macos", "aarch64") => {
                            "https://www.oracle.com/database/technologies/instant-client/macos-arm64-downloads.html"
                        }
                        _ => {
                            "https://www.oracle.com/database/technologies/instant-client/downloads.html"
                        }
                    };
                    ui.hyperlink_to("Baixar Instant Client Basic no site da Oracle", url)
                        .on_hover_text("Siga as instruções da Oracle para seu sistema e selecione a pasta instalada.");
                }
                if !automatic
                    && action(ui, Icon::RefreshCw, "Usar detecção automática", Kind::Plain)
                        .clicked()
                {
                    self.set_oracle_client_dir(String::new());
                }
            }
        }
    }
}

fn show_download(
    ui: &mut Ui,
    act: &mut Option<ConnectAction>,
    download: &OracleClientDownload<'_>,
) {
    let p = palette(ui);
    if let Some(error) = download.failure {
        ui.colored_label(p.warning, error);
    }
    ui.colored_label(
        p.muted,
        format!(
            "{} · {:.0} MiB · instalado para seu usuário do Windows.",
            download.package_name,
            download.package_bytes as f64 / 1_048_576.
        ),
    );
    ui.horizontal_wrapped(|ui| {
        let caption = if download.failure.is_some() {
            "Tentar download novamente"
        } else {
            "Baixar Instant Client"
        };
        if action(ui, Icon::Download, caption, Kind::Plain)
            .on_hover_text("Baixa e instala o pacote Basic oficial da Oracle.")
            .clicked()
        {
            *act = Some(ConnectAction::DownloadOracleClient);
        }
        ui.hyperlink_to("Licença Oracle", download.license_url);
        ui.hyperlink_to("Outras versões", download.downloads_url)
            .on_hover_text(
                "Compatibilidade oficial com Oracle Database 11.2.0.4 ou posterior. Para versões anteriores, selecione a pasta de um cliente compatível.",
            );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Pos2, RawInput, Rect, Shape};

    #[test]
    fn small_oracle_connection_form_guides_and_downloads_a_missing_client() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 550.));
        let mut form = ConnectionForm::new(
            Profile {
                engine: Engine::Oracle,
                oracle_legacy: true,
                host: "db.example.invalid".into(),
                port: 1521,
                database: "ORCL".into(),
                user: "app".into(),
                tls: TlsMode::Disable,
                ..Default::default()
            },
            false,
        );
        form.focus = false;
        form.password = "typed".into();
        let mut render = |detection, progress, events| {
            let mut action = None;
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    action = form.show(
                        ui.ctx(),
                        false,
                        OracleClientSetup {
                            detection,
                            download: Some(OracleClientDownload {
                                package_name: "Oracle Instant Client Basic x64",
                                package_bytes: 1_048_576,
                                license_url: "https://example.invalid/license",
                                downloads_url: "https://example.invalid/download",
                                progress,
                                failure: None,
                            }),
                            visual_cpp_url: None,
                        },
                    );
                },
            );
            (output, action)
        };
        let label_pos = |frame: &egui::FullOutput, label| {
            frame.shapes.iter().find_map(|s| {
                let Shape::Text(text) = &s.shape else {
                    return None;
                };
                let rect = Rect::from_min_size(text.pos, text.galley.size());
                (text.galley.text() == label && s.clip_rect.intersect(screen).contains_rect(rect))
                    .then(|| rect.center())
            })
        };
        let missing = Some(Err("missing"));
        render(missing, None, vec![])
            .0
            .drop_without_applying_deltas();
        let (output, _) = render(missing, None, vec![]);
        let button = label_pos(&output, "Baixar Instant Client").unwrap();
        assert!(label_pos(&output, "Licença Oracle").is_some());
        output.drop_without_applying_deltas();
        let mut click = vec![Event::PointerMoved(button)];
        click.extend([true, false].map(|pressed| Event::PointerButton {
            pos: button,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }));
        let (output, action) = render(missing, None, click);
        assert!(matches!(action, Some(ConnectAction::DownloadOracleClient)));
        output.drop_without_applying_deltas();

        let (output, action) = render(
            missing,
            Some(OracleClientProgress::Downloading {
                received: 1,
                total: 2,
            }),
            vec![Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        assert!(action.is_none());
        assert!(label_pos(&output, "Baixando Instant Client… 50%").is_some());
        assert!(label_pos(&output, "Conectar").is_some());
        output.drop_without_applying_deltas();

        let (output, _) = render(Some(Ok(Path::new("instantclient_19_33"))), None, vec![]);
        assert!(label_pos(&output, "Cliente Oracle detectado").is_some());
        assert!(label_pos(&output, "Baixar Instant Client").is_none());
        output.drop_without_applying_deltas();
        assert!(form.profile.oracle_client_dir.is_empty());
        assert_eq!(form.password, "typed");
    }
}

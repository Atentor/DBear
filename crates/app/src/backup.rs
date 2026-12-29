//! Database tools always use the profile selected in the Explorer, even if
//! another connection owns the active SQL tab.
#[path = "data_pump.rs"]
mod data_pump;
#[path = "pg_tools.rs"]
mod pg_tools;
use crate::model::{App, Connection, Dialog, Id};
pub(crate) use data_pump::DataPumpDialog;
use database::{Profile, TlsMode};
use egui::{Align, Frame, Layout, RichText, ScrollArea, Ui};
use pg_tools::Installer;
use restgo_postgres::backup::{Job, Operation, Scope};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use theme::{Icon, bold};
use ui::{Kind, action, palette, tool};

enum Stage {
    Options,
    Confirm,
    Running {
        job: Job,
        start: Instant,
        stopping: bool,
    },
    Finished(Result<String, String>),
}

pub(crate) struct BackupDialog {
    id: Id,
    operation: Operation,
    file: Option<PathBuf>,
    bin: Option<PathBuf>,
    chosen_bin: bool,
    installer: Option<Installer>,
    major: u32,
    stage: Stage,
    error: Option<String>,
}

impl App {
    pub(crate) fn open_backup(&mut self, id: Id, restore: bool) {
        let Some(live) = self.connection(Some(id)).and_then(|c| c.live.as_ref()) else {
            self.connect(id);
            return;
        };
        if live.busy()
            || self
                .tabs
                .iter()
                .any(|t| t.connection == Some(id) && t.running())
        {
            self.notice = Some("Aguarde a operação em andamento nesta conexão.".into());
            return;
        }
        if restore
            && self
                .tabs
                .iter()
                .any(|t| t.connection == Some(id) && (t.grid.dirty() || t.design.is_some()))
        {
            self.notice = Some(
                "Salve ou reverta as alterações de objetos e da grade antes de restaurar.".into(),
            );
            return;
        }
        if live.session.engine.capabilities().data_pump {
            self.dialog = Some(Dialog::DataPump(Box::new(DataPumpDialog::new(id, restore))));
            return;
        }
        if !live.session.engine.capabilities().pg_backup {
            self.notice = Some("Backup indisponível para esta conexão.".into());
            return;
        }
        let operation = if restore {
            Operation::Restore {
                clean: false,
                ownership: false,
            }
        } else {
            Operation::Dump(Scope::All)
        };
        let major = live
            .info
            .version
            .split('.')
            .next()
            .and_then(|s| s.parse().ok())
            .unwrap_or(live.catalog.server_version_num / 10000);
        let (installer, error) =
            match Installer::discover(&self.ctx, operation, major, self.postgres_bin.clone()) {
                Ok(installer) => (Some(installer), None),
                Err(e) => (None, Some(e)),
            };
        self.notice = None;
        self.dialog = Some(Dialog::Backup(Box::new(BackupDialog {
            id,
            operation,
            file: None,
            bin: None,
            chosen_bin: false,
            installer,
            major,
            stage: Stage::Options,
            error,
        })));
    }

    pub(crate) fn show_backup(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Backup(form)) = &mut self.dialog else {
            return;
        };
        let Some(conn) = self.connections.iter_mut().find(|c| c.id == form.id) else {
            self.dialog = None;
            return;
        };
        let mut persist = false;
        if let Stage::Running { job, .. } = &mut form.stage
            && let Some(result) = job.poll()
        {
            if result.is_ok() {
                if form.chosen_bin && self.postgres_bin != form.bin {
                    self.postgres_bin.clone_from(&form.bin);
                    persist = self.settings_writer.is_some();
                }
                if form.restore() {
                    if let Some(live) = &mut conn.live {
                        self.notice = live.refresh().err();
                    } else {
                        self.notice = Some("Reconecte o perfil para atualizar o catálogo.".into());
                    }
                }
            }
            form.stage = Stage::Finished(result);
        }
        if form.show(ctx, conn) {
            self.dialog = None;
        }
        if persist {
            self.persist();
        }
    }
}

impl BackupDialog {
    pub(crate) fn preparing_tools(&self) -> bool {
        self.installer.is_some()
    }

    pub(crate) fn running(&self) -> bool {
        matches!(self.stage, Stage::Running { .. })
    }

    fn restore(&self) -> bool {
        matches!(self.operation, Operation::Restore { .. })
    }

    fn start(&mut self, conn: &Connection) -> Result<(), String> {
        let file = self.file.clone().ok_or("Selecione o arquivo do backup.")?;
        let bin = self
            .bin
            .clone()
            .ok_or("Selecione a pasta bin do PostgreSQL.")?;
        let mut profile = conn.profile.clone();
        let context = &conn.live.as_ref().ok_or("Conexão encerrada.")?.info.context;
        context.check_owner(&context.schema)?;
        profile.schema.clone_from(&context.schema);
        let job =
            Job::start_with_password(profile, conn.password_source()?, bin, file, self.operation)?;
        self.stage = Stage::Running {
            job,
            start: Instant::now(),
            stopping: false,
        };
        Ok(())
    }

    fn show(&mut self, ctx: &egui::Context, conn: &Connection) -> bool {
        if let Some(installer) = &mut self.installer
            && let Some(result) = installer.poll()
        {
            self.installer = None;
            match result {
                Ok(bin) => self.bin = Some(bin),
                Err(error) => {
                    self.chosen_bin = false;
                    self.error = Some(error);
                }
            }
        }
        let profile = &conn.profile;
        let connected = conn.live.is_some();
        let restore = self.restore();
        let (title, icon) = if restore {
            ("Restaurar backup", Icon::ArchiveRestore)
        } else {
            ("Gerar backup", Icon::DatabaseBackup)
        };
        let mut close = false;
        let id = egui::Id::unique("database-backup");
        let modal = ui::dialog(ctx, id, 580., |ui| {
            theme::color_profile(ui, profile.accent);
            let p = palette(ui);
            ui.horizontal(|ui| {
                ui.label(theme::icon(icon, 18., p.accent));
                ui.label(RichText::new(title).font(bold(20.)));
                if !self.running() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = tool(ui, Icon::X, "Fechar");
                    });
                }
            });
            ScrollArea::vertical()
                .id_salt("backup-options")
                .max_height(ui::dialog_body_height(ctx))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let tls = match profile.tls {
                        TlsMode::VerifyFull => "TLS verificado",
                        TlsMode::Require => "TLS sem verificação",
                        TlsMode::Disable => "Sem TLS",
                    };
                    let label = if restore {
                        "Banco de destino"
                    } else {
                        "Banco de origem"
                    };
                    Frame::new()
                        .fill(p.subtle)
                        .inner_margin(12)
                        .corner_radius(5)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 4.;
                            ui.label(
                                RichText::new(format!("{label} · {}", conn.context_label()))
                                    .font(bold(14.))
                                    .color(p.accent),
                            );
                            ui.colored_label(
                                p.muted,
                                format!(
                                    "{}@{}:{}  ·  {tls}",
                                    profile.user, profile.host, profile.port
                                ),
                            );
                        });
                    if matches!(self.stage, Stage::Options) {
                        self.options(ui, profile);
                    } else {
                        self.summary(ui);
                    }
                    if !connected && matches!(self.stage, Stage::Options | Stage::Confirm) {
                        ui.colored_label(
                            p.danger,
                            "Conexão encerrada. Reconecte o perfil antes de continuar.",
                        );
                    } else if let Some(err) = &self.error {
                        ui.colored_label(p.danger, err);
                    }
                });
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match &mut self.stage {
                    Stage::Running { job, stopping, .. } => {
                        ui.add_enabled_ui(!*stopping, |ui| {
                            if action(ui, Icon::Square, "Cancelar operação", Kind::Outline)
                                .clicked()
                            {
                                job.cancel();
                                *stopping = true;
                            }
                        });
                    }
                    Stage::Finished(result) => {
                        close |= action(ui, Icon::Check, "Fechar", Kind::Primary).clicked();
                        if result.is_err()
                            && connected
                            && action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked()
                        {
                            self.stage = Stage::Options;
                        }
                    }
                    Stage::Options | Stage::Confirm => {
                        let confirm = matches!(self.stage, Stage::Confirm);
                        let review = !confirm && restore;
                        let label = if review {
                            "Revisar restauração"
                        } else {
                            title
                        };
                        let kind = if confirm { Kind::Danger } else { Kind::Primary };
                        let ready = connected && self.bin.is_some() && self.file.is_some();
                        let proceed = ui
                            .add_enabled_ui(ready, |ui| action(ui, icon, label, kind).clicked())
                            .inner;
                        if action(
                            ui,
                            if confirm { Icon::ArrowLeft } else { Icon::X },
                            if confirm { "Voltar" } else { "Cancelar" },
                            Kind::Plain,
                        )
                        .clicked()
                        {
                            self.error = None;
                            if confirm {
                                self.stage = Stage::Options;
                            } else {
                                close = true;
                            }
                        } else if proceed {
                            self.error = None;
                            if review {
                                self.stage = Stage::Confirm;
                            } else if let Err(error) = self.start(conn) {
                                self.error = Some(error);
                            }
                        }
                    }
                }
            });
        });
        !self.running() && (close || modal.should_close())
    }

    fn options(&mut self, ui: &mut Ui, profile: &Profile) {
        let p = palette(ui);
        let restore = self.restore();
        let file_label = if restore {
            "Arquivo de origem"
        } else {
            "Salvar em"
        };
        if choose_path(
            ui,
            file_label,
            self.file.as_deref(),
            "Backup PostgreSQL (.backup, .dump)",
        ) {
            let dialog =
                rfd::FileDialog::new().add_filter("Backup PostgreSQL", &["backup", "dump"]);
            let selected = if restore {
                dialog.add_filter("Todos os arquivos", &["*"]).pick_file()
            } else {
                let name = profile
                    .database
                    .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
                dialog.set_file_name(format!("{name}.backup")).save_file()
            };
            if let Some(file) = selected {
                self.file = Some(file);
                self.error = None;
            }
        }
        ui.separator();
        match &mut self.operation {
            Operation::Dump(scope) => {
                ui.label(RichText::new("Conteúdo do backup").font(bold(15.)));
                ui.horizontal_wrapped(|ui| {
                    ui.radio_value(scope, Scope::All, "Estrutura e dados");
                    ui.radio_value(scope, Scope::Schema, "Só estrutura");
                    ui.radio_value(scope, Scope::Data, "Só dados");
                });
                ui.colored_label(p.muted, "Formato personalizado compactado. Inclui as alterações confirmadas no schema do workspace.");
            }
            Operation::Restore { clean, ownership } => {
                ui.label(RichText::new("Opções de restauração").font(bold(15.)));
                ui.checkbox(ownership, "Restaurar proprietários e permissões")
                    .on_hover_text("Os papéis de origem precisam existir no servidor de destino.");
                ui.checkbox(clean, "Excluir antes de recriar os objetos do backup");
                ui.colored_label(if *clean { p.danger } else { p.muted }, if *clean {
                    "Os dados atuais desses objetos serão perdidos."
                } else {
                    "Para restaurar estrutura e dados, use um schema vazio. Um conflito interrompe a restauração."
                });
            }
        }
        ui.separator();
        let tool_name = self.operation.tool();
        if choose_path(
            ui,
            &format!("Pasta dos utilitários  ·  {tool_name}"),
            self.bin.as_deref(),
            if self.preparing_tools() {
                "Automático · PostgreSQL para Windows x64"
            } else {
                "Selecione a pasta bin do PostgreSQL"
            },
        ) && let Some(bin) = rfd::FileDialog::new()
            .set_title("Pasta bin do PostgreSQL")
            .pick_folder()
        {
            // Drop any previous receiver before checking the new directory.
            // Stale replies can no longer replace the selected path.
            self.installer = None;
            self.bin = None;
            self.chosen_bin = false;
            self.error = None;
            match Installer::selected(ui.ctx(), self.operation, bin) {
                Ok(installer) => {
                    self.chosen_bin = true;
                    self.installer = Some(installer);
                }
                Err(e) => self.error = Some(e),
            }
        }
        if let Some(installer) = &self.installer {
            ui.add(egui::ProgressBar::new(installer.progress).text(&installer.message));
        } else if self.bin.is_none()
            && cfg!(all(windows, target_arch = "x86_64"))
            && (15..=19).contains(&self.major)
            && action(
                ui,
                Icon::RefreshCw,
                "Tentar download novamente",
                Kind::Outline,
            )
            .clicked()
        {
            self.error = None;
            match Installer::start(ui.ctx(), self.major) {
                Ok(installer) => self.installer = Some(installer),
                Err(e) => self.error = Some(e),
            }
        }
        ui.colored_label(
            p.muted,
            "O utilitário abre outra conexão. Finalize as transações pendentes antes de continuar.",
        );
    }

    fn summary(&self, ui: &mut Ui) {
        let p = palette(ui);
        if let Some(file) = &self.file {
            ui.label(RichText::new("Arquivo").font(bold(14.)));
            ui.label(file.display().to_string());
        }
        match &self.stage {
            Stage::Confirm => {
                let Operation::Restore { clean, ownership } = self.operation else {
                    return;
                };
                ui.label(if ownership {
                    "Restaurar os proprietários e as permissões do arquivo."
                } else {
                    "Usar o usuário conectado como proprietário e ignorar as permissões do arquivo."
                });
                if clean {
                    ui.colored_label(p.danger, "Os objetos presentes no backup serão excluídos antes da recriação. Os dados atuais desses objetos serão perdidos.");
                } else {
                    ui.label("Sem exclusão prévia. Um backup só de dados pode acrescentar registros a tabelas existentes.");
                }
                ui.colored_label(p.warning, "Restaure somente arquivos confiáveis. O backup pode executar SQL no banco de destino.");
            }
            Stage::Running {
                start, stopping, ..
            } => {
                let label = if *stopping {
                    "Cancelando"
                } else if self.restore() {
                    "Restaurando"
                } else {
                    "Gerando backup"
                };
                ui.horizontal(|ui| {
                    ui::busy(ui);
                    ui.label(format!("{label}…  ·  {} s", start.elapsed().as_secs()));
                });
                ui.ctx().request_repaint_after(Duration::from_millis(200));
            }
            Stage::Finished(Ok(warnings)) => {
                ui.colored_label(
                    p.accent,
                    if self.restore() {
                        "Restauração concluída."
                    } else {
                        "Backup gerado com sucesso."
                    },
                );
                if !warnings.is_empty() {
                    ui.colored_label(p.warning, warnings);
                }
            }
            Stage::Finished(Err(error)) => {
                ui.colored_label(p.danger, error);
            }
            Stage::Options => {}
        }
    }
}

fn choose_path(ui: &mut Ui, label: &str, path: Option<&Path>, hint: &str) -> bool {
    let p = palette(ui);
    ui.label(RichText::new(label).font(bold(14.)));
    ui.horizontal(|ui| {
        let pick = action(ui, Icon::FolderOpen, "Escolher", Kind::Outline).clicked();
        let text = path.map_or_else(|| hint.to_owned(), |p| p.display().to_string());
        let color = if path.is_some() { p.text } else { p.muted };
        let label = egui::Label::new(RichText::new(&text).color(color))
            .truncate()
            .sense(egui::Sense::click());
        ui.add(label).on_hover_text(text).clicked() || pick
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_dialog_uses_the_target_profile_color() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![Profile::default(), Profile::default()],
                ..Default::default()
            }),
        );
        app.new_tab(None, String::new(), Some(0));
        app.dialog = Some(Dialog::Backup(Box::new(BackupDialog {
            id: 1,
            operation: Operation::Dump(Scope::All),
            file: None,
            bin: None,
            chosen_bin: false,
            installer: None,
            major: 18,
            stage: Stage::Finished(Ok(String::new())),
            error: None,
        })));
        let active = app.connections[0].profile.accent;
        let target = app.connections[1].profile.accent;
        let expected = theme::Palette::for_profile(app.dark, target).primary;
        assert_ne!(
            expected,
            theme::Palette::for_profile(app.dark, active).primary
        );
        theme::set_profile_accent(&ctx, active);
        let frame = |app: &mut App| {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900., 650.),
                    )),
                    ..Default::default()
                },
                |ui| app.shell(ui),
            )
        };
        frame(&mut app).drop_without_applying_deltas();
        let output = frame(&mut app);
        assert!(output.shapes.iter().any(|painted| matches!(
            &painted.shape, egui::Shape::Rect(button) if button.fill == expected
        )));
        output.drop_without_applying_deltas();
    }
}

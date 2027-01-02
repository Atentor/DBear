//! Database tools always use the profile selected in the Explorer, even if
//! another connection owns the active SQL tab.
#[path = "backup_layout.rs"]
mod backup_layout;
#[path = "data_pump.rs"]
mod data_pump;
#[path = "mysql_backup.rs"]
mod mysql_backup;
#[path = "sql_server_backup.rs"]
mod sql_server_backup;
pub(crate) use sql_server_backup::SqlServerBackup;
#[path = "pg_tools.rs"]
mod pg_tools;
use crate::model::{App, Connection, Dialog, Id, Transaction};
pub(crate) use data_pump::DataPumpDialog;
use database::{Profile, TlsMode};
use egui::{Align, Frame, Layout, RichText, ScrollArea, Ui};
pub(crate) use mysql_backup::MysqlBackupDialog;
use pg_tools::Installer;
use restgo_postgres::backup::{Job, Operation, Review, ReviewJob, Scope, Selection};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use theme::{Icon, bold};
use ui::{Kind, action, palette};

enum Stage {
    Options,
    Reviewing(ReviewJob),
    Confirm(Box<Review>),
    Running {
        job: Job,
        start: Instant,
        stopping: bool,
    },
    Finished(Result<String, String>),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Extent {
    #[default]
    Workspace,
    Database,
    Schemas,
    Tables,
}

#[derive(Default)]
struct SelectionForm {
    extent: Extent,
    schemas: String,
    tables: String,
    preview: bool,
}

impl SelectionForm {
    fn selection(&self, schema: &str) -> Selection {
        let lines = |source: &str| {
            source
                .lines()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        };
        match self.extent {
            Extent::Workspace => Selection::Schemas(vec![schema.to_owned()]),
            Extent::Database => Selection::Database,
            Extent::Schemas => Selection::Schemas(lines(&self.schemas)),
            Extent::Tables => Selection::Tables {
                schema: schema.to_owned(),
                names: lines(&self.tables),
            },
        }
    }

    fn show(&mut self, ui: &mut Ui, schema: &str, restore: bool) {
        let p = palette(ui);
        backup_layout::section(ui, "Escopo da operação");
        ui.radio_value(
            &mut self.extent,
            Extent::Workspace,
            format!("Schema do workspace · {schema}"),
        );
        ui.collapsing("Escopo administrativo", |ui| {
            ui.radio_value(&mut self.extent, Extent::Database, "Banco inteiro");
            ui.radio_value(&mut self.extent, Extent::Schemas, "Selecionar schemas");
            ui.radio_value(
                &mut self.extent,
                Extent::Tables,
                format!("Selecionar tabelas em {schema}"),
            );
            if matches!(self.extent, Extent::Schemas | Extent::Tables) {
                let source = if self.extent == Extent::Tables {
                    &mut self.tables
                } else {
                    &mut self.schemas
                };
                ui.add(
                    egui::TextEdit::multiline(source)
                        .hint_text("Um nome exato por linha, sem aspas")
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
            }
            ui.colored_label(p.muted, "O backup não inclui papéis globais, definições de tablespaces ou arquivos físicos do servidor.");
        });
        if self.extent != Extent::Workspace {
            ui.colored_label(
                p.warning,
                format!("Escopo administrativo · {}", self.selection(schema).label()),
            );
        }
        if self.extent == Extent::Tables && restore {
            ui.colored_label(p.warning,"O filtro de tabelas do pg_restore pode omitir índices, constraints e outros objetos dependentes.");
        }
        if self.extent != Extent::Database {
            ui.colored_label(
                p.muted,
                "Dependências fora da seleção podem precisar de preparação separada.",
            );
        }
    }
}

pub(crate) struct BackupDialog {
    id: Id,
    operation: Operation,
    file: Option<PathBuf>,
    bin: Option<PathBuf>,
    chosen_bin: bool,
    installer: Option<Installer>,
    major: u32,
    selection: SelectionForm,
    session: Option<database::SessionContext>,
    stage: Stage,
    error: Option<String>,
}

impl App {
    pub(crate) fn open_backup(&mut self, id: Id, restore: bool) {
        if restore
            && self
                .connection(Some(id))
                .is_some_and(|c| c.profile.read_only)
        {
            self.notice = Some("Perfil de consulta. A restauração está desativada.".into());
            return;
        }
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
        if restore && live.activity.transaction != Transaction::Idle {
            self.notice = Some("Resolva a transação da sessão antes de restaurar.".into());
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
        if live.session.engine == database::Engine::SqlServer {
            if live.activity.transaction != Transaction::Idle
                || self
                    .connection(Some(id))
                    .is_some_and(|c| c.profile.read_only)
            {
                self.notice=Some("Backup do SQL Server requer uma sessão sem transação aberta e com escrita habilitada.".into());
                return;
            }
            self.dialog = Some(Dialog::SqlServerBackup(Box::new(SqlServerBackup::new(
                id,
                live.info.context.clone(),
                restore,
            ))));
            return;
        }
        if live.session.engine == database::Engine::MySql {
            self.dialog = Some(Dialog::MysqlBackup(Box::new(MysqlBackupDialog::new(
                id,
                restore,
                live.info.context.clone(),
                &self.ctx,
            ))));
            return;
        }
        if live.session.engine.capabilities().data_pump {
            self.dialog = Some(Dialog::DataPump(Box::new(DataPumpDialog::new(
                id,
                restore,
                live.info.context.clone(),
            ))));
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
        let session = Some(live.info.context.clone());
        self.notice = None;
        self.dialog = Some(Dialog::Backup(Box::new(BackupDialog {
            id,
            operation,
            file: None,
            bin: None,
            chosen_bin: false,
            installer,
            major,
            selection: SelectionForm::default(),
            session,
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
        if let Stage::Reviewing(job) = &form.stage
            && let Some(result) = job.poll()
        {
            match result {
                Ok(review) => form.stage = Stage::Confirm(Box::new(review)),
                Err(error) => {
                    form.error = Some(error);
                    form.stage = Stage::Options;
                }
            }
        }
        if let Stage::Running { job, .. } = &mut form.stage
            && let Some(result) = job.poll()
        {
            if let Some(scope) = &form.session {
                self.ledger.add(
                    scope,
                    if form.restore() {
                        settings::OperationKind::Restore
                    } else {
                        settings::OperationKind::Backup
                    },
                    result.is_ok(),
                );
            }
            if result.is_ok() && form.chosen_bin && self.postgres_bin != form.bin {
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
        matches!(self.stage, Stage::Running { .. } | Stage::Reviewing(_))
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
        let live = conn.live.as_ref().ok_or("Conexão encerrada.")?;
        let context = &live.info.context;
        if !self
            .session
            .as_ref()
            .is_some_and(|s| s.same_session(context))
        {
            return Err("A sessão mudou. Abra novamente o assistente.".into());
        }
        if live.busy()
            || self.restore()
                && (conn.profile.read_only || live.activity.transaction != Transaction::Idle)
        {
            return Err(
                "O estado da sessão impede a operação. Confira a conexão e a transação.".into(),
            );
        }
        if matches!(self.selection.extent, Extent::Workspace | Extent::Tables) {
            context.check_owner(&context.schema)?;
        }
        let profile = conn.worker_profile();
        let password = conn.password_source()?;
        if matches!(self.stage, Stage::Options) {
            let selection = self.selection.selection(&context.schema);
            self.stage = Stage::Reviewing(ReviewJob::start(
                profile,
                password,
                bin,
                file,
                self.operation,
                selection,
                self.selection.preview,
            )?);
            return Ok(());
        }
        let Stage::Confirm(review) = std::mem::replace(&mut self.stage, Stage::Options) else {
            return Err("Revise a operação antes de continuar.".into());
        };
        let job = Job::start_reviewed(profile, password, *review)?;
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
        let modal = ui::dialog(ctx, id, backup_layout::WIDTH, |ui| {
            theme::color_profile(ui, profile.accent);
            let p = palette(ui);
            close = backup_layout::title(ui, title, icon, !self.running());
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
            let context = Frame::new()
                .fill(p.subtle)
                .inner_margin(egui::Margin::symmetric(12, 8))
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
                    if profile.production {
                        ui.colored_label(
                            p.danger,
                            "Produção · confira o servidor e o escopo da operação.",
                        );
                    }
                });
            let disconnected =
                !connected && matches!(self.stage, Stage::Options | Stage::Confirm(_));
            let gap = ui.spacing().item_spacing.y;
            let feedback_height = 64.;
            let mut body_height =
                ui::dialog_body_height(ctx) - context.response.rect.height() - gap;
            if disconnected || self.error.is_some() {
                body_height -= feedback_height + gap;
            }
            let options = matches!(self.stage, Stage::Options);
            ui.push_id(if options { "options" } else { "summary" }, |ui| {
                backup_layout::body(ui, body_height, |ui| {
                    if options {
                        let schema = conn
                            .live
                            .as_ref()
                            .map_or(profile.schema.as_str(), |l| l.info.schema.as_str());
                        self.options(ui, profile, schema);
                    } else {
                        self.summary(ui);
                    }
                });
            });
            let feedback = if disconnected {
                Some("Conexão encerrada. Reconecte o perfil antes de continuar.")
            } else {
                self.error.as_deref()
            };
            if let Some(feedback) = feedback {
                ScrollArea::vertical()
                    .id_salt("backup-feedback")
                    .max_height(feedback_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| ui.colored_label(p.danger, feedback));
            }
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match &mut self.stage {
                    Stage::Reviewing(job) => {
                        if action(ui, Icon::Square, "Cancelar revisão", Kind::Plain).clicked() {
                            job.cancel();
                        }
                    }
                    Stage::Running { job, stopping, .. } => {
                        ui.add_enabled_ui(!*stopping, |ui| {
                            if action(ui, Icon::Square, "Cancelar operação", Kind::Plain).clicked()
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
                    Stage::Options | Stage::Confirm(_) => {
                        let confirm = matches!(self.stage, Stage::Confirm(_));
                        let label = if !confirm {
                            if restore {
                                "Revisar restauração"
                            } else {
                                "Revisar backup"
                            }
                        } else {
                            title
                        };
                        let kind = if confirm && restore {
                            Kind::Danger
                        } else {
                            Kind::Primary
                        };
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
                            if let Err(error) = self.start(conn) {
                                self.error = Some(error);
                            }
                        }
                    }
                }
            });
        });
        !self.running() && (close || modal.should_close())
    }

    fn options(&mut self, ui: &mut Ui, profile: &Profile, schema: &str) {
        if ui.available_width() >= backup_layout::COLUMNS_MIN_WIDTH {
            ui.columns_const(|[files, settings]| {
                files.vertical(|ui| self.file_and_tools(ui, profile, schema));
                settings.vertical(|ui| self.scope_and_options(ui, schema));
            });
        } else {
            self.file_and_tools(ui, profile, schema);
            ui.separator();
            self.scope_and_options(ui, schema);
        }
    }

    fn file_and_tools(&mut self, ui: &mut Ui, profile: &Profile, schema: &str) {
        let restore = self.restore();
        let file_label = if restore {
            "Arquivo de origem"
        } else {
            "Arquivo de destino"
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
                let tag = match self.selection.extent {
                    Extent::Workspace => format!("schema-{schema}"),
                    Extent::Tables => format!("tabelas-{schema}"),
                    Extent::Schemas => "schemas".into(),
                    Extent::Database => "banco".into(),
                };
                let name = format!("{}-{tag}", profile.database)
                    .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
                dialog.set_file_name(format!("{name}.backup")).save_file()
            };
            if let Some(file) = selected {
                self.file = Some(file);
                self.error = None;
            }
        }
        if restore {
            ui.colored_label(
                palette(ui).warning,
                "Use somente arquivos de origem confiável. O inventário não garante que o conteúdo é seguro.",
            );
        }
        ui.separator();
        backup_layout::section(ui, "Utilitários PostgreSQL");
        if choose_path(
            ui,
            &format!("Pasta bin · {}", self.operation.tool()),
            self.bin.as_deref(),
            if self.preparing_tools() {
                "Localizando utilitários do PostgreSQL…"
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
                Kind::Plain,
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
            palette(ui).muted,
            "Finalize as transações pendentes. O utilitário usa outra conexão.",
        );
    }

    fn scope_and_options(&mut self, ui: &mut Ui, schema: &str) {
        let p = palette(ui);
        let restore = self.restore();
        self.selection.show(ui, schema, restore);
        ui.separator();
        match &mut self.operation {
            Operation::Dump(scope) => {
                backup_layout::section(ui, "Conteúdo do backup");
                ui.radio_value(scope, Scope::All, "Estrutura e dados");
                ui.radio_value(scope, Scope::Schema, "Só estrutura");
                ui.radio_value(scope, Scope::Data, "Só dados");
                ui.colored_label(p.muted, "Formato personalizado compactado. Inclui apenas alterações confirmadas no escopo escolhido.");
            }
            Operation::Restore { clean, ownership } => {
                backup_layout::section(ui, "Opções de restauração");
                ui.checkbox(
                    &mut self.selection.preview,
                    "Inspecionar SQL da estrutura na revisão",
                );
                ui.checkbox(ownership, "Restaurar proprietários e permissões")
                    .on_hover_text("Os papéis de origem precisam existir no servidor de destino.");
                ui.checkbox(clean, "Excluir antes de recriar os objetos do backup");
                ui.colored_label(if *clean { p.danger } else { p.muted }, if *clean {
                    "Os dados atuais desses objetos serão perdidos."
                } else {
                    "Use um schema vazio para restaurar estrutura e dados. Conflitos interrompem a restauração."
                });
            }
        }
    }

    fn summary(&self, ui: &mut Ui) {
        let p = palette(ui);
        if let Some(file) = &self.file {
            ui.label(RichText::new("Arquivo").font(bold(14.)));
            ui.label(file.display().to_string());
        }
        match &self.stage {
            Stage::Reviewing(_) => {
                ui.horizontal(|ui| {
                    ui::busy(ui);
                    ui.label("Conferindo utilitários, catálogo e inventário…");
                });
                ui.ctx().request_repaint_after(Duration::from_millis(150));
            }
            Stage::Confirm(review) => {
                backup_layout::section(ui, "Inventário e escopo");
                if let Operation::Dump(scope) = self.operation {
                    ui.label(match scope {
                        Scope::All => "Estrutura e dados",
                        Scope::Data => "Só dados",
                        Scope::Schema => "Só estrutura",
                    });
                }
                ScrollArea::both()
                    .id_salt("backup-inventory")
                    .max_height(172.)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(&review.summary).monospace())
                                .extend()
                                .selectable(true),
                        );
                    });
                if !review.preview.is_empty() {
                    ui.collapsing("SQL da estrutura · prévia local", |ui| {
                        ScrollArea::both().max_height(210.).show(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&review.preview).monospace())
                                    .extend()
                                    .selectable(true),
                            );
                        });
                    });
                }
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
            Stage::Finished(Ok(report)) => {
                ui.add(egui::Label::new(report.as_str()).selectable(true).wrap());
                if action(ui, Icon::Copy, "Copiar relatório", Kind::Plain).clicked() {
                    ui.ctx().copy_text(report.clone());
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
        let pick = action(ui, Icon::FolderOpen, "Escolher", Kind::Plain).clicked();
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
            selection: SelectionForm::default(),
            session: None,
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

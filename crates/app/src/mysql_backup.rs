use super::{backup_layout, choose_path};
use crate::model::{App, Connection, Dialog, Id, Transaction};
use database::{SessionContext, TlsMode};
use dbear_mysql::backup::{Dump, Job, Operation, Scope};
use egui::{Align, Layout, RichText, Ui};
use std::{
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use theme::{Icon, bold};
use ui::{Kind, action, palette};

#[path = "mysql_tools.rs"]
mod tools;

enum Stage {
    Options,
    Confirm,
    Running {
        job: Job,
        started: Instant,
        stopping: bool,
    },
    Finished(Result<String, String>),
}

enum Preparation {
    Discover,
    Selected(PathBuf),
    Download,
}

enum Status {
    Progress(f32),
    Detected(PathBuf),
    Done(Result<PathBuf, String>),
}

pub(crate) struct MysqlBackupDialog {
    id: Id,
    session: SessionContext,
    restore: bool,
    dump: Dump,
    subset: bool,
    tables: String,
    file: Option<PathBuf>,
    bin: Option<PathBuf>,
    detected: bool,
    preparing: Option<mpsc::Receiver<Status>>,
    progress: Option<f32>,
    stage: Stage,
    trusted: bool,
    error: Option<String>,
}

impl App {
    pub(crate) fn show_mysql_backup(&mut self, ctx: &egui::Context) {
        let Some(Dialog::MysqlBackup(form)) = &mut self.dialog else {
            return;
        };
        let Some(conn) = self.connections.iter_mut().find(|c| c.id == form.id) else {
            self.dialog = None;
            return;
        };
        if let Stage::Running { job, .. } = &form.stage {
            ctx.request_repaint_after(Duration::from_millis(150));
            if let Some(result) = job.poll() {
                self.ledger.add(
                    &form.session,
                    if form.restore {
                        settings::OperationKind::Restore
                    } else {
                        settings::OperationKind::Backup
                    },
                    result.is_ok(),
                );
                // Even a failed import may have published DDL.
                if form.restore
                    && let Some(live) = &mut conn.live
                    && form.session.same_session(&live.info.context)
                {
                    self.notice = live.refresh().err();
                }
                form.stage = Stage::Finished(result);
            }
        }
        if form.show(ctx, conn) {
            self.dialog = None;
        }
    }
}

impl MysqlBackupDialog {
    pub(super) fn new(id: Id, restore: bool, session: SessionContext, ctx: &egui::Context) -> Self {
        let mut form = Self {
            id,
            restore,
            session,
            dump: Dump::default(),
            subset: false,
            tables: String::new(),
            file: None,
            bin: None,
            detected: false,
            preparing: None,
            progress: None,
            stage: Stage::Options,
            trusted: false,
            error: None,
        };
        form.prepare(ctx, Preparation::Discover);
        form
    }

    fn operation(&self) -> Operation {
        if self.restore {
            Operation::Restore
        } else {
            Operation::Dump(self.dump)
        }
    }

    pub(crate) fn running(&self) -> bool {
        matches!(self.stage, Stage::Running { .. })
    }

    fn prepare(&mut self, ctx: &egui::Context, source: Preparation) {
        self.bin = None;
        self.detected = false;
        self.error = None;
        self.progress = None;
        let op = self.operation();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.preparing = Some(rx);
        if let Err(e) = std::thread::Builder::new()
            .name("dbear-mysql-tools".into())
            .spawn(move || {
                let result = match source {
                    Preparation::Discover => match tools::cached() {
                        Some(result) => result,
                        None => match discover(op) {
                            Ok(path) => {
                                let _ = tx.send(Status::Detected(path));
                                ctx.request_repaint();
                                return;
                            }
                            Err(e) => Err(e),
                        },
                    },
                    Preparation::Selected(bin) => op.validate_bin(&bin).map(|_| bin),
                    Preparation::Download => tools::install(|p| {
                        ctx.request_repaint();
                        tx.send(Status::Progress(p)).is_ok()
                    }),
                };
                let _ = tx.send(Status::Done(result));
                ctx.request_repaint();
            })
        {
            self.preparing = None;
            self.error = Some(format!("Falha ao preparar os utilitários. {e}"));
        }
    }

    fn poll_tools(&mut self) {
        while let Some(rx) = &self.preparing {
            let result = match rx.try_recv() {
                Ok(Status::Done(result)) => result,
                Ok(Status::Detected(path)) => {
                    self.detected = true;
                    Ok(path)
                }
                Ok(Status::Progress(p)) => {
                    self.progress = Some(p);
                    continue;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(_) => Err("A preparação dos utilitários foi interrompida.".to_owned()),
            };
            self.preparing = None;
            self.progress = None;
            match result {
                Ok(bin) => self.bin = Some(bin),
                Err(e) => self.error = Some(e),
            }
        }
    }

    fn start(&mut self, conn: &Connection) -> Result<(), String> {
        if !matches!(self.stage, Stage::Confirm) || self.restore && !self.trusted {
            return Err("Revise o arquivo e o destino antes de continuar.".into());
        }
        let live = conn.live.as_ref().ok_or("A conexão foi encerrada.")?;
        if !self.session.same_session(&live.info.context)
            || conn.profile.database != self.session.database
        {
            return Err("A conexão mudou. Abra o assistente novamente.".into());
        }
        if live.busy()
            || self.restore
                && (conn.profile.read_only || live.activity.transaction != Transaction::Idle)
        {
            return Err("Confira se há transação ou operação em andamento e se o perfil permite restauração.".into());
        }
        let tables = if self.subset {
            let names: Vec<_> = self
                .tables
                .lines()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            if names.is_empty() {
                return Err("Informe os nomes das tabelas ou views.".into());
            }
            names
        } else {
            Vec::new()
        };
        let job = Job::start(
            conn.worker_profile(),
            conn.password_source()?,
            self.bin.clone().ok_or("Selecione os utilitários MySQL.")?,
            self.file.clone().ok_or("Selecione o arquivo SQL.")?,
            self.operation(),
            tables,
        )?;
        self.stage = Stage::Running {
            job,
            started: Instant::now(),
            stopping: false,
        };
        Ok(())
    }

    fn options(&mut self, ui: &mut Ui) {
        let label = if self.restore {
            "Arquivo de origem"
        } else {
            "Arquivo de destino"
        };
        if choose_path(ui, label, self.file.as_deref(), "Backup MySQL (.sql)") {
            let picker = rfd::FileDialog::new().add_filter("Backup MySQL", &["sql"]);
            let selected = if self.restore {
                picker.pick_file()
            } else {
                let db = self
                    .session
                    .database
                    .replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
                picker.set_file_name(format!("{db}.sql")).save_file()
            };
            if let Some(file) = selected {
                self.file = Some(file);
            }
        }
        ui.separator();
        let label = format!("Pasta bin · {}", self.operation().tool());
        if choose_path(
            ui,
            &label,
            self.bin.as_deref(),
            "Selecione a pasta bin do MySQL",
        ) && let Some(bin) = rfd::FileDialog::new()
            .set_title("Pasta bin do MySQL")
            .pick_folder()
        {
            self.prepare(ui.ctx(), Preparation::Selected(bin));
        }
        if let Some(progress) = self.progress {
            ui.add(egui::ProgressBar::new(progress).text(if progress < 1. {
                format!("Baixando MySQL · {:.0}%", progress * 100.)
            } else {
                "Validando e extraindo os utilitários…".into()
            }));
        } else if self.preparing.is_some() {
            ui.weak("Localizando utilitários…");
        } else if self.bin.is_none() || self.detected {
            if self.detected {
                ui.weak("Cliente detectado. Confira se a pasta é confiável. A versão será verificada antes do uso, sem enviar a senha.");
                if action(ui, Icon::Check, "Verificar versão", Kind::Plain).clicked()
                    && let Some(bin) = self.bin.clone()
                {
                    self.prepare(ui.ctx(), Preparation::Selected(bin));
                }
            }
            if let Some(label) = tools::label()
                && action(ui, Icon::Download, &label, Kind::Plain).clicked()
            {
                self.prepare(ui.ctx(), Preparation::Download);
            }
            ui.hyperlink_to(
                "Download oficial do MySQL Community Server",
                "https://dev.mysql.com/downloads/mysql/8.4.html",
            );
            #[cfg(target_os = "macos")]
            ui.weak("O pacote oficial requer macOS 14 ou superior. Para versões anteriores, selecione uma instalação compatível.");
            #[cfg(target_os = "linux")]
            ui.weak("O pacote requer glibc 2.28 ou superior. Para restaurar, instale também libncurses6 e libtinfo6.");
            ui.weak("Use os clientes oficiais MySQL 8.4 ou superior. Para uma instalação local, selecione a pasta bin de confiança.");
        } else {
            ui.weak("Cliente MySQL 8.4 ou superior verificado.");
        }
        if !self.restore {
            ui.separator();
            backup_layout::section(ui, "Conteúdo do banco");
            ui.horizontal_wrapped(|ui| {
                ui.radio_value(&mut self.dump.scope, Scope::All, "Estrutura e dados");
                ui.radio_value(&mut self.dump.scope, Scope::Schema, "Somente estrutura");
                ui.radio_value(&mut self.dump.scope, Scope::Data, "Somente dados");
            });
            if self.dump.scope != Scope::Data {
                ui.horizontal_wrapped(|ui| {
                    ui.checkbox(&mut self.dump.triggers, "Triggers");
                    if !self.subset {
                        ui.checkbox(&mut self.dump.routines, "Procedures e functions");
                        ui.checkbox(&mut self.dump.events, "Events");
                    }
                });
            }
            ui.checkbox(&mut self.subset, "Selecionar tabelas e views");
            if self.subset {
                ui.add(
                    egui::TextEdit::multiline(&mut self.tables)
                        .hint_text("Um nome exato por linha, sem aspas ou schema")
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.colored_label(
                    palette(ui).warning,
                    "A seleção exclui rotinas, events e dependências externas.",
                );
            }
            ui.weak("O backup usa outra conexão. Evite DDL durante a leitura. A consistência transacional se aplica às tabelas InnoDB.");
        }
    }

    fn summary(&mut self, ui: &mut Ui) {
        if let Some(path) = &self.file {
            ui.label(path.display().to_string());
        }
        if let Some(bin) = &self.bin {
            ui.weak(self.operation().executable(bin).display().to_string());
        }
        let p = palette(ui);
        ui.separator();
        match &self.stage {
            Stage::Confirm if self.restore => {
                ui.colored_label(p.danger, "O SQL pode excluir dados, substituir objetos e alterar outros bancos permitidos ao usuário. Em caso de erro ou cancelamento, a restauração pode ficar parcial.");
                ui.checkbox(
                    &mut self.trusted,
                    "Revisei o destino e confio na origem deste arquivo SQL.",
                );
            }
            Stage::Confirm => {
                let label = match self.dump.scope {
                    Scope::All => "Estrutura e dados",
                    Scope::Schema => "Somente estrutura",
                    Scope::Data => "Somente dados",
                };
                ui.label(label);
                if self.subset {
                    ui.label(format!("Tabelas e views selecionadas\n{}", self.tables));
                }
                if self.dump.scope != Scope::Data {
                    for (include, what) in [
                        (self.dump.routines && !self.subset, "Procedures e functions"),
                        (self.dump.triggers, "Triggers"),
                        (self.dump.events && !self.subset, "Events"),
                    ] {
                        ui.weak(format!(
                            "{} · {what}",
                            if include { "Incluir" } else { "Omitir" }
                        ));
                    }
                }
                ui.weak("O arquivo SQL não inclui contas globais nem definições de tablespaces.");
                ui.colored_label(
                    p.warning,
                    "Se o arquivo já existir, será substituído após a geração do backup.",
                );
            }
            Stage::Running {
                started, stopping, ..
            } => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!(
                        "{} · {} s",
                        if *stopping {
                            "Cancelando"
                        } else {
                            "Executando"
                        },
                        started.elapsed().as_secs()
                    ));
                });
            }
            Stage::Finished(Ok(detail)) => {
                ui.label(detail);
            }
            Stage::Finished(Err(e)) => {
                ui.colored_label(p.danger, e);
                if self.restore {
                    ui.colored_label(p.warning, "Pode haver alterações parciais. Confira o destino antes de tentar novamente.");
                }
            }
            Stage::Options => {}
        }
    }

    fn show(&mut self, ctx: &egui::Context, conn: &Connection) -> bool {
        self.poll_tools();
        let (title, icon) = if self.restore {
            ("Restaurar backup", Icon::ArchiveRestore)
        } else {
            ("Gerar backup", Icon::DatabaseBackup)
        };
        let mut close = false;
        let modal = ui::dialog(ctx, egui::Id::unique("mysql-backup"), 690., |ui| {
            theme::color_profile(ui, conn.profile.accent);
            let p = palette(ui);
            close = backup_layout::title(ui, title, icon, !self.running());
            backup_layout::body(ui, ui::dialog_body_height(ctx), |ui| {
                let tls = match conn.profile.tls {
                    TlsMode::VerifyFull => "TLS verificado",
                    TlsMode::Require => "TLS sem verificação",
                    TlsMode::Disable => "Sem TLS",
                };
                let side = if self.restore { "Destino" } else { "Origem" };
                ui.label(
                    RichText::new(format!("{side} · MySQL · {}", self.session.database))
                        .font(bold(15.))
                        .color(p.accent),
                );
                ui.weak(format!(
                    "{}@{}:{} · {tls}",
                    conn.profile.user, self.session.host, self.session.port
                ));
                if conn.profile.production {
                    ui.colored_label(p.danger, "Produção · confira o servidor e o banco.");
                }
                ui.separator();
                if matches!(self.stage, Stage::Options) {
                    self.options(ui)
                } else {
                    self.summary(ui)
                }
                if let Some(e) = &self.error {
                    ui.colored_label(p.danger, e);
                }
            });
            ui.separator();
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                match &mut self.stage {
                    Stage::Running { job, stopping, .. } => {
                        if !*stopping
                            && action(ui, Icon::Square, "Cancelar operação", Kind::Plain).clicked()
                        {
                            job.cancel();
                            *stopping = true;
                        }
                    }
                    Stage::Finished(result) => {
                        close |= action(ui, Icon::Check, "Fechar", Kind::Primary).clicked();
                        if result.is_err()
                            && action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked()
                        {
                            self.stage = Stage::Options;
                        }
                    }
                    Stage::Options | Stage::Confirm => {
                        let confirm = matches!(self.stage, Stage::Confirm);
                        let kind = if confirm && self.restore {
                            Kind::Danger
                        } else {
                            Kind::Primary
                        };
                        let ready = (!self.subset || !self.tables.trim().is_empty())
                            && self.bin.is_some()
                            && self.file.is_some()
                            && (!confirm || !self.restore || self.trusted);
                        if ui
                            .add_enabled_ui(ready, |ui| {
                                action(ui, icon, if confirm { title } else { "Revisar" }, kind)
                                    .clicked()
                            })
                            .inner
                        {
                            self.error = None;
                            if confirm {
                                if let Err(e) = self.start(conn) {
                                    self.error = Some(e);
                                }
                            } else {
                                self.trusted = false;
                                self.stage = Stage::Confirm;
                            }
                        }
                        if confirm {
                            if action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked() {
                                self.stage = Stage::Options;
                                self.error = None;
                            }
                        } else {
                            close |= action(ui, Icon::X, "Cancelar", Kind::Plain).clicked();
                        }
                    }
                }
            });
        });
        !self.running() && (close || modal.should_close())
    }
}

fn discover(op: Operation) -> Result<PathBuf, String> {
    let mut bins = Vec::new();
    #[cfg(windows)]
    if let Some(dir) = std::env::var_os("ProgramFiles") {
        let root = PathBuf::from(dir).join("MySQL");
        if let Ok(entries) = std::fs::read_dir(root) {
            bins.extend(entries.flatten().map(|entry| entry.path().join("bin")));
        }
    }
    #[cfg(unix)]
    bins.extend(
        [
            "/usr/local/mysql/bin",
            "/opt/homebrew/opt/mysql-client/bin",
            "/opt/homebrew/opt/mysql-client@8.4/bin",
            "/usr/local/opt/mysql-client/bin",
            "/usr/local/opt/mysql-client@8.4/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
        ]
        .map(PathBuf::from),
    );
    if let Some(path) = std::env::var_os("PATH") {
        bins.extend(std::env::split_paths(&path));
    }
    bins.into_iter()
        .find(|dir| op.check_file(dir).is_ok())
        .ok_or_else(|| {
            format!(
                "{} não foi localizado. Escolha uma pasta confiável ou baixe os utilitários.",
                op.tool()
            )
        })
}

#[cfg(test)]
#[test]
fn mysql_backup_uses_explorer_session_and_requires_trust_before_restore() {
    use crate::provider::Session;
    use database::{Catalog, Engine, Profile, WorkspaceContext};
    let ctx = egui::Context::default();
    let profile = Profile {
        engine: Engine::MySql,
        database: "loja".into(),
        port: 3306,
        host: "localhost".into(),
        ..Default::default()
    };
    let mut app = App::new(
        &ctx,
        Ok(settings::Settings {
            profiles: vec![Profile::default(), profile.clone()],
            ..Default::default()
        }),
    );
    app.new_tab(None, String::new(), Some(0));
    app.connections[1].connecting = Some(Session::with_catalog(Catalog {
        engine: Engine::MySql,
        default_schema: "loja".into(),
        ..Default::default()
    }));
    app.poll();
    let context =
        WorkspaceContext::from_login(&profile, "loja".into(), "user@%".into(), "loja".into());
    app.connections[1].live.as_mut().unwrap().info.context = context.clone().into();
    for restore in [false, true] {
        app.open_backup(1, restore);
        let Some(Dialog::MysqlBackup(form)) = &mut app.dialog else {
            panic!("esperava assistente MySQL")
        };
        assert_eq!(form.session.database, "loja");
        assert!(!form.running());
        assert_eq!(form.restore, restore);
        for width in [540., 1000.] {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 590.),
                    )),
                    ..Default::default()
                },
                |_| app.show_mysql_backup(&ctx),
            )
            .drop_without_applying_deltas();
        }
        let Some(Dialog::MysqlBackup(mut form)) = app.dialog.take() else {
            panic!()
        };
        form.stage = Stage::Confirm;
        if restore {
            assert!(
                form.start(&app.connections[1])
                    .unwrap_err()
                    .contains("Revise")
            );
            form.trusted = true;
        }
        app.connections[1].live.as_mut().unwrap().info.context = context.clone().into();
        assert!(
            form.start(&app.connections[1])
                .unwrap_err()
                .contains("mudou")
        );
    }
    app.connections[1].profile.read_only = true;
    app.open_backup(1, true);
    assert!(app.dialog.is_none());
    assert!(
        app.notice
            .as_deref()
            .is_some_and(|msg| msg.contains("consulta"))
    );
}

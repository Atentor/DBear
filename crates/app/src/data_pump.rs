use crate::model::{App, Connection, Dialog, Id};
use dbear_oracle::pump::{Job, Request, Status};
use egui::{RichText, ScrollArea};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use theme::{Icon, bold};
use ui::{Kind, action, palette};

enum Stage {
    Options,
    Confirm,
    Running {
        job: Job,
        started: Instant,
        name: String,
        progress: u8,
        stopping: bool,
    },
    Finished(Result<String, String>),
}

pub(crate) struct DataPumpDialog {
    id: Id,
    request: Request,
    stage: Stage,
    error: Option<String>,
}

impl App {
    pub(crate) fn show_pump(&mut self, ctx: &egui::Context) {
        let Some(Dialog::DataPump(form)) = &mut self.dialog else {
            return;
        };
        let Some(conn) = self.connections.iter_mut().find(|c| c.id == form.id) else {
            self.dialog = None;
            return;
        };
        if let Stage::Running {
            job,
            name,
            progress,
            ..
        } = &mut form.stage
        {
            match job.poll() {
                Some(Status::Running {
                    job,
                    progress: value,
                }) => {
                    *name = job;
                    *progress = value;
                }
                Some(Status::Finished(result)) => {
                    // Even a stopped import may have created objects.
                    if form.request.import
                        && let Some(live) = &mut conn.live
                    {
                        self.notice = live.refresh().err();
                    }
                    form.stage = Stage::Finished(result);
                }
                None => (),
            }
            ctx.request_repaint_after(Duration::from_millis(180));
        }
        if form.show(ctx, conn) {
            self.dialog = None;
        }
    }
}

impl DataPumpDialog {
    pub(super) fn new(id: Id, import: bool) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Self {
            id,
            stage: Stage::Options,
            error: None,
            request: Request {
                import,
                directory: "DATA_PUMP_DIR".into(),
                file: if import {
                    String::new()
                } else {
                    format!("dbear_{stamp}.dmp")
                },
            },
        }
    }

    pub(crate) fn running(&self) -> bool {
        matches!(self.stage, Stage::Running { .. })
    }

    fn start(&mut self, conn: &Connection) -> Result<(), String> {
        let job = Job::start_with_password(
            conn.profile.clone(),
            conn.password_source()?,
            self.request.clone(),
        )?;
        self.stage = Stage::Running {
            job,
            started: Instant::now(),
            name: String::new(),
            progress: 0,
            stopping: false,
        };
        Ok(())
    }

    fn show(&mut self, ctx: &egui::Context, conn: &Connection) -> bool {
        let mut close = false;
        let restore = self.request.import;
        let verb = if restore { "Importar" } else { "Exportar" };
        let icon = if restore {
            Icon::ArchiveRestore
        } else {
            Icon::Database
        };
        let modal = ui::dialog(ctx, egui::Id::unique("oracle-pump"), 535., |ui| {
            let p = palette(ui);
            ui.label(RichText::new(format!("{verb} esquema · Oracle Data Pump")).font(bold(19.)));
            ui.separator();
            ScrollArea::vertical().max_height(ui::dialog_body_height(ctx)).show(ui,|ui|{
                ui.label(RichText::new(format!("{}  ·  {}@{}:{}/{}",conn.profile.name,conn.profile.user,conn.profile.host,conn.profile.port,conn.profile.database)).font(bold(14.)).color(p.accent));
                ui.label("O arquivo e o log ficam no servidor Oracle. O diretório é um objeto DIRECTORY com permissão de leitura e gravação.");
                ui.add_space(6.);
                if matches!(self.stage,Stage::Options) {
                    ui.label("Diretório Oracle");
                    ui.add(egui::TextEdit::singleline(&mut self.request.directory).desired_width(f32::INFINITY));
                    ui.label("Arquivo do esquema (.dmp)");
                    ui.add(egui::TextEdit::singleline(&mut self.request.file).hint_text("exemplo.dmp").desired_width(f32::INFINITY));
                } else {
                    ui.label(RichText::new(format!("{} / {}",self.request.directory, self.request.file)).monospace());
                }
                ui.add_space(6.);
                match &self.stage {
                    Stage::Running {name,started,progress,stopping,..} => {
                        ui.add(egui::ProgressBar::new(*progress as f32/100.).show_percentage().animate(true));
                        let state=if *stopping {"Solicitando interrupção"} else if name.is_empty() {"Preparando"} else {name};
                        ui.label(format!("{state}  ·  {} s",started.elapsed().as_secs()));
                    }
                    Stage::Finished(Ok(ok)) => { ui.colored_label(p.accent,ok); }
                    Stage::Finished(Err(error)) => { ui.colored_label(p.danger,error); }
                    _ => {
                        if restore {
                            ui.colored_label(p.warning,"Importe somente arquivos confiáveis. A importação pode executar código e criar objetos no esquema do usuário conectado. Tabelas existentes são ignoradas. Uma falha ou interrupção pode deixar alterações parciais.");
                        } else {
                            ui.label("O DBear exporta os objetos e dados confirmados do usuário conectado. Arquivos .dmp existentes não serão substituídos.");
                        }
                        if let Some(error)=&self.error {ui.colored_label(p.danger,error);}
                    }
                }
            });
            ui.separator();
            ui.horizontal(|ui| match &mut self.stage {
                Stage::Running { job, stopping, .. } => {
                    if !*stopping
                        && action(ui, Icon::Square, "Interromper trabalho", Kind::Outline).clicked()
                    {
                        job.cancel();
                        *stopping = true;
                    }
                }
                Stage::Finished(_) => {
                    close = action(ui, Icon::Check, "Fechar", Kind::Primary).clicked();
                }
                Stage::Options | Stage::Confirm => {
                    let confirm = matches!(self.stage, Stage::Confirm);
                    let kind = if restore && confirm {
                        Kind::Danger
                    } else {
                        Kind::Primary
                    };
                    if action(ui, icon, if confirm { verb } else { "Revisar" }, kind).clicked() {
                        self.error = None;
                        if confirm {
                            self.error = self.start(conn).err();
                        } else {
                            self.request.directory =
                                self.request.directory.trim().to_ascii_uppercase();
                            self.request.file = self.request.file.trim().to_owned();
                            if let Err(e) = self.request.validate() {
                                self.error = Some(e)
                            } else {
                                self.stage = Stage::Confirm;
                            }
                        }
                    }
                    if confirm && action(ui, Icon::ArrowLeft, "Voltar", Kind::Outline).clicked() {
                        self.stage = Stage::Options;
                        self.error = None;
                    }
                    close = action(ui, Icon::X, "Cancelar", Kind::Plain).clicked();
                }
            });
        });
        !self.running() && (close || modal.should_close())
    }
}

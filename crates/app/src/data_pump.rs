use crate::model::{App, Connection, Dialog, Id, Transaction};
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
    tables: String,
    session: database::SessionContext,
    monitor: bool,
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
                    self.ledger.add(
                        &form.session,
                        if form.monitor {
                            settings::OperationKind::PumpMonitor
                        } else if form.request.import {
                            settings::OperationKind::PumpImport
                        } else {
                            settings::OperationKind::PumpExport
                        },
                        result.is_ok(),
                    );
                    // Even a stopped import may have created objects.
                    if (form.request.import || form.monitor)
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
    pub(super) fn new(id: Id, import: bool, session: database::SessionContext) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Self {
            id,
            tables: String::new(),
            monitor: false,
            stage: Stage::Options,
            error: None,
            request: Request {
                import,
                directory: "DATA_PUMP_DIR".into(),
                file: if import {
                    String::new()
                } else {
                    let tag: String = session
                        .schema
                        .chars()
                        .take(64)
                        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                        .collect();
                    format!("dbear_{tag}_{stamp}.dmp")
                },
                ..Default::default()
            },
            session,
        }
    }

    pub(crate) fn running(&self) -> bool {
        matches!(self.stage, Stage::Running { .. })
    }

    fn start(&mut self, conn: &Connection) -> Result<(), String> {
        if conn.profile.read_only && self.request.import {
            return Err(crate::model::admin::READ_ONLY.into());
        }
        let live = conn.live.as_ref().ok_or("Conexão encerrada.")?;
        if !self.session.same_session(&live.info.context) {
            return Err("A sessão mudou. Revise a operação no workspace de destino.".into());
        }
        if !self.monitor
            && (live.busy()
                || self.request.import && live.activity.transaction != Transaction::Idle)
        {
            return Err("Resolva a transação e aguarde a liberação da sessão.".into());
        }
        let job = Job::start_with_password(
            conn.worker_profile(),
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
        let verb = if self.monitor {
            "Acompanhar"
        } else if restore {
            "Importar"
        } else {
            "Exportar"
        };
        let icon = if restore {
            Icon::ArchiveRestore
        } else {
            Icon::Database
        };
        let modal = ui::dialog(ctx, egui::Id::unique("oracle-pump"), 535., |ui| {
            theme::color_profile(ui, conn.profile.accent);
            let p = palette(ui);
            ui.label(RichText::new("Oracle Data Pump · Schema e tabelas").font(bold(19.)));
            ui.separator();
            ScrollArea::vertical().max_height(ui::dialog_body_height(ctx)).show(ui,|ui|{
                ui.label(RichText::new(format!("{} · {}",conn.profile.name,conn.context_label())).font(bold(14.)).color(p.accent));
                ui.label(format!("{}:{} · Contêiner {}",self.session.host,self.session.port,self.session.container.as_deref().unwrap_or("indisponível")));
                if conn.profile.production {ui.colored_label(p.danger,"Produção · confira o login, o serviço e o proprietário.");}
                ui.label("O arquivo e o log ficam no servidor Oracle. O diretório é um objeto DIRECTORY com permissão de leitura e gravação.");
                ui.add_space(6.);
                if matches!(self.stage,Stage::Options) {
                    ui.checkbox(&mut self.monitor,"Acompanhar um trabalho DBear após reconectar");
                    if self.monitor {
                    ui.label("Trabalho do usuário conectado");
                    ui.add(egui::TextEdit::singleline(&mut self.request.monitor).hint_text("DBEAR_…").desired_width(f32::INFINITY));
                    } else {
                    ui.label("Diretório Oracle");
                    ui.add(egui::TextEdit::singleline(&mut self.request.directory).desired_width(f32::INFINITY));
                    ui.label("Arquivo do esquema (.dmp)");
                    ui.add(egui::TextEdit::singleline(&mut self.request.file).hint_text("exemplo.dmp").desired_width(f32::INFINITY));
                    ui.label("Tabelas específicas · deixe vazio para todo o schema");
                    ui.add(egui::TextEdit::multiline(&mut self.tables).desired_rows(2).hint_text("Um nome por linha, exato, sem aspas").desired_width(f32::INFINITY));
                    if restore {
                        ui.collapsing("Remapear schema ou tablespace",|ui|{
                            ui.label(format!("Schema de origem · o destino é sempre {}",self.session.schema));
                            ui.add(egui::TextEdit::singleline(&mut self.request.source_schema).hint_text(&self.session.schema).desired_width(f32::INFINITY));
                            ui.horizontal(|ui|{
                                ui.add(egui::TextEdit::singleline(&mut self.request.source_tablespace).hint_text("Tablespace de origem").desired_width(180.));
                                ui.add(egui::TextEdit::singleline(&mut self.request.target_tablespace).hint_text("Tablespace de destino").desired_width(180.));
                            });
                        });
                    }
                    }
                } else if self.monitor {
                    ui.label(format!("Trabalho {}",self.request.monitor));
                } else {
                    ui.label(RichText::new(format!("{} / {}",self.request.directory, self.request.file)).monospace());
                    ui.label(if self.request.tables.is_empty() {"Schema inteiro".into()} else {format!("Tabelas · {}",self.request.tables.join(", "))});
                    if !self.request.source_schema.is_empty() {ui.colored_label(p.warning,format!("Schema {} → {}",self.request.source_schema,self.session.schema));}
                    if !self.request.source_tablespace.is_empty(){ui.colored_label(p.warning,format!("Tablespace {} → {}",self.request.source_tablespace,self.request.target_tablespace));}
                }
                ui.add_space(6.);
                match &self.stage {
                    Stage::Running {name,started,progress,stopping,..} => {
                        ui.add(egui::ProgressBar::new(*progress as f32/100.).show_percentage());
                        let state=if *stopping {"Solicitando interrupção"} else if name.is_empty() {"Preparando"} else {name};
                        ui.label(format!("{state}  ·  {} s",started.elapsed().as_secs()));
                    }
                    Stage::Finished(Ok(ok)) => { ui.add(egui::Label::new(ok.as_str()).selectable(true).wrap()); }
                    Stage::Finished(Err(error)) => { ui.colored_label(p.danger,error); }
                    _ => {
                        if self.monitor {
                            ui.label("Acompanha o trabalho em andamento. Sair do monitor mantém o processamento no servidor.");
                        } else if restore {
                            ui.colored_label(p.warning,"Importe somente arquivos confiáveis. A importação pode executar código e criar objetos no schema do workspace. Tabelas existentes são ignoradas. Uma falha ou interrupção pode deixar alterações parciais.");
                        } else {
                            ui.label("O DBear exporta os objetos e dados confirmados do schema do workspace. Arquivos .dmp existentes não serão substituídos.");
                        }
                        if let Some(error)=&self.error {ui.colored_label(p.danger,error);}
                    }
                }
            });
            ui.separator();
            ui.horizontal(|ui| match &mut self.stage {
                Stage::Running { job, stopping, .. } => {
                    if !*stopping
                        && action(
                            ui,
                            Icon::Square,
                            if self.monitor {
                                "Sair do monitor"
                            } else {
                                "Interromper trabalho"
                            },
                            Kind::Plain,
                        )
                        .clicked()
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
                    let kind = if restore && confirm && !self.monitor {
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
                            if !self.monitor {
                                self.request.monitor.clear();
                            }
                            self.request.monitor = self.request.monitor.trim().to_ascii_uppercase();
                            self.request.tables = self
                                .tables
                                .lines()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .collect();
                            if self.monitor && self.request.monitor.is_empty() {
                                self.error = Some("Informe o nome do trabalho.".into());
                            } else if let Err(e) = self.request.validate() {
                                self.error = Some(e)
                            } else {
                                self.stage = Stage::Confirm;
                            }
                        }
                    }
                    if confirm && action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked() {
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

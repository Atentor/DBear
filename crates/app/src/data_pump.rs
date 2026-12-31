use super::backup_layout;
use crate::model::{App, Connection, Dialog, Id, Transaction};
use dbear_oracle::pump::{Job, Request, Status};
use egui::{Align, Frame, Layout, RichText, ScrollArea, Ui};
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

    fn file_fields(&mut self, ui: &mut Ui) {
        backup_layout::section(ui, "Arquivo no servidor");
        field(
            ui,
            "Diretório Oracle",
            "DATA_PUMP_DIR",
            &mut self.request.directory,
        );
        field(ui, "Arquivo (.dmp)", "exemplo.dmp", &mut self.request.file);
        ui.colored_label(
            palette(ui).muted,
            "Arquivo e log ficam no servidor. Use um DIRECTORY com permissão de leitura e gravação.",
        );
    }

    fn scope_fields(&mut self, ui: &mut Ui) {
        backup_layout::section(ui, "Escopo da operação");
        ui.label("Tabelas específicas");
        ui.add(
            egui::TextEdit::multiline(&mut self.tables)
                .desired_rows(2)
                .hint_text("Um nome exato por linha, sem aspas")
                .desired_width(f32::INFINITY),
        );
        ui.colored_label(palette(ui).muted, "Deixe vazio para incluir todo o schema.");
        if self.request.import {
            ui.collapsing("Remapear schema ou tablespace", |ui| {
                field(
                    ui,
                    "Schema de origem",
                    &self.session.schema,
                    &mut self.request.source_schema,
                );
                ui.colored_label(
                    palette(ui).muted,
                    format!("Schema de destino · {}", self.session.schema),
                );
                if ui.available_width() >= 320. {
                    ui.columns_const(|[source, target]| {
                        field(
                            source,
                            "Tablespace de origem",
                            "",
                            &mut self.request.source_tablespace,
                        );
                        field(
                            target,
                            "Tablespace de destino",
                            "",
                            &mut self.request.target_tablespace,
                        );
                    });
                } else {
                    field(
                        ui,
                        "Tablespace de origem",
                        "",
                        &mut self.request.source_tablespace,
                    );
                    field(
                        ui,
                        "Tablespace de destino",
                        "",
                        &mut self.request.target_tablespace,
                    );
                }
            });
        }
    }

    fn options(&mut self, ui: &mut Ui) {
        ui.checkbox(
            &mut self.monitor,
            "Acompanhar um trabalho DBear após reconectar",
        );
        if self.monitor {
            field(
                ui,
                "Trabalho do usuário conectado",
                "DBEAR_…",
                &mut self.request.monitor,
            );
            return;
        }
        if ui.available_width() >= backup_layout::COLUMNS_MIN_WIDTH {
            ui.columns_const(|[file, scope]| {
                file.vertical(|ui| self.file_fields(ui));
                scope.vertical(|ui| self.scope_fields(ui));
            });
        } else {
            self.file_fields(ui);
            ui.separator();
            self.scope_fields(ui);
        }
    }

    fn summary(&self, ui: &mut Ui) {
        let p = palette(ui);
        if self.monitor {
            backup_layout::section(ui, "Trabalho Data Pump");
            ui.label(RichText::new(&self.request.monitor).monospace());
            return;
        }
        backup_layout::section(ui, "Arquivo e escopo");
        ui.label(
            RichText::new(format!(
                "{} / {}",
                self.request.directory, self.request.file
            ))
            .monospace(),
        );
        ui.label(if self.request.tables.is_empty() {
            "Schema inteiro".into()
        } else {
            format!("Tabelas · {}", self.request.tables.join(", "))
        });
        if !self.request.source_schema.is_empty() {
            ui.colored_label(
                p.warning,
                format!(
                    "Schema {} → {}",
                    self.request.source_schema, self.session.schema
                ),
            );
        }
        if !self.request.source_tablespace.is_empty() {
            ui.colored_label(
                p.warning,
                format!(
                    "Tablespace {} → {}",
                    self.request.source_tablespace, self.request.target_tablespace
                ),
            );
        }
    }

    fn status(&self, ui: &mut Ui) {
        let p = palette(ui);
        match &self.stage {
            Stage::Running {
                name,
                started,
                progress,
                stopping,
                ..
            } => {
                ui.add(egui::ProgressBar::new(*progress as f32 / 100.).show_percentage());
                let state = if *stopping {
                    "Solicitando interrupção"
                } else if name.is_empty() {
                    "Preparando"
                } else {
                    name
                };
                ui.label(format!("{state}  ·  {} s", started.elapsed().as_secs()));
            }
            Stage::Finished(Ok(ok)) => {
                ui.add(egui::Label::new(ok.as_str()).selectable(true).wrap());
            }
            Stage::Finished(Err(error)) => {
                ui.colored_label(p.danger, error);
            }
            Stage::Options | Stage::Confirm => {
                if self.monitor {
                    ui.colored_label(
                        p.muted,
                        "Sair do monitor mantém o processamento no servidor.",
                    );
                } else if self.request.import {
                    ui.colored_label(p.warning, "Importe somente arquivos confiáveis. A importação pode executar código e criar objetos no schema do workspace. Tabelas existentes são ignoradas. Uma falha ou interrupção pode deixar alterações parciais.");
                } else {
                    ui.colored_label(p.muted, "A exportação inclui objetos e dados confirmados do schema. Arquivos .dmp existentes são preservados.");
                }
            }
        }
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
        let (title, icon) = if self.monitor {
            ("Acompanhar Oracle Data Pump", Icon::Clock)
        } else if restore {
            ("Importar com Oracle Data Pump", Icon::ArchiveRestore)
        } else {
            ("Exportar com Oracle Data Pump", Icon::DatabaseBackup)
        };
        let modal = ui::dialog(
            ctx,
            egui::Id::unique("oracle-pump"),
            backup_layout::WIDTH,
            |ui| {
                theme::color_profile(ui, conn.profile.accent);
                let p = palette(ui);
                close = backup_layout::title(ui, title, icon, !self.running());
                let context = Frame::new()
                    .fill(p.subtle)
                    .inner_margin(12)
                    .corner_radius(5)
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 4.;
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                conn.profile.name,
                                conn.context_label()
                            ))
                            .font(bold(14.))
                            .color(p.accent),
                        );
                        ui.colored_label(
                            p.muted,
                            format!(
                                "{}:{} · Contêiner {}",
                                self.session.host,
                                self.session.port,
                                self.session.container.as_deref().unwrap_or("indisponível")
                            ),
                        );
                        if conn.profile.production {
                            ui.colored_label(
                                p.danger,
                                "Produção · confira o login, o serviço e o proprietário.",
                            );
                        }
                    });
                let spacing = ui.spacing().item_spacing.y;
                let feedback_height = 64.;
                let mut body_height =
                    ui::dialog_body_height(ctx) - context.response.rect.height() - spacing;
                if self.error.is_some() {
                    body_height -= feedback_height + spacing;
                }
                let options = matches!(self.stage, Stage::Options);
                ui.push_id(options, |ui| {
                    backup_layout::body(ui, body_height, |ui| {
                        if options {
                            self.options(ui);
                        } else {
                            self.summary(ui);
                        }
                        self.status(ui);
                    });
                });
                if let Some(error) = &self.error {
                    ScrollArea::vertical()
                        .id_salt("oracle-pump-feedback")
                        .max_height(feedback_height)
                        .auto_shrink([false, true])
                        .show(ui, |ui| ui.colored_label(p.danger, error));
                }
                ui.separator();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    match &mut self.stage {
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
                            close |= action(ui, Icon::Check, "Fechar", Kind::Primary).clicked();
                        }
                        Stage::Options | Stage::Confirm => {
                            let confirm = matches!(self.stage, Stage::Confirm);
                            let kind = if restore && confirm && !self.monitor {
                                Kind::Danger
                            } else {
                                Kind::Primary
                            };
                            if action(ui, icon, if confirm { verb } else { "Revisar" }, kind)
                                .clicked()
                            {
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
                                    self.request.monitor =
                                        self.request.monitor.trim().to_ascii_uppercase();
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
                            if confirm
                                && action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked()
                            {
                                self.stage = Stage::Options;
                                self.error = None;
                            }
                            close |= action(ui, Icon::X, "Cancelar", Kind::Plain).clicked();
                        }
                    }
                });
            },
        );
        !self.running() && (close || modal.should_close())
    }
}

fn field(ui: &mut Ui, name: &str, hint: &str, value: &mut String) {
    let id = ui.scope_id().with(name);
    let label = ui.label(name);
    ui::dialog_text_field(ui, id, value, hint, false)
        .response
        .response
        .labelled_by(label.id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{Engine, Profile, WorkspaceContext};
    use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

    #[test]
    fn import_keeps_remapping_and_actions_accessible_in_a_small_window() {
        let ctx = egui::Context::default();
        let profile = Profile {
            name: "Oracle de teste".into(),
            engine: Engine::Oracle,
            port: Engine::Oracle.default_port(),
            database: "FREEPDB1".into(),
            user: "TESTE".into(),
            schema: "TESTE".into(),
            ..Default::default()
        };
        let context = WorkspaceContext::from_login(
            &profile,
            profile.database.clone(),
            profile.user.clone(),
            profile.schema.clone(),
        );
        let app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![profile],
                ..Default::default()
            }),
        );
        ctx.global_style_mut(|style| style.animation_time = 0.);
        let conn = &app.connections[0];
        let mut form = DataPumpDialog::new(conn.id, true, context.into());
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(800., 550.));
        let draw = |form: &mut DataPumpDialog, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    form.show(ui.ctx(), conn);
                },
            )
        };
        let visible = |frame: &egui::FullOutput, label: &str| {
            frame
                .shapes
                .iter()
                .find_map(|shape| {
                    let Shape::Text(text) = &shape.shape else {
                        return None;
                    };
                    let rect = Rect::from_min_size(text.pos, text.galley.size());
                    (text.galley.text() == label
                        && shape.clip_rect.intersect(screen).contains_rect(rect))
                    .then_some(rect.center())
                })
                .unwrap_or_else(|| panic!("Rótulo fora da área visível: {label}"))
        };
        draw(&mut form, vec![]).drop_without_applying_deltas();
        let frame = draw(&mut form, vec![]);
        let file = visible(&frame, "Arquivo no servidor");
        let scope = visible(&frame, "Escopo da operação");
        assert!(file.x < scope.x && (file.y - scope.y).abs() < 2.);
        let remap = visible(&frame, "Remapear schema ou tablespace");
        frame.drop_without_applying_deltas();

        let mut events = vec![Event::PointerMoved(remap)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos: remap,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        draw(&mut form, events).drop_without_applying_deltas();
        let frame = draw(&mut form, vec![]);
        assert!(visible(&frame, "Schema de origem").y < visible(&frame, "Revisar").y);
        frame.drop_without_applying_deltas();

        form.error = Some("Informe o arquivo .dmp.".into());
        let frame = draw(&mut form, vec![]);
        assert!(visible(&frame, "Informe o arquivo .dmp.").y < visible(&frame, "Cancelar").y);
        frame.drop_without_applying_deltas();
    }
}

use super::{App, Dialog, Id, Transaction, backup_layout};
use database::SessionContext;
use egui::TextEdit;
use theme::Icon;
use ui::{Kind, action, palette};

pub(crate) struct SqlServerBackup {
    id: Id,
    context: SessionContext,
    path: String,
    new_database: Option<String>,
    position: u32,
    compress: bool,
    verify_only: bool,
}

impl SqlServerBackup {
    pub(super) fn new(id: Id, context: SessionContext, restore: bool) -> Self {
        Self {
            id,
            context,
            path: String::new(),
            new_database: restore.then(String::new),
            position: 1,
            compress: false,
            verify_only: false,
        }
    }
}

impl App {
    pub(crate) fn show_sql_server_backup(&mut self, ctx: &egui::Context) {
        let Some(Dialog::SqlServerBackup(form)) = &mut self.dialog else {
            return;
        };
        let id = form.id;
        let restore = form.new_database.is_some();
        let (title, icon) = if restore {
            ("Restaurar backup", Icon::ArchiveRestore)
        } else {
            ("Gerar backup", Icon::DatabaseBackup)
        };
        let mut close = false;
        let mut review = None;
        let modal = ui::dialog(ctx, egui::Id::unique("sql-server-backup"), 660., |ui| {
            let p = palette(ui);
            close = backup_layout::title(ui, title, icon, true);
            backup_layout::body(ui, ui::dialog_body_height(ctx), |ui| {
                ui.label(format!(
                    "SQL Server · {} · {}",
                    form.context.host, form.context.database
                ));
                ui.separator();
                ui.label("Caminho do arquivo .bak no servidor");
                ui.add(
                    TextEdit::singleline(&mut form.path)
                        .desired_width(f32::INFINITY)
                        .hint_text(r"D:\Backups\loja.bak   ou   /var/opt/mssql/backup/loja.bak"),
                );
                ui.small("O serviço do SQL Server deve ter acesso a essa pasta.");
                if let Some(name) = &mut form.new_database {
                    ui.checkbox(
                        &mut form.verify_only,
                        "Apenas verificar o backup e listar os arquivos",
                    );
                    if !form.verify_only {
                        ui.label("Nome do novo banco");
                        ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY));
                    }
                    ui.horizontal(|ui| {
                        ui.label("Posição do backup no arquivo");
                        ui.add(egui::DragValue::new(&mut form.position).range(1..=65535));
                    });
                    if form.verify_only {
                        ui.small("O script mostra os conjuntos e os arquivos da posição escolhida e verifica a mídia. Nenhum banco será criado.");
                    } else {
                        ui.small("O script verifica o backup completo e cria os arquivos nas pastas padrão da instância. Bancos existentes são preservados.");
                    }
                    ui.colored_label(p.warning, "Restaure apenas arquivos de origem confiável.");
                } else {
                    ui.checkbox(&mut form.compress, "Comprimir backup")
                        .on_hover_text(
                            "Requer uma edição do SQL Server com suporte a COMPRESSION.",
                        );
                    ui.small("Backup completo com COPY_ONLY e CHECKSUM. Se o arquivo já existir, o novo backup será acrescentado ao final.");
                }
                ui.separator();
                ui.label(
                    "Confira o script no editor e execute o lote inteiro para iniciar a operação.",
                );
                use dbear_mssql::backup;
                let script = match form.new_database.as_deref() {
                    None => backup::backup(&form.context.database, &form.path, form.compress),
                    Some(_) if form.verify_only => backup::verify(&form.path, form.position),
                    Some(db) => {
                        backup::restore(&form.context.database, &form.path, db, form.position)
                    }
                };
                if let Err(e) = &script
                    && !form.path.is_empty()
                {
                    ui.colored_label(p.warning, e);
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled_ui(script.is_ok(), |ui| {
                            action(ui, icon, "Revisar SQL", Kind::Primary).clicked()
                        })
                        .inner
                    {
                        review = script.ok();
                    }
                    close |= action(ui, Icon::X, "Cancelar", Kind::Plain).clicked();
                });
            });
        });
        if let Some(script) = review {
            let origin = form.context.clone();
            let title = if form.verify_only {
                "Verificar backup"
            } else {
                title
            };
            self.dialog = None;
            if self.connection(Some(id)).is_none_or(|c| {
                c.profile.read_only
                    || c.live.as_ref().is_none_or(|live| {
                        !origin.same_session(&live.info.context)
                            || live.busy()
                            || live.activity.transaction != Transaction::Idle
                    })
            }) {
                self.notice = Some(
                    "Verifique a conexão, o modo de leitura e a transação antes de continuar."
                        .into(),
                );
                return;
            }
            self.new_tab(Some(title.into()), script, Some(id));
            self.tab_mut().unwrap().mark_generated();
        } else if close || modal.should_close() {
            self.dialog = None;
        }
    }
}

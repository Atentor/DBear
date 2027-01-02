//! Stage inserts locally in an existing, verified, editable grid. Database
//! writes still use the provider's bound grid batch and transaction handling.
mod input;
mod resume;
#[cfg(test)]
mod tests;
use super::*;
use data_grid::{ImportRows, TransferFormat};
use database::{GridTarget, SessionContext};
use egui::{ComboBox, RichText, ScrollArea, Ui};
use input::Batch;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use theme::{Icon, bold};
use ui::{Kind, action};

const ROWS: usize = 5000;

struct Loading {
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<Batch, String>>,
}
impl Drop for Loading {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Checked {
    rows: ImportRows,
    records: Vec<usize>,
    rejected: Vec<String>,
    reconciled: Option<resume::Report>,
    skip: bool,
}

impl Checked {
    fn can_stage(&self) -> bool {
        !self.rows.is_empty()
            && (self.skip || self.rejected.is_empty() && self.reconciled.is_none())
    }
}

pub struct Transfer {
    tab: Id,
    session: SessionContext,
    target: GridTarget,
    origin: Option<Id>,
    path: Option<PathBuf>,
    format: TransferFormat,
    header: bool,
    first: usize,
    count: usize,
    loading: Option<Loading>,
    primary: Vec<usize>,
    resume: bool,
    checking: Option<resume::Job>,
    batch: Option<Batch>,
    mapping: Vec<Option<usize>>,
    checked: Option<Checked>,
    error: Option<String>,
}

fn destination(app: &App) -> Option<(&Tab, &Connection, &Live, &GridTarget)> {
    let tab = app.tab()?;
    let conn = app.connection(tab.connection)?;
    let live = conn.live.as_ref()?;
    let Output::Finished(result) = &tab.output else {
        return None;
    };
    let target = result.grid.as_ref()?.as_ref().ok()?;
    if conn.profile.read_only
        || tab.running()
        || tab.grid.dirty()
        || tab.set != 0
        || result.pending_lobs.is_some()
        || result.sets.len() != 1
        || result.sets[0].columns.len() != target.columns.len()
        || target.schema != live.info.schema
        || target.columns.iter().all(|c| c.generated)
    {
        return None;
    }
    Some((tab, conn, live, target))
}

impl App {
    pub(crate) fn can_transfer(&self) -> bool {
        destination(self).is_some()
    }

    pub(crate) fn begin_transfer(&mut self) {
        let Some((tab, _, live, target)) = destination(self) else {
            self.notice =
                Some("Abra uma grade editável sem alterações pendentes no destino.".into());
            return;
        };
        let Output::Finished(result) = &tab.output else {
            return;
        };
        let primary = resume::primary(target, &result.sets[0]);
        self.dialog = Some(Dialog::Transfer(Box::new(Transfer {
            tab: tab.id,
            session: live.info.context.clone(),
            target: target.clone(),
            origin: None,
            path: None,
            format: TransferFormat::Csv,
            header: true,
            first: 1,
            count: 1000,
            loading: None,
            primary,
            resume: false,
            checking: None,
            batch: None,
            mapping: vec![],
            checked: None,
            error: None,
        })));
    }

    pub(crate) fn transfer_dialog(&mut self, ctx: &egui::Context) {
        let Some(Dialog::Transfer(mut form)) = self.dialog.take() else {
            return;
        };
        let Some((_, conn, _, _)) = destination(self).filter(|(tab, _, live, target)| {
            tab.id == form.tab
                && form.session.same_session(&live.info.context)
                && *target == &form.target
        }) else {
            self.notice =
                Some("A sessão ou a grade de destino mudou. Nenhuma linha foi importada.".into());
            return;
        };
        form.poll();
        let mut apply = false;
        let modal = ui::dialog(ctx, egui::Id::unique("data-transfer"), 630., |ui| {
            theme::color_profile(ui, conn.profile.accent);
            let p = ui::palette(ui);
            ui.label(RichText::new("Importar ou transferir para a grade").font(bold(19.)));
            ui.colored_label(
                if conn.profile.production {
                    p.danger
                } else {
                    p.accent
                },
                format!(
                    "{}{} · {} · {}",
                    if conn.profile.production {
                        "Produção · "
                    } else {
                        ""
                    },
                    conn.profile.name,
                    conn.context_label(),
                    form.target.table
                ),
            );
            ui.separator();
            ScrollArea::vertical()
                .max_height(ui::dialog_body_height(ctx))
                .show(ui, |ui| {
                    if let Some(job) = &form.checking {
                        ui.horizontal(|ui| {
                            ui::busy(ui);
                            ui.label(format!(
                                "Conferindo o destino · {} linhas lidas",
                                job.read()
                            ));
                        });
                        ctx.request_repaint_after(Duration::from_millis(180));
                    } else if form.loading.is_some() {
                        ui.horizontal(|ui| {
                            ui::busy(ui);
                            ui.label("Lendo o arquivo…");
                        });
                    } else if form.batch.is_some() {
                        form.mapping_ui(ui);
                    } else {
                        form.source_ui(ui, self);
                    }
                    if let Some(error) = &form.error {
                        ui.colored_label(p.danger, error);
                    }
                });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if form.loading.is_none() && form.checking.is_none() {
                    if let Some(checked) = &form.checked {
                        apply = ui
                            .add_enabled_ui(checked.can_stage(), |ui| {
                                action(ui, Icon::Check, "Adicionar à grade", Kind::Primary)
                                    .clicked()
                            })
                            .inner;
                    } else if form.batch.is_some() {
                        if action(ui, Icon::Check, "Validar o lote", Kind::Primary).clicked() {
                            form.error = form.validate_for(conn, ctx).err();
                        }
                    } else if action(ui, Icon::FileText, "Ler lote", Kind::Primary).clicked() {
                        form.error = form.load(self, ctx).err();
                    }
                    if form.batch.is_some()
                        && action(ui, Icon::ArrowLeft, "Voltar", Kind::Plain).clicked()
                    {
                        if form.checked.take().is_none() {
                            form.batch = None;
                        }
                        form.error = None;
                    }
                }
                if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                    ui.close();
                }
            });
        });
        if modal.should_close() {
            return;
        }
        if apply {
            let checked = form.checked.take().unwrap();
            let tab = self.tab_mut().unwrap();
            let Output::Finished(result) = &mut tab.output else {
                return;
            };
            match tab
                .grid
                .stage_import(&mut result.sets[0], &form.target, checked.rows)
            {
                Ok(()) => {
                    tab.collapsed = false;
                    if let Some(next) = form.batch.as_ref().and_then(|b| b.next) {
                        self.notice = Some(format!(
                            "Lote local. Após confirmar e conferir os dados, continue no registro {next}."
                        ));
                    }
                    return;
                }
                Err(e) => form.error = Some(e),
            }
        }
        self.dialog = Some(Dialog::Transfer(form));
    }
}

fn mapped_source(name: &str, source: &[String], target: &[database::GridColumn]) -> Option<usize> {
    if let Some(index) = source.iter().position(|n| n == name) {
        return Some(index);
    }
    // In a case-sensitive catalog, both Id and ID may exist. A folded
    // match is safe only when it is unique on both sides.
    if target
        .iter()
        .filter(|c| c.name.eq_ignore_ascii_case(name))
        .nth(1)
        .is_some()
    {
        return None;
    }
    let mut matches = source
        .iter()
        .enumerate()
        .filter(|(_, n)| n.eq_ignore_ascii_case(name));
    let index = matches.next()?.0;
    matches.next().is_none().then_some(index)
}

impl Transfer {
    fn source_ui(&mut self, ui: &mut Ui, app: &App) {
        let mut sources = vec![];
        for tab in &app.tabs {
            if tab.id == self.tab || tab.running() || tab.grid.dirty() {
                continue;
            }
            if let Output::Finished(r) = &tab.output
                && r.pending_lobs.is_none()
                && let Some(set) = r.sets.get(tab.set)
                && !set.rows.is_empty()
            {
                let profile = app
                    .connection(tab.connection)
                    .map_or("Sem conexão", |c| c.profile.name.as_str());
                sources.push((
                    tab.id,
                    format!(
                        "{profile} · {} · {} linhas carregadas",
                        tab.display_name(),
                        set.rows.len()
                    ),
                ));
            }
        }
        ui.label("Origem");
        ComboBox::from_id_salt("transfer-from")
            .selected_text(
                sources
                    .iter()
                    .find(|(id, _)| Some(*id) == self.origin)
                    .map_or("Arquivo local", |(_, s)| s.as_str()),
            )
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.origin, None, "Arquivo local");
                for (id, title) in sources {
                    ui.selectable_value(&mut self.origin, Some(id), title);
                }
            });
        if self.origin.is_none() {
            ui.horizontal_wrapped(|ui| {
                if action(ui, Icon::FolderOpen, "Escolher arquivo", Kind::Plain).clicked()
                    && let Some(file) = rfd::FileDialog::new()
                        .add_filter("Dados", &["csv", "tsv", "jsonl", "ndjson"])
                        .pick_file()
                {
                    self.format = match file
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "jsonl" | "ndjson" => TransferFormat::JsonLines,
                        "tsv" => TransferFormat::Tab,
                        _ => TransferFormat::Csv,
                    };
                    self.path = Some(file);
                }
                if let Some(path) = &self.path {
                    ui.label(path.display().to_string());
                }
            });
            self.format.picker(ui);
            if self.format.separator().is_some() {
                ui.checkbox(&mut self.header, "Primeiro registro como cabeçalho");
                ui.label("UTF-8 · campo vazio para NULL e aspas duplas para texto vazio.");
            } else {
                ui.label("UTF-8 · um objeto JSON por linha, com as mesmas chaves em todo o lote.");
            }
        } else {
            ui.label("Usa as linhas carregadas na ordem recebida do servidor. Não aplica filtros locais e não executa outra consulta.");
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Primeiro registro");
            ui.add(egui::DragValue::new(&mut self.first).range(1..=1_000_000_000));
            ui.label("Máximo por lote");
            ui.add(egui::DragValue::new(&mut self.count).range(1..=ROWS));
        });
        ui.label("Cada lote tem até 8 MiB e 100 mil células. As inserções ficam pendentes na grade até você revisar e salvar.");
    }

    fn load(&mut self, app: &App, ctx: &egui::Context) -> Result<(), String> {
        if let Some(id) = self.origin {
            let tab = app
                .tabs
                .iter()
                .find(|t| t.id == id && !t.running() && !t.grid.dirty())
                .ok_or("A origem mudou.")?;
            let Output::Finished(result) = &tab.output else {
                return Err("O resultado foi fechado.".into());
            };
            if result.pending_lobs.is_some() {
                return Err("Carregue os LOBs primeiro.".into());
            }
            if tab.grid.masked_count() > 0 {
                return Err("A origem tem colunas mascaradas. Exporte e importe o arquivo com as máscaras ou remova-as na origem.".into());
            }
            self.prepare(Batch::from_grid(
                result.sets.get(tab.set).ok_or("Resultado ausente.")?,
                self.first,
                self.count,
            )?);
        } else {
            let file = self.path.clone().ok_or("Escolha o arquivo.")?;
            let (tx, result) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let stop = cancel.clone();
            let ctx = ctx.clone();
            let (format, header, first, count) = (self.format, self.header, self.first, self.count);
            std::thread::Builder::new()
                .name("dbear-transfer".into())
                .spawn(move || {
                    let parsed = std::fs::File::open(file)
                        .map_err(|e| e.to_string())
                        .and_then(|reader| {
                            input::read(reader, format, header, first, count, &stop)
                        });
                    if tx.send(parsed).is_ok() {
                        ctx.request_repaint();
                    }
                })
                .map_err(|e| e.to_string())?;
            self.loading = Some(Loading { cancel, result });
        }
        Ok(())
    }

    fn poll(&mut self) {
        if let Some(job) = &self.checking {
            let Some(result) = job.poll() else { return };
            self.checking = None;
            match result {
                Ok(checked) => self.checked = Some(checked),
                Err(e) => self.error = Some(e),
            }
        }
        let Some(worker) = &self.loading else {
            return;
        };
        let outcome = match worker.result.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err("A leitura foi interrompida.".into()),
        };
        self.loading = None;
        match outcome {
            Ok(batch) => self.prepare(batch),
            Err(e) => self.error = Some(e),
        }
    }

    fn prepare(&mut self, batch: Batch) {
        self.mapping = self
            .target
            .columns
            .iter()
            .map(|col| {
                if col.generated {
                    return None;
                }
                mapped_source(&col.name, &batch.columns, &self.target.columns)
            })
            .collect();
        self.batch = Some(batch);
    }

    fn mapping_ui(&mut self, ui: &mut Ui) {
        let batch = self.batch.as_ref().unwrap();
        let p = ui::palette(ui);
        ui.label(format!(
            "{} registros lidos a partir de {}.",
            batch.rows.len() + batch.rejected.len(),
            self.first
        ));
        if let Some(n) = batch.next {
            ui.colored_label(p.warning, format!("Lote parcial. Próximo registro · {n}"));
        }
        if let Some(checked) = &mut self.checked {
            ui.label(format!(
                "{} inserções locais e {} rejeições.",
                checked.rows.len(),
                checked.rejected.len()
            ));
            if let Some(report) = &checked.reconciled {
                report.show(ui);
                if !checked.rows.is_empty() {
                    ui.checkbox(
                        &mut checked.skip,
                        "Revisei o relatório. Adicionar somente as chaves ausentes.",
                    );
                }
            }
            if !checked.rejected.is_empty() {
                if checked.reconciled.is_none() {
                    ui.checkbox(
                        &mut checked.skip,
                        "Prosseguir somente com as linhas aceitas",
                    );
                }
                ScrollArea::vertical()
                    .max_height(130.)
                    .id_salt("rejected")
                    .show_rows(ui, 18., checked.rejected.len(), |ui, range| {
                        for i in range {
                            ui.add(egui::Label::new(&checked.rejected[i]).truncate());
                        }
                    });
                if ui.button("Copiar motivos").clicked() {
                    ui.ctx().copy_text(checked.rejected.join("\n"));
                }
            }
            ui.label("A validação local preserva os valores em texto. Confira formato de datas, fusos, precisão, conversões do banco e possíveis duplicidades pelas chaves antes de salvar.");
            return;
        }
        if self.primary.is_empty() {
            ui.weak("A retomada exige uma chave primária declarada, editável e completa na grade.");
        } else {
            let names = self
                .primary
                .iter()
                .map(|&i| self.target.columns[i].name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            ui.checkbox(
                &mut self.resume,
                format!("Retomar pela chave primária · {names}"),
            );
            if self.resume {
                ui.label("Mapeie toda a chave. Uma sessão separada confere os valores já confirmados no destino. As divergências e chaves repetidas ficam fora das inserções para revisão.");
                if self.session.engine == database::Engine::Oracle {
                    ui.colored_label(p.warning, "No Oracle a conferência percorre a tabela inteira, em lotes. Considere o custo antes de validar.");
                }
            }
        }
        ui.label("Associe cada coluna do destino à origem. As colunas sem origem usam o padrão do banco.");
        egui::Grid::new("mapping")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for (index, (column, source)) in self
                    .target
                    .columns
                    .iter()
                    .zip(&mut self.mapping)
                    .enumerate()
                {
                    ui.add_sized(
                        [210., 22.],
                        egui::Label::new(format!("{} · {}", column.name, column.data_type))
                            .truncate(),
                    );
                    if column.generated {
                        ui.label("Gerada pelo banco");
                    } else {
                        let label = source
                            .and_then(|i| batch.columns.get(i))
                            .map_or("DEFAULT", String::as_str);
                        ComboBox::from_id_salt(("input", index))
                            .selected_text(label)
                            .width(215.)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(source, None, "DEFAULT");
                                for (i, name) in batch.columns.iter().enumerate() {
                                    ui.selectable_value(source, Some(i), name);
                                }
                            });
                    }
                    ui.end_row();
                }
            });
        ui.collapsing("Prévia da origem · até 5 linhas", |ui| {
            for (n, row) in batch.rows.iter().take(5) {
                let text = row
                    .iter()
                    .map(|v| {
                        let s = v.as_deref().unwrap_or("NULL");
                        &s[..s.floor_char_boundary(90)]
                    })
                    .take(12)
                    .collect::<Vec<_>>()
                    .join("  |  ");
                ui.label(format!("{n} · {text}"));
            }
        });
    }

    fn validate_for(&mut self, conn: &Connection, ctx: &egui::Context) -> Result<(), String> {
        self.validate()?;
        if self.resume {
            let checked = self.checked.take().unwrap();
            if checked.rows.is_empty() {
                self.checked = Some(checked);
                return Ok(());
            }
            self.checking = Some(resume::Job::start(conn, ctx, self, checked)?);
        }
        Ok(())
    }

    fn validate(&mut self) -> Result<(), String> {
        let batch = self.batch.as_ref().ok_or("Lote indisponível.")?;
        if !self.mapping.iter().any(Option::is_some) {
            return Err("Mapeie pelo menos uma coluna de origem.".into());
        }
        if self.mapping.len().saturating_mul(batch.rows.len()) > 100_000 {
            return Err("A projeção do destino excede 100 mil células. Reduza o lote.".into());
        }
        for (field, src) in self.target.columns.iter().zip(&self.mapping) {
            if src.is_none() && !field.nullable && !field.defaulted && !field.generated {
                return Err(format!("Informe a coluna obrigatória {}.", field.name));
            }
        }
        let mut checked = Checked {
            rows: vec![],
            records: vec![],
            rejected: batch.rejected.clone(),
            reconciled: None,
            skip: false,
        };
        let mut size = 0;
        'row: for (n, row) in &batch.rows {
            let mut values = vec![];
            for (i, source) in self.mapping.iter().enumerate() {
                let Some(source) = source else {
                    continue;
                };
                let value = &row[*source];
                let column = &self.target.columns[i];
                let valid = data_grid::validate_import(column, value.as_deref()).and_then(|()| {
                    if self.session.engine == database::Engine::SqlServer
                        && let Some(text) = value.as_deref()
                    {
                        database::mssql_sql::validate_cell(&column.data_type, text)?;
                    }
                    Ok(())
                });
                if let Err(e) = valid {
                    checked
                        .rejected
                        .push(format!("Registro {n} · {} · {e}", column.name));
                    continue 'row;
                }
                size += value.as_ref().map_or(0, String::len);
                if size > 8 * 1024 * 1024 {
                    return Err("Os valores mapeados excedem 8 MiB. Reduza o lote.".into());
                }
                values.push((i, value.clone()));
            }
            checked.rows.push(values);
            checked.records.push(*n);
        }
        self.checked = Some(checked);
        Ok(())
    }
}

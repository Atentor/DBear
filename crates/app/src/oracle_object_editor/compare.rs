use super::*;

pub(super) enum Comparison {
    Loading(mpsc::Receiver<Result<Source, String>>),
    Ready(String),
}

impl OracleObjectEditor {
    pub(super) fn poll_comparison(&mut self) {
        let Some(Comparison::Loading(rx)) = &self.comparison else {
            return;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("A consulta da definição foi interrompida.".into())
            }
        };
        self.comparison = None;
        match result {
            Ok(source) if source.object == self.object => {
                self.comparison = Some(Comparison::Ready(source.sql))
            }
            Ok(_) => {
                self.status = Some(Err(
                    "A identidade do objeto mudou. Reabra a definição.".into()
                ))
            }
            Err(e) => self.status = Some(Err(e)),
        }
    }
}

impl App {
    fn start_definition_comparison(&self) -> Result<Comparison, String> {
        let tab = self.tab().ok_or("Editor fechado.")?;
        let editor = tab
            .oracle_editor
            .as_ref()
            .ok_or("Selecione um objeto Oracle.")?;
        let conn = self
            .connection(tab.connection)
            .ok_or("Perfil indisponível.")?;
        let live = conn.live.as_ref().ok_or("Reconecte antes de comparar.")?;
        let current = live.oracle_context.clone().transpose()?;
        if current != editor.context {
            return Err(
                "O contexto da sessão Oracle mudou. Reabra o objeto no contexto desejado.".into(),
            );
        }
        let profile = conn.worker_profile();
        let password = conn.password_source()?;
        let object = editor.object.clone();
        let ctx = self.ctx.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("oracle-compare-definition".into())
            .spawn(move || {
                let read = || invalid::read_definition(&profile, &password()?, current, object);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
                    .unwrap_or_else(|_| Err("A consulta da definição foi interrompida.".into()));
                let _ = tx.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| format!("Falha ao iniciar comparação. {e}"))?;
        Ok(Comparison::Loading(rx))
    }

    pub(super) fn compare_definition(&mut self) {
        let result = self.start_definition_comparison();
        if let Some(editor) = self.tab_mut().and_then(|t| t.oracle_editor.as_mut()) {
            match result {
                Ok(job) => editor.comparison = Some(job),
                Err(e) => editor.status = Some(Err(e)),
            }
        }
    }

    pub(super) fn show_definition_comparison(&mut self, ui: &mut Ui) {
        let Some(tab) = self.tab() else { return };
        let Some(Comparison::Ready(sql)) = tab
            .oracle_editor
            .as_ref()
            .and_then(|editor| editor.comparison.as_ref())
        else {
            return;
        };
        let modal = ui::dialog(
            ui.ctx(),
            ui.scope_id().with(("oracle-compare", tab.id)),
            1200.,
            |ui| {
                let p = palette(ui);
                let sources = [
                    tab.original.as_str(),
                    tab.editor.text.as_str(),
                    sql.as_str(),
                ];
                ui.horizontal(|ui| {
                    ui.heading("Comparar definição");
                    if sources[0] != sources[2] {
                        ui.colored_label(p.warning, "O servidor mudou desde a leitura original.");
                    }
                    ui::spacer(ui);
                    if ui.button("Fechar").clicked() {
                        ui.close();
                    }
                });
                ui.small(format!("{} · Comparação por número de linha. Passe o cursor para ler a linha completa.",tab.display_name()));
                let columns = sources.map(|source| source.split('\n').collect::<Vec<_>>());
                let rows = columns.iter().map(Vec::len).max().unwrap_or(0);
                ui.columns(3, |cols| {
                    for (col, title) in cols.iter_mut().zip(["Original", "Rascunho", "Servidor"]) {
                        col.strong(title);
                    }
                });
                ui.spacing_mut().item_spacing.y = 3.;
                egui::ScrollArea::vertical()
                    .max_height((ui::dialog_body_height(ui.ctx()) - 48.).max(1.))
                    .show_rows(ui, 19., rows, |ui, visible| {
                        for n in visible {
                            let original = columns[0].get(n);
                            ui.columns(3, |cols| {
                                for (col, lines) in cols.iter_mut().zip(&columns) {
                                    let current = lines.get(n);
                                    let line = current.map_or("∅", |s| s.trim_end_matches('\r'));
                                    let color = if original == current {
                                        p.text
                                    } else {
                                        p.warning
                                    };
                                    col.add(
                                        egui::Label::new(
                                            RichText::new(format!("{:>4}  {line}", n + 1))
                                                .monospace()
                                                .color(color),
                                        )
                                        .truncate(),
                                    )
                                    .on_hover_text(line);
                                }
                            });
                        }
                    });
            },
        );
        if modal.should_close()
            && let Some(editor) = self.tab_mut().and_then(|t| t.oracle_editor.as_mut())
        {
            editor.comparison = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_definition_never_overwrites_a_draft() {
        let mut object = Object {
            owner: "APP".into(),
            kind: "PROCEDURE".into(),
            name: "RUN".into(),
            id: 1,
        };
        let mut editor = OracleObjectEditor::new(object.clone(), None);
        let (tx, rx) = mpsc::sync_channel(1);
        editor.comparison = Some(Comparison::Loading(rx));
        object.id = 2;
        tx.send(Ok(Source {
            object,
            sql: "changed".into(),
            errors: Vec::new(),
        }))
        .unwrap();
        editor.poll_comparison();
        assert!(editor.comparison.is_none() && matches!(editor.status, Some(Err(_))));
        assert_eq!(editor.object.id, 1);
    }
}

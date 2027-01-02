use super::*;
use database::{GridBatch, GridSaved};
use egui::{Panel, TextEdit, UiBuilder, text::CCursorRange};
use ui::{Kind, action, bar};

pub enum GridRequest {
    Save,
    CheckRow(usize),
    OpenTable(u32),
    Export(CsvScope),
    /// Physical result indices for distinct selected rows in display order.
    GenerateDdl(Vec<usize>),
}

pub(super) enum Intent {
    Edit(bool),
    Toggle,
    Add(bool),
    Delete,
    Null,
    Reset,
    Revert,
    Paste(String),
    Match,
    Clear,
}

pub(super) struct Editor {
    row: usize,
    col: usize,
    text: String,
    modal: bool,
    first: bool,
    apply: bool,
    cancel: bool,
    modified: bool,
    batch: usize,
}

impl DataGrid {
    pub fn dirty(&self) -> bool {
        self.changes.len() != 0 || self.editor.is_some()
    }

    pub fn has_unsaved_changes(&self, set: Option<&ResultSet>) -> bool {
        self.changes.len() != 0
            || self.editor.as_ref().is_some_and(|editor| {
                !editor.cancel
                    && editor.modified
                    && set
                        .and_then(|set| set.rows.get(editor.row))
                        .and_then(|row| row.get(editor.col))
                        .is_none_or(|value| value.as_deref() != Some(editor.text.as_str()))
            })
    }

    pub fn take_request(&mut self) -> Option<GridRequest> {
        self.request.take()
    }

    pub fn original_row(&self, set: &ResultSet, row: usize) -> Option<(Vec<Option<String>>, bool)> {
        self.changes.before(set, row)
    }

    pub fn review(&mut self) {
        if !self.uncertain {
            if let Some(editor) = &mut self.editor {
                editor.apply = true;
            }
            self.review_save = true;
        }
    }

    pub fn batch(&self, set: &ResultSet, target: &GridTarget) -> Option<GridBatch> {
        (!self.uncertain && self.changes.len() > 0 && self.editor.is_none())
            .then(|| self.changes.batch(set, target))
    }

    pub fn failed(&mut self, error: String, uncertain: bool) {
        self.uncertain |= uncertain;
        self.status = Some(Err(error));
    }

    pub fn applied(&mut self, set: &mut ResultSet, saved: GridSaved) {
        let transaction = saved.in_transaction;
        let n = saved.rows.len();
        if self.changes.apply(set, saved) {
            self.reset_view(set);
            self.status = Some(Ok(if transaction {
                "Lote aplicado à transação. Após um Rollback, recarregue os dados.".into()
            } else {
                format!("{n} alteração(ões) salva(s).")
            }));
        } else {
            self.failed(
                "Resposta inesperada ao salvar. Confira os dados no banco antes de continuar."
                    .into(),
                true,
            );
        }
    }

    fn reset_view(&mut self, set: &ResultSet) {
        self.editor = None;
        // Saved deletes and discarded inserts can invalidate physical indices
        // while a new filter is still being computed.
        if set.rows.len() < self.row_count {
            self.order = RowOrder::Natural(set.rows.len());
        }
        self.row_count = set.rows.len();
        self.reorder(set);
    }

    pub fn interactive(
        &mut self,
        ui: &mut Ui,
        set: &mut ResultSet,
        source: Option<&Result<GridTarget, String>>,
        saving: bool,
        destination: &str,
        footer: Option<GridFooter<'_>>,
    ) {
        let fresh = self.prepare(set);
        self.advance_order(ui.ctx(), set);
        let target = source
            .and_then(|s| s.as_ref().ok())
            .filter(|t| t.columns.len() == set.columns.len());
        let p = ui::palette(ui);
        Panel::bottom(ui.scope_id().with("grid-toolbar"))
            .exact_size(TOOLBAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::NONE)
            .show(ui, |ui| {
                if saving {
                    bar(ui, TOOLBAR_HEIGHT, 8., p.subtle, |ui| {
                        ui::busy(ui);
                        ui.label("Salvando alterações…");
                        self.footer_status(ui);
                        if let Some(footer) = footer {
                            (footer.leading)(ui);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    (footer.trailing)(ui);
                                    (footer.summary)(ui);
                                },
                            );
                        }
                    });
                } else {
                    self.toolbar(
                        ui,
                        set,
                        target,
                        source.and_then(|s| s.as_ref().err()).map(String::as_str),
                        footer,
                    );
                }
            });
        if saving {
            ui.disable();
        }
        let target = target.filter(|_| !self.uncertain && !saving);
        self.draw(ui, set, target, fresh, false, &mut |_, _, _| false);
        if saving {
            return;
        }
        self.editor_modal(ui, set, target);
        self.finish_input(ui, set);
        if let Some(intent) = self.intent.take() {
            if let Err(err) = self.handle(set, target, intent) {
                self.status = Some(Err(err));
            }
            ui.ctx().request_repaint();
        }
        if std::mem::take(&mut self.review_save)
            && self.changes.len() > 0
            && let Some(target) = target
        {
            self.confirm_save(ui, set, target, destination);
        }
    }

    pub(super) fn cell(&self) -> Option<(usize, usize)> {
        let (r, c) = self.selected?;
        (r < self.order.len()).then(|| (self.order.row(r), c))
    }

    fn handle(
        &mut self,
        set: &mut ResultSet,
        target: Option<&GridTarget>,
        intent: Intent,
    ) -> Result<(), String> {
        let cell = self.cell();
        if matches!(intent, Intent::Revert) {
            self.changes.revert(set);
            self.reset_view(set);
            self.review_save = false;
            if !self.uncertain {
                self.status = Some(Ok("Alterações locais descartadas.".into()));
            }
            return Ok(());
        }
        let target = target.ok_or("Resultado somente leitura.")?;
        self.status = None;
        if let Intent::Add(duplicate) = intent {
            let row = set.rows.len();
            if duplicate {
                cell.ok_or("Selecione as linhas que deseja duplicar.")?;
                for &index in &self.selection.rows {
                    self.changes.add(set, target, Some(self.order.row(index)));
                }
            } else {
                self.changes.add(set, target, None);
            }
            self.search.clear();
            self.exact = None;
            self.sorting = None;
            self.reset_view(set);
            let col = target
                .columns
                .iter()
                .position(|f| !f.generated && !f.defaulted)
                .or_else(|| target.columns.iter().position(|f| !f.generated))
                .unwrap_or(0);
            self.select((row, col), false);
            self.reveal = true;
            return Ok(());
        }
        let (r, c) = cell.ok_or("Selecione uma célula.")?;
        let s = &self.selection;
        if matches!(intent, Intent::Delete) {
            if s.axis == Axis::Column {
                return Err("Para excluir registros, selecione as linhas pelo número.".into());
            }
            let mut selected: Vec<_> = s.rows.iter().map(|&i| self.order.row(i)).collect();
            selected.sort_unstable();
            for row in selected.into_iter().rev() {
                self.changes.toggle_delete(set, row);
            }
            self.reset_view(set);
            return Ok(());
        }
        let valid = |r: usize, c: usize| !target.columns[c].generated && !self.changes.deleted(r);
        // Opening and cancelling the editor leaves the sorted prefix valid.
        self.view_dirty |= !matches!(intent, Intent::Edit(_));
        match intent {
            Intent::Toggle => {
                for &i in &s.rows {
                    let row = self.order.row(i);
                    for &col in &s.cols {
                        if self.in_range(i, col)
                            && !target.columns[col].generated
                            && !self.changes.deleted(row)
                            && super::toggle_type(&target.columns[col].data_type)
                        {
                            let checked =
                                matches!(set.rows[row][col].as_deref(), Some("t" | "true" | "1"));
                            let (on, off) = if target.columns[col].data_type == "bit" {
                                ("1", "0")
                            } else {
                                ("t", "f")
                            };
                            self.changes.put(
                                set,
                                row,
                                col,
                                Some(if checked { off } else { on }.into()),
                            );
                        }
                    }
                }
            }
            Intent::Edit(expanded) => {
                if !valid(r, c) {
                    return Err("Célula protegida ou linha marcada para exclusão.".into());
                }
                let text = set.rows[r][c].clone().unwrap_or_default();
                let batch = s.count;
                if batch > 1
                    && s.rows.iter().any(|&i| {
                        s.cols
                            .iter()
                            .any(|&j| self.in_range(i, j) && !valid(self.order.row(i), j))
                    })
                {
                    return Err(
                        "A seleção contém campos protegidos ou linhas marcadas para exclusão."
                            .into(),
                    );
                }
                let modal =
                    batch > 1 || expanded || text.contains(['\r', '\n']) || text.len() > 4096;
                self.editor = Some(Editor {
                    row: r,
                    col: c,
                    text,
                    modal,
                    first: true,
                    apply: false,
                    cancel: false,
                    modified: false,
                    batch,
                });
            }
            Intent::Reset | Intent::Null => {
                let mut applied = false;
                for &i in &s.rows {
                    let row = self.order.row(i);
                    for &col in &s.cols {
                        if !self.in_range(i, col) {
                            continue;
                        }
                        let field = &target.columns[col];
                        if field.generated || self.changes.deleted(row) {
                            continue;
                        }
                        if matches!(intent, Intent::Null) {
                            if !field.nullable {
                                continue;
                            }
                            self.changes.put(set, row, col, None);
                        } else {
                            self.changes.reset_cell(set, row, col);
                        }
                        applied = true;
                    }
                }
                if !applied {
                    return Err("A seleção não permite essa operação.".into());
                }
            }
            Intent::Paste(text) => {
                let values = clipboard::parse(&text)?;
                if s.count > 1 {
                    let scalar = values.len() == 1 && values[0].len() == 1;
                    if !scalar
                        && (values.len() != s.rows.len()
                            || values.iter().any(|line| line.len() != s.cols.len()))
                    {
                        return Err(
                            "Cole um valor único ou um bloco do mesmo tamanho da seleção.".into(),
                        );
                    }
                    if scalar && values[0][0].len().saturating_mul(s.count) > 16 * 1024 * 1024 {
                        return Err("O preenchimento excede 16 MiB.".into());
                    }
                    for &i in &s.rows {
                        if s.cols
                            .iter()
                            .any(|&j| self.in_range(i, j) && !valid(self.order.row(i), j))
                        {
                            return Err("A seleção contém uma célula protegida.".into());
                        }
                    }
                    for (y, &i) in s.rows.iter().enumerate() {
                        for (x, &j) in s.cols.iter().enumerate() {
                            if self.in_range(i, j) {
                                let value = if scalar { &values[0][0] } else { &values[y][x] };
                                self.changes
                                    .put(set, self.order.row(i), j, Some(value.clone()));
                            }
                        }
                    }
                    return Ok(());
                }
                let (top, left) = self.selected.unwrap();
                // Validate the whole rectangle before changing even one cell.
                for (dy, line) in values.iter().enumerate() {
                    if top + dy >= self.order.len() {
                        return Err("A colagem ultrapassa as linhas carregadas.".into());
                    }
                    let row = self.order.row(top + dy);
                    if left + line.len() > target.columns.len()
                        || (left..left + line.len()).any(|col| !valid(row, col))
                    {
                        return Err(
                            "A colagem ultrapassa a grade ou inclui um campo protegido.".into()
                        );
                    }
                }
                for (dy, line) in values.into_iter().enumerate() {
                    for (dx, value) in line.into_iter().enumerate() {
                        self.changes
                            .put(set, self.order.row(top + dy), left + dx, Some(value));
                    }
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn inline(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        clip: Rect,
        row: usize,
        col: usize,
        color: Color32,
    ) -> bool {
        let Some(editor) = self
            .editor
            .as_mut()
            .filter(|e| !e.modal && e.row == row && e.col == col)
        else {
            return false;
        };
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
        child.set_clip_rect(clip.intersect(rect.shrink(1.)));
        let id = ui.make_persistent_id(("edit", row, col));
        let mut output = TextEdit::singleline(&mut editor.text)
            .id(id)
            .desired_width(rect.width())
            .frame(Frame::NONE.inner_margin(egui::Margin::symmetric(CELL_PADDING, 0)))
            .font(grid_font(ui, FontId::proportional(13.0)))
            .text_color(color)
            .min_size(rect.size())
            .align(Align2::LEFT_CENTER)
            .show(&mut child);
        editor.modified |= output.response.changed();
        if editor.first {
            output.response.request_focus();
            output.state.cursor.set_char_range(Some(CCursorRange::two(
                egui::text::CCursor::new(0),
                egui::text::CCursor::new(editor.text.chars().count()),
            )));
            output.state.store(ui.ctx(), id);
            editor.first = false;
        } else {
            editor.cancel |= ui.input(|i| i.key_pressed(Key::Escape));
            editor.apply |= output.response.lost_focus() || ui.input(|i| i.key_pressed(Key::Enter));
        }
        true
    }

    fn editor_modal(&mut self, ui: &mut Ui, set: &ResultSet, target: Option<&GridTarget>) {
        let Some(editor) = self.editor.as_mut().filter(|e| e.modal) else {
            return;
        };
        let p = ui::palette(ui);
        let field = target.map(|t| &t.columns[editor.col]);
        let modal = ui::dialog_for_ui(ui, ui.make_persistent_id("value-editor"), 640., |ui| {
            ui.horizontal_wrapped(|ui| {
                if editor.batch > 1 {
                    ui.label(
                        RichText::new(format!(
                            "Preencher {} células com o mesmo valor",
                            editor.batch
                        ))
                        .font(theme::bold(20.)),
                    );
                    return;
                }
                ui.add(
                    Label::new(
                        RichText::new(&set.columns[editor.col])
                            .font(grid_font(ui, theme::bold(20.))),
                    )
                    .truncate(),
                )
                .on_hover_text(&set.columns[editor.col]);
                if let Some(field) = field {
                    ui.colored_label(p.muted, &field.data_type);
                }
            });
            ScrollArea::vertical()
                .max_height(ui.ctx().content_rect().height() * 0.45)
                .show(ui, |ui| {
                    let response = ui.add(
                        TextEdit::multiline(&mut editor.text)
                            .margin(10)
                            .desired_width(f32::INFINITY)
                            .desired_rows(9)
                            .font(grid_font(ui, FontId::monospace(15.))),
                    );
                    editor.modified |= response.changed();
                    if editor.first || response.changed() {
                        self.editor_status = None;
                    }
                    if editor.first {
                        response.request_focus();
                        editor.first = false;
                    }
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Validar conteúdo").clicked() {
                    self.editor_status = Some(super::inspector::editor_check(
                        &editor.text,
                        field.map_or("", |f| f.data_type.as_str()),
                    ));
                }
                if editor.batch == 1 && ui.button("Comparar com a grade").clicked() {
                    self.editor_status =
                        Some(Ok(match set.rows[editor.row][editor.col].as_deref() {
                            None => "Valor original NULL.".into(),
                            Some(s) if s == editor.text => "Sem diferenças.".into(),
                            Some(s) => {
                                let same = s
                                    .chars()
                                    .zip(editor.text.chars())
                                    .take_while(|(a, b)| a == b)
                                    .count();
                                format!(
                                    "Primeira diferença no caractere {}. {} → {} bytes.",
                                    same + 1,
                                    s.len(),
                                    editor.text.len()
                                )
                            }
                        }));
                }
                if let Some(status) = &self.editor_status {
                    match status {
                        Ok(s) => {
                            ui.label(s);
                        }
                        Err(e) => {
                            ui.colored_label(p.danger, e);
                        }
                    }
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.colored_label(
                    p.muted,
                    format!("{} caracteres", editor.text.chars().count()),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    editor.apply |= action(ui, Icon::Check, "Aplicar", Kind::Primary).clicked()
                        || ui.input(|i| i.modifiers.command && i.key_pressed(Key::Enter));
                    editor.cancel |= action(ui, Icon::X, "Cancelar", Kind::Plain).clicked();
                });
            });
        });
        editor.cancel |= modal.should_close();
    }

    fn finish_input(&mut self, ui: &Ui, set: &mut ResultSet) {
        if self.editor.as_ref().is_some_and(|e| e.cancel || e.apply) {
            let e = self.editor.take().unwrap();
            self.view_dirty |= !e.cancel && (e.modified || e.batch > 1);
            if !e.cancel && e.batch > 1 {
                if e.text.len().saturating_mul(e.batch) > 16 * 1024 * 1024 {
                    self.status = Some(Err("O preenchimento excede 16 MiB.".into()));
                } else {
                    for &i in &self.selection.rows {
                        for &j in &self.selection.cols {
                            if self.in_range(i, j) {
                                self.changes
                                    .put(set, self.order.row(i), j, Some(e.text.clone()));
                            }
                        }
                    }
                }
            } else if !e.cancel && e.modified {
                if let Some(&width) = self.widths.get(e.col) {
                    let needed = (20. + 7. * e.text.chars().take(40).count() as f32).min(320.);
                    self.resize_column(e.col, width.max(needed));
                }
                self.changes.put(set, e.row, e.col, Some(e.text));
                self.status = None;
            }
            if !ui.input(|i| i.pointer.any_click()) {
                self.reveal = true;
            }
            ui.ctx().request_repaint();
        }
    }

    fn confirm_save(&mut self, ui: &Ui, set: &ResultSet, target: &GridTarget, destination: &str) {
        let p = ui::palette(ui);
        let [added, modified, deleted] = self.changes.counts();
        let mut compare = None;
        let mut accept = false;
        let modal = ui::dialog_for_ui(ui, egui::Id::unique("grid-review"), 480., |ui| {
            ui.label(RichText::new("Salvar alterações?").font(theme::bold(20.)));
            ui.add(Label::new(RichText::new(destination).color(p.muted)).truncate())
                .on_hover_text(destination);
            ui.label(RichText::new(format!("{}.{}", target.schema, target.table)).color(p.accent));
            ui.columns(3, |cols| {
                for (col, (label, count)) in cols.iter_mut().zip([
                    ("Novas", added),
                    ("Alteradas", modified),
                    ("Excluídas", deleted),
                ]) {
                    col.spacing_mut().item_spacing.y = 3.;
                    col.colored_label(p.muted, label);
                    col.label(RichText::new(count.to_string()).font(theme::bold(18.)));
                }
            });
            ui.small("Prévia por chave · original → edição · até 100 caracteres por valor");
            egui::ScrollArea::both()
                .max_height(172.)
                .auto_shrink([false, true])
                .show_rows(ui, 20., self.changes.len(), |ui, range| {
                    for (i,line) in self.changes.preview(set, target, range) {
                        ui.horizontal(|ui|{
                            if !self.changes.added(i) && ui.small_button("Conferir").on_hover_text("Consultar a chave original em outra sessão. A chave será enviada ao servidor.").clicked(){compare=Some(i);}
                            ui.add(egui::Label::new(line).extend());
                        });
                    }
                });
            if deleted > 0 {
                ui.colored_label(p.warning, "As linhas marcadas serão excluídas do banco.");
            }
            if self.order.len() != set.rows.len()
                || ((self.ordering.is_some() || self.deferred_order.is_some())
                    && (!self.search.trim().is_empty() || self.exact.is_some()))
            {
                ui.colored_label(
                    p.warning,
                    "A gravação inclui todas as alterações, inclusive as ocultas pelo filtro.",
                );
            }
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                accept = action(ui, Icon::Save, "Salvar", Kind::Primary).clicked();
                if action(ui, Icon::X, "Cancelar", Kind::Plain).clicked() {
                    ui.close();
                }
            });
        });
        if let Some(i) = compare {
            self.request = Some(GridRequest::CheckRow(i));
        } else if accept {
            self.request = Some(GridRequest::Save);
        } else if !modal.should_close() {
            self.review_save = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::{GridChange, GridColumn};

    fn sample() -> (DataGrid, ResultSet, GridTarget) {
        let set = ResultSet {
            column_types: Vec::new(),
            column_keys: Vec::new(),
            columns: vec!["id".into(), "nome".into(), "ativo".into()],
            rows: vec![
                vec![Some("2".into()), Some("Ana".into()), Some("t".into())],
                vec![Some("1".into()), None, Some("f".into())],
            ],
        };
        let columns = set
            .columns
            .iter()
            .enumerate()
            .map(|(c, name)| GridColumn {
                name: name.clone(),
                attnum: (c + 1) as i16,
                key: c == 0,
                generated: c == 0,
                defaulted: c != 1,
                data_type: ["integer", "text", "boolean"][c].into(),
                nullable: c == 1,
            })
            .collect();
        let target = GridTarget {
            oid: 100,
            schema: "public".into(),
            table: "nomes".into(),
            columns,
        };
        let mut grid = DataGrid::default();
        grid.prepare(&set);
        (grid, set, target)
    }

    #[test]
    fn remapped_keys_follow_grid_focus_and_only_stage_local_changes() {
        use egui::{Context, Modifiers, RawInput};

        let (mut grid, mut set, target) = sample();
        let source = Ok(target);
        let ctx = Context::default();
        theme::install(&ctx);
        let mut keys = shortcuts::Bindings::default();
        keys.set(Action::GridDelete, vec!["Ctrl+F8".parse().unwrap()]);
        keys.set(Action::GridFilter, vec!["Ctrl+F7".parse().unwrap()]);
        keys.set(Action::GridDuplicate, vec!["Ctrl+D".parse().unwrap()]);
        keys.set(Action::GridExport, vec!["Ctrl+E".parse().unwrap()]);
        shortcuts::install(&ctx, keys);
        let frame = |grid: &mut DataGrid, set: &mut ResultSet, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(900., 400.))),
                    events,
                    ..Default::default()
                },
                |ui| grid.interactive(ui, set, Some(&source), false, "Teste", None),
            )
            .drop_without_applying_deltas();
        };
        let press = |key, modifiers| {
            vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]
        };
        grid.select((0, 1), false);
        frame(&mut grid, &mut set, vec![]);
        let focus = grid.focus_id.unwrap();
        ctx.memory_mut(|m| m.request_focus(focus));
        frame(&mut grid, &mut set, press(Key::Delete, Modifiers::NONE));
        frame(
            &mut grid,
            &mut set,
            press(Key::F8, Modifiers::CTRL | Modifiers::SHIFT),
        );
        assert!(!grid.dirty());
        frame(&mut grid, &mut set, press(Key::F8, Modifiers::CTRL));
        assert!(grid.changes.deleted(0));
        assert!(grid.take_request().is_none());
        // Marking and unmarking deletion rebuild the visible row order.
        grid.select((0, 1), false);
        frame(&mut grid, &mut set, press(Key::F8, Modifiers::CTRL));
        assert!(!grid.dirty());
        grid.select((0, 1), false);
        frame(&mut grid, &mut set, press(Key::Delete, Modifiers::CTRL));
        assert_eq!(set.rows[0][1], None);
        assert!(!grid.changes.deleted(0));
        frame(&mut grid, &mut set, press(Key::Z, Modifiers::CTRL));
        assert_eq!(set.rows[0][1].as_deref(), Some("Ana"));
        assert!(!grid.dirty());
        frame(&mut grid, &mut set, press(Key::F7, Modifiers::CTRL));
        assert!(!grid.has_focus(&ctx));
        assert!(ctx.memory(|m| m.focused().is_some()));
        frame(&mut grid, &mut set, press(Key::F8, Modifiers::CTRL));
        assert!(!grid.dirty());
        ctx.memory_mut(|m| m.request_focus(focus));
        frame(&mut grid, &mut set, press(Key::E, Modifiers::CTRL));
        assert!(matches!(
            grid.take_request(),
            Some(GridRequest::Export(CsvScope::Visible))
        ));
        frame(&mut grid, &mut set, press(Key::D, Modifiers::CTRL));
        assert_eq!(set.rows.len(), 3);
        assert_eq!(set.rows[2][1].as_deref(), Some("Ana"));
        assert!(grid.dirty() && grid.take_request().is_none());
    }

    #[test]
    fn pending_data_requires_a_value_change_or_a_staged_row() {
        let (mut grid, mut set, target) = sample();
        grid.select((0, 1), false);
        grid.handle(&mut set, Some(&target), Intent::Edit(false))
            .unwrap();
        assert!(grid.dirty());
        assert!(!grid.has_unsaved_changes(Some(&set)));

        let editor = grid.editor.as_mut().unwrap();
        editor.text = "Lia".into();
        editor.modified = true;
        assert!(grid.has_unsaved_changes(Some(&set)));
        grid.editor.as_mut().unwrap().text = "Ana".into();
        assert!(!grid.has_unsaved_changes(Some(&set)));

        grid.editor = None;
        grid.changes.toggle_delete(&mut set, 0);
        assert!(grid.has_unsaved_changes(Some(&set)));
        grid.changes.toggle_delete(&mut set, 0);
        assert!(!grid.has_unsaved_changes(Some(&set)));

        grid.changes.put(&mut set, 0, 1, Some("Lia".into()));
        assert!(grid.has_unsaved_changes(Some(&set)));
        let saved = GridSaved {
            rows: vec![Some(set.rows[0].clone())],
            in_transaction: false,
        };
        grid.applied(&mut set, saved);
        assert!(!grid.has_unsaved_changes(Some(&set)));
    }

    #[test]
    fn inline_edit_keeps_the_large_grid_font_inside_the_cell() {
        let (mut grid, mut set, target) = sample();
        grid.select((0, 1), false);
        grid.handle(&mut set, Some(&target), Intent::Edit(false))
            .unwrap();

        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::set_font_preferences(
            &ctx,
            theme::FontPreferences {
                grid: theme::FontChoice::JetBrainsMono,
                grid_style: theme::FontStyle {
                    size: Some(theme::FontStyle::MAX_SIZE),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        let source = Ok(target);
        let out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 300.))),
                ..Default::default()
            },
            |ui| grid.interactive(ui, &mut set, Some(&source), false, "Banco de teste", None),
        );
        let edited = out.shapes.iter().find(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Ana"
                && text.galley.job.sections[0].format.font_id.size == f32::from(theme::FontStyle::MAX_SIZE)
                && shape.clip_rect.contains_rect(text.galley.mesh_bounds.translate(text.pos.to_vec2())))
        });
        assert!(edited.is_some());
        assert!(grid.editor.is_some());
        out.drop_without_applying_deltas();
    }

    #[test]
    fn revert_button_discards_local_edits_without_a_dialog_or_save_request() {
        use egui::{Event, Modifiers, PointerButton, RawInput, Shape};

        let (mut grid, mut set, target) = sample();
        let original = set.rows.clone();
        grid.changes.put(&mut set, 0, 1, Some("Alterado".into()));
        grid.changes.toggle_delete(&mut set, 1);
        grid.changes.add(&mut set, &target, Some(0));
        grid.reset_view(&set);

        let ctx = egui::Context::default();
        theme::apply(&ctx, true);
        let source = Ok(target);
        let render = |grid: &mut DataGrid, set: &mut ResultSet, events| {
            ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 500.))),
                    events,
                    ..Default::default()
                },
                |ui| grid.interactive(ui, set, Some(&source), false, "Banco de teste", None),
            )
        };
        let mut frame = render(&mut grid, &mut set, vec![]);
        frame.textures_delta.clear();
        let pos = frame
            .shapes
            .iter()
            .find_map(|shape| {
                if let Shape::Text(text) = &shape.shape
                    && text.galley.text() == "Reverter"
                {
                    Some(Rect::from_min_size(text.pos, text.galley.size()).center())
                } else {
                    None
                }
            })
            .unwrap();
        let mut events = vec![Event::PointerMoved(pos)];
        for pressed in [true, false] {
            events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        render(&mut grid, &mut set, events).drop_without_applying_deltas();
        assert_eq!(set.rows, original);
        assert!(!grid.dirty());
        assert!(grid.take_request().is_none());
        assert!(ctx.memory(|m| m.top_modal_layer().is_none()));
    }

    #[test]
    fn edits_keep_original_values_for_conflict_checks_and_deletion() {
        let (mut grid, mut set, target) = sample();
        let before = set.rows[1].clone();
        grid.changes.put(&mut set, 1, 2, Some("t".into()));
        grid.changes.put(&mut set, 1, 1, Some("primeiro".into()));
        grid.changes.put(&mut set, 1, 1, Some("segundo".into()));
        assert_eq!(grid.original_row(&set, 1), Some((before.clone(), false)));
        let batch = grid.batch(&set, &target).unwrap();
        let GridChange::Update { original, values } = &batch.changes[0] else {
            panic!("expected updated row");
        };
        assert_eq!(*original, before);
        assert_eq!(
            *values,
            [(1, Some("segundo".into())), (2, Some("t".into()))]
        );
        grid.changes.toggle_delete(&mut set, 1);
        let batch = grid.batch(&set, &target).unwrap();
        assert!(
            matches!(&batch.changes[..], [GridChange::Delete { original }] if *original == before)
        );
        grid.changes.toggle_delete(&mut set, 1);
        grid.changes.reset_cell(&mut set, 1, 1);
        assert!(grid.dirty());
        grid.changes.put(&mut set, 1, 2, Some("f".into()));
        assert!(!grid.dirty());
        assert_eq!(set.rows[1], before);
    }

    #[test]
    fn appending_preserves_edits_widths_and_the_local_view() {
        let (mut g, mut set, t) = sample();
        g.widths[0] = 175.;
        g.select((0, 1), false);
        g.handle(&mut set, Some(&t), Intent::Paste("Ana Maria".into()))
            .unwrap();
        g.append(&mut set, vec![vec![Some("3".into()), None, None]]);
        assert!(!g.prepare(&set));
        assert_eq!(g.widths[0], 175.);
        assert_eq!(g.order.to_vec(), [0, 1, 2]);
        g.select((2, 1), true);
        assert_eq!(g.selection.count, 3);
        g.search = "ana".into();
        g.sort(&set, 0);
        g.append(
            &mut set,
            vec![vec![Some("0".into()), Some("Ana".into()), None]],
        );
        assert_eq!(g.order.to_vec(), [3, 0]);
        assert_eq!(g.batch(&set, &t).unwrap().changes.len(), 1);
        assert_eq!(set.rows[0][1].as_deref(), Some("Ana Maria"));
    }

    #[test]
    fn cancelling_an_edit_keeps_selection_when_sorted_pages_arrive() {
        let (mut grid, mut set, target) = sample();
        grid.sort(&set, 0);
        grid.select((1, 1), false);
        grid.handle(&mut set, Some(&target), Intent::Edit(false))
            .unwrap();
        grid.append(&mut set, vec![vec![Some("0".into()), None, None]]);
        assert_eq!(grid.selected_row(), Some(0));
        grid.editor.as_mut().unwrap().cancel = true;
        egui::Context::default()
            .run_ui(Default::default(), |ui| {
                grid.finish_input(ui, &mut set);
            })
            .drop_without_applying_deltas();
        grid.append(&mut set, vec![vec![Some("-1".into()), None, None]]);
        grid.prepare(&set);
        assert_eq!(grid.order.to_vec(), [3, 2, 1, 0]);
        assert_eq!(grid.selected_row(), Some(0));
        assert_eq!(grid.selected, Some((3, 1)));
        assert!(!grid.dirty());
    }

    #[test]
    fn sorted_page_after_local_edit_rebuilds_against_current_cell_values() {
        let (mut grid, mut set, target) = sample();
        grid.sort(&set, 1);
        grid.select((1, 1), false);
        grid.handle(&mut set, Some(&target), Intent::Paste("Alice".into()))
            .unwrap();
        grid.append(
            &mut set,
            vec![vec![Some("3".into()), Some("Amy".into()), None]],
        );
        assert_eq!(grid.order.to_vec(), [1, 2, 0]);
        assert_eq!(grid.batch(&set, &target).unwrap().changes.len(), 1);
    }

    #[test]
    fn disjoint_paste_reset_and_copy_skip_holes() {
        let (mut g, mut set, t) = sample();
        g.sort(&set, 0);
        g.select((0, 1), false);
        g.pick((1, 2), Axis::Cell, false, true);
        assert_eq!(
            g.selection_text(&set, true, '\t'),
            "nome\tativo\nNULL\t\n\tt"
        );
        g.handle(&mut set, Some(&t), Intent::Paste("A\tx\ny\tf".into()))
            .unwrap();
        assert_eq!(set.rows[1][1].as_deref(), Some("A"));
        assert_eq!(set.rows[0][1].as_deref(), Some("Ana"));
        assert_eq!(set.rows[0][2].as_deref(), Some("f"));
        g.handle(&mut set, Some(&t), Intent::Reset).unwrap();
        assert!(!g.dirty());
        g.pick((1, 2), Axis::Cell, false, true);
        assert_eq!(g.selection.count, 1);
        assert_eq!(g.selected, Some((0, 1)));
    }
    #[test]
    fn mssql_bit_toggle_preserves_wire_values_and_ignores_bit_strings() {
        let (mut grid, mut set, mut target) = sample();
        target.columns[2].data_type = "bit".into();
        set.rows[0][2] = Some("1".into());
        set.rows[1][2] = Some("0".into());
        grid.pick((0, 2), Axis::Column, false, false);
        grid.handle(&mut set, Some(&target), Intent::Toggle)
            .unwrap();
        assert_eq!(set.rows[0][2].as_deref(), Some("0"));
        assert_eq!(set.rows[1][2].as_deref(), Some("1"));
        target.columns[2].data_type = "bit(8)".into();
        set.rows[0][2] = Some("00111100".into());
        grid.handle(&mut set, Some(&target), Intent::Toggle)
            .unwrap();
        assert_eq!(set.rows[0][2].as_deref(), Some("00111100"));
    }

    #[test]
    fn column_fill_null_toggle_and_protection() {
        let (mut g, mut set, t) = sample();
        g.pick((0, 1), Axis::Column, false, false);
        g.handle(&mut set, Some(&t), Intent::Paste("Ana".into()))
            .unwrap();
        assert!(set.rows.iter().all(|r| r[1].as_deref() == Some("Ana")));
        g.handle(&mut set, Some(&t), Intent::Null).unwrap();
        assert!(set.rows.iter().all(|r| r[1].is_none()));
        assert!(g.handle(&mut set, Some(&t), Intent::Delete).is_err());
        g.pick((0, 2), Axis::Column, false, false);
        g.handle(&mut set, Some(&t), Intent::Toggle).unwrap();
        assert_eq!(set.rows[0][2].as_deref(), Some("f"));
        assert_eq!(set.rows[1][2].as_deref(), Some("t"));
        g.pick((0, 0), Axis::Column, false, true);
        let before = set.rows.clone();
        assert!(
            g.handle(&mut set, Some(&t), Intent::Paste("x".into()))
                .is_err()
        );
        assert_eq!(set.rows, before);
    }
    #[test]
    fn row_range_duplicate_and_delete_once_per_row() {
        let (mut g, mut set, t) = sample();
        g.sort(&set, 0);
        g.pick((0, 0), Axis::Row, false, false);
        g.pick((1, 0), Axis::Row, true, false);
        assert_eq!(g.selection.count, 6);
        g.handle(&mut set, Some(&t), Intent::Add(true)).unwrap();
        assert_eq!(set.rows.len(), 4);
        assert_eq!(set.rows[2][1], None);
        assert_eq!(set.rows[3][1].as_deref(), Some("Ana"));
        g.pick((1, 0), Axis::Row, false, false);
        g.pick((3, 0), Axis::Row, false, true);
        g.handle(&mut set, Some(&t), Intent::Delete).unwrap();
        assert_eq!(g.changes.counts(), [1, 0, 1]);
        assert!(g.changes.deleted(1));
        assert!(!g.changes.deleted(0));
    }
    #[test]
    fn filtered_sorted_edits_use_original_keys_and_revert() {
        let (mut grid, mut set, t) = sample();
        grid.sort(&set, 0);
        grid.select((0, 1), false);
        grid.handle(
            &mut set,
            Some(&t),
            Intent::Paste("Nome A\ttrue\nNome B\tfalse".into()),
        )
        .unwrap();
        assert_eq!(set.rows[0][1].as_deref(), Some("Nome B"));
        grid.search = "Nome A".into();
        grid.reorder(&set);
        assert_eq!(grid.order.to_vec(), [1]);
        grid.select((0, 1), false);
        grid.handle(&mut set, Some(&t), Intent::Delete).unwrap();
        let batch = grid.batch(&set, &t).unwrap();
        assert!(
            matches!(&batch.changes[0],GridChange::Update{original,..} if original[0].as_deref()==Some("2"))
        );
        assert!(
            matches!(&batch.changes[1],GridChange::Delete{original} if original[0].as_deref()==Some("1"))
        );
        grid.changes.revert(&mut set);
        assert_eq!(set.rows, sample().1.rows);
    }

    #[test]
    fn duplicate_and_insert_preserve_defaults_null_and_empty_string() {
        let (mut grid, mut set, t) = sample();
        grid.select((0, 1), false);
        grid.handle(&mut set, Some(&t), Intent::Add(true)).unwrap();
        grid.handle(&mut set, Some(&t), Intent::Add(false)).unwrap();
        grid.handle(&mut set, Some(&t), Intent::Null).unwrap();
        grid.handle(&mut set, Some(&t), Intent::Add(false)).unwrap();
        grid.handle(&mut set, Some(&t), Intent::Paste(String::new()))
            .unwrap();
        let batch = grid.batch(&set, &t).unwrap();
        let values: Vec<_> = batch
            .changes
            .into_iter()
            .map(|c| match c {
                GridChange::Insert { values } => values,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(values[0], [(1, Some("Ana".into())), (2, Some("t".into()))]);
        assert_eq!(values[1], [(1, None)]);
        assert_eq!(values[2], [(1, Some(String::new()))]);
        grid.select((2, 1), false);
        grid.handle(&mut set, Some(&t), Intent::Delete).unwrap();
        grid.changes.revert(&mut set);
        assert_eq!(set.rows, sample().1.rows);
    }
    #[test]
    fn bad_paste_never_partially_writes_and_failed_save_keeps_changes() {
        let (mut grid, mut set, t) = sample();
        for col in [0, 2] {
            grid.select((0, col), false);
            assert!(
                grid.handle(&mut set, Some(&t), Intent::Paste("1\t2".into()))
                    .is_err()
            );
            assert!(!grid.dirty());
        }
        grid.handle(&mut set, Some(&t), Intent::Toggle).unwrap();
        assert_eq!(set.rows[0][2].as_deref(), Some("f"));
        grid.failed("conflito".into(), false);
        assert!(grid.batch(&set, &t).is_some());
        grid.failed("desconectado".into(), true);
        assert!(grid.dirty());
        assert!(grid.batch(&set, &t).is_none());
    }
}

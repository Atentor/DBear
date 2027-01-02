use super::*;
use egui::{Align, Layout, TextEdit};
use ui::{Kind, action, bar, palette, spacer, tool};

impl DataGrid {
    pub(super) fn toolbar(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        target: Option<&GridTarget>,
        reason: Option<&str>,
        mut footer: Option<GridFooter<'_>>,
    ) {
        let p = palette(ui);
        let keys = shortcuts::bindings(ui.ctx());
        let current = self.cell();
        let updating = self.ordering.is_some() || self.deferred_order.is_some();
        let writable = target.filter(|_| !self.uncertain && !updating);
        let editable = current.is_some_and(|(row, col)| {
            !self.changes.deleted(row) && writable.is_some_and(|t| !t.columns[col].generated)
        });
        let multi = self.selection.count > 1;
        let dirty = self.dirty();
        let n = self.changes.len();
        bar(ui, TOOLBAR_HEIGHT, 6., p.bg, |ui| {
            let width = ui.available_width();
            let compact = width < 660.;
            ui.spacing_mut().item_spacing.x = 2.;
            if let Some(t) = target {
                let label = if compact {
                    String::new()
                } else if n == 0 {
                    "Salvar".into()
                } else {
                    format!("Salvar ({n})")
                };
                if ui
                    .add_enabled_ui(dirty && !self.uncertain, |ui| {
                        action(
                            ui,
                            Icon::Save,
                            &label,
                            if dirty { Kind::Primary } else { Kind::Plain },
                        )
                        .on_hover_text(
                            keys.tooltip(
                                Action::Save,
                                &format!("Salvar em {}.{}", t.schema, t.table),
                            ),
                        )
                        .clicked()
                    })
                    .inner
                {
                    self.review();
                }
                if ui
                    .add_enabled_ui(dirty, |ui| {
                        action(
                            ui,
                            Icon::Undo2,
                            if compact { "" } else { "Reverter" },
                            Kind::Plain,
                        )
                        .on_hover_text("Descartar as alterações da grade")
                        .clicked()
                    })
                    .inner
                {
                    self.intent = Some(Intent::Revert);
                }
                spacer(ui);
                if ui
                    .add_enabled_ui(writable.is_some(), |ui| {
                        tool(
                            ui,
                            Icon::Plus,
                            &keys.tooltip(Action::GridInsert, "Inserir linha"),
                        )
                    })
                    .inner
                {
                    self.intent = Some(Intent::Add(false));
                }
                if ui
                    .add_enabled_ui(writable.is_some() && current.is_some(), |ui| {
                        tool(
                            ui,
                            Icon::CopyPlus,
                            &keys.tooltip(
                                Action::GridDuplicate,
                                "Duplicar linhas selecionadas sem as chaves",
                            ),
                        )
                    })
                    .inner
                {
                    self.intent = Some(Intent::Add(true));
                }
                if ui
                    .add_enabled_ui(
                        writable.is_some()
                            && current.is_some()
                            && self.selection.axis != Axis::Column,
                        |ui| {
                            tool(
                                ui,
                                Icon::Trash2,
                                &keys.tooltip(Action::GridDelete, "Marcar ou desmarcar exclusão"),
                            )
                        },
                    )
                    .inner
                {
                    self.intent = Some(Intent::Delete);
                }
                spacer(ui);
                if ui
                    .add_enabled_ui(editable, |ui| {
                        let hint = if multi {
                            keys.tooltip(Action::GridEdit, "Preencher seleção")
                        } else {
                            keys.tooltip(Action::GridEditWindow, "Editar valor em janela")
                        };
                        tool(ui, Icon::Pencil, &hint)
                    })
                    .inner
                {
                    self.intent = Some(Intent::Edit(true));
                }
                if width > 510.
                    && ui
                        .add_enabled_ui(editable || (multi && writable.is_some()), |ui| {
                            tool(
                                ui,
                                Icon::CircleSlash,
                                &keys.tooltip(
                                    Action::GridNull,
                                    "Definir NULL nas células compatíveis",
                                ),
                            )
                        })
                        .inner
                {
                    self.intent = Some(Intent::Null);
                }
                self.footer_status(ui);
                if let Some(footer) = &mut footer {
                    (footer.leading)(ui);
                }
                if width > 800. && ui.available_width() > 370. {
                    spacer(ui);
                    let name = if multi {
                        format!(
                            "{} células · {} linhas · {} colunas",
                            self.selection.count,
                            self.selection.rows.len(),
                            self.selection.cols.len()
                        )
                    } else {
                        format!("{}.{}", t.schema, t.table)
                    };
                    let space = (ui.available_width() - 310.).clamp(60., 260.);
                    ui.add_sized(
                        [space, 24.],
                        egui::Label::new(RichText::new(&name).color(p.muted).size(12.)).truncate(),
                    )
                    .on_hover_text(name);
                }
            } else {
                let hint = reason.unwrap_or("Não foi possível identificar uma chave para edição.");
                ui.label(theme::icon(Icon::Lock, 13., p.muted))
                    .on_hover_text(hint);
                ui.label(RichText::new("Somente leitura").size(12.).color(p.muted))
                    .on_hover_text(hint);
                self.footer_status(ui);
                if let Some(footer) = &mut footer {
                    (footer.leading)(ui);
                }
                if width > 930. && ui.available_width() > 760. && hint.chars().count() < 76 {
                    spacer(ui);
                    ui.label(RichText::new(hint).size(12.).color(p.muted));
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(footer) = &footer {
                    (footer.trailing)(ui);
                }
                if updating {
                    ui.colored_label(
                        p.accent,
                        if self.sorting.is_some() {
                            "Ordenando…"
                        } else {
                            "Filtrando…"
                        },
                    );
                } else if tool(
                    ui,
                    Icon::Download,
                    &keys.tooltip(
                        Action::GridExport,
                        "Exportar CSV, TSV ou JSONL. Escolha as linhas carregadas ou leia em lotes.",
                    ),
                ) {
                    self.request = Some(GridRequest::Export(CsvScope::Visible));
                }
                if !updating
                    && ui.available_width() > 145.
                    && tool(ui, Icon::Copy, "Copiar grade com cabeçalhos")
                    && !set.columns.is_empty()
                {
                    ui.ctx().copy_text(clipboard::shared_tsv(
                        self,
                        set,
                        self.order.iter(),
                        0..=set.columns.len() - 1,
                        true,
                    ));
                }
                spacer(ui);
                if !self.search.is_empty() || self.exact.is_some() {
                    if tool(
                        ui,
                        Icon::X,
                        &keys.tooltip(Action::GridClearFilter, "Limpar filtros"),
                    ) {
                        self.intent = Some(Intent::Clear);
                    }
                    if !updating {
                        ui.colored_label(
                            p.accent,
                            format!("{}/{}", self.order.len(), set.rows.len()),
                        );
                    }
                }
                if let Some((col, value)) = &self.exact {
                    ui.label(theme::icon(Icon::ListFilter, 14., p.accent))
                        .on_hover_ui(|ui| {
                            ui.label(format!(
                                "{} = {}",
                                set.columns[*col],
                                self.shared(*col, value.as_deref()).unwrap_or("NULL")
                            ));
                        });
                }
                let reserved = if footer.is_some() { 145. } else { 14. };
                let response = ui
                    .add(
                        TextEdit::singleline(&mut self.search)
                            .id_salt("quick-filter")
                            .desired_width((ui.available_width() - reserved).clamp(50., 224.))
                            .hint_text("Filtrar linhas…"),
                    )
                    .on_hover_text(keys.tooltip(Action::GridFilter, "Filtrar linhas carregadas"));
                if response.changed() {
                    self.search_changed(ui.ctx(), set);
                }
                if ui.is_enabled()
                    && self.editor.is_none()
                    && self.detail_page.is_none()
                    && ui.memory(|m| m.top_modal_layer().is_none())
                    && !egui::Popup::is_any_open(ui.ctx())
                    && (self.has_focus(ui.ctx()) || ui.memory(|m| m.focused().is_none()))
                    && keys.consume(ui.ctx(), Action::GridFilter)
                {
                    response.request_focus();
                }
                if let Some(footer) = footer
                    && ui.available_width() >= 62.
                {
                    spacer(ui);
                    (footer.summary)(ui);
                }
            });
        });
    }

    pub(super) fn footer_status(&mut self, ui: &mut Ui) {
        if let Some(message) = &self.status {
            let (text, icon, color) = match message {
                Ok(text) => (text, Icon::CircleCheck, palette(ui).accent),
                Err(text) => (text, Icon::TriangleAlert, palette(ui).danger),
            };
            spacer(ui);
            if ui
                .add(egui::Button::new(theme::icon(icon, 16., color)).frame(false))
                .on_hover_text(text)
                .clicked()
            {
                self.status = None;
            }
        }
    }

    pub(super) fn cell_menu(
        &mut self,
        ui: &mut Ui,
        set: &ResultSet,
        target: Option<&GridTarget>,
        object_rows: bool,
    ) {
        let Some((r, c)) = self.cell() else { return };
        let keys = shortcuts::bindings(ui.ctx());
        let editable = target.is_some_and(|t| !t.columns[c].generated)
            && !self.changes.deleted(r)
            && !self.uncertain;
        ui.set_min_width(205.);
        ui.spacing_mut().interact_size.y = 22.;
        ui.spacing_mut().item_spacing.y = 2.;
        let item = |ui: &mut Ui, icon: Icon, label: &str, hint: &str| {
            let button = egui::Button::new((
                theme::icon(icon, 14., palette(ui).muted),
                RichText::new(label).size(13.),
            ))
            .shortcut_text(hint);
            if ui.add(button).clicked() {
                ui.close();
                true
            } else {
                false
            }
        };
        let multi = self.selection.count > 1;
        if multi {
            ui.strong(format!(
                "{} células em {} linhas",
                self.selection.count,
                self.selection.rows.len()
            ));
            ui.separator();
        }
        if editable {
            if item(
                ui,
                Icon::Pencil,
                if multi {
                    "Preencher seleção"
                } else {
                    "Editar célula"
                },
                keys.hint(Action::GridEdit),
            ) {
                self.intent = Some(Intent::Edit(false));
            }
            if !multi
                && item(
                    ui,
                    Icon::FileText,
                    "Editar em janela",
                    keys.hint(Action::GridEditWindow),
                )
            {
                self.intent = Some(Intent::Edit(true));
            }
        }
        if editable || (multi && target.is_some() && !self.uncertain) {
            if item(
                ui,
                Icon::CircleSlash,
                "Definir NULL",
                keys.hint(Action::GridNull),
            ) {
                self.intent = Some(Intent::Null);
            }
            if item(
                ui,
                Icon::Undo2,
                "Restaurar seleção",
                keys.hint(Action::GridReset),
            ) {
                self.intent = Some(Intent::Reset);
            }
            ui.separator();
        }
        if item(ui, Icon::Eye, "Ver conteúdo", keys.hint(Action::GridView)) {
            self.detail_page = Some(0);
        }
        if item(ui, Icon::Copy, "Copiar", "Ctrl+C") {
            self.copy_selection(ui, set, false);
        }
        if item(
            ui,
            Icon::Table2,
            "Copiar com cabeçalhos",
            keys.hint(Action::GridCopyHeaders),
        ) {
            self.copy_selection(ui, set, true);
        }
        if item(
            ui,
            Icon::Download,
            "Exportar seleção em CSV, TSV ou JSONL",
            "",
        ) {
            self.request = Some(GridRequest::Export(CsvScope::Selection));
        }
        if item(
            ui,
            Icon::Rows3,
            "Copiar linhas",
            keys.hint(Action::GridCopyRows),
        ) {
            self.copy_rows(ui, set);
        }
        if editable && item(ui, Icon::ClipboardPaste, "Colar", "Ctrl+V") {
            self.reveal = true;
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        ui.separator();
        if object_rows {
            if item(ui, Icon::FileCode, "Gerar DDL", "") {
                let rows = self.selection.rows.iter().map(|&i| self.order.row(i));
                self.request = Some(GridRequest::GenerateDdl(rows.collect()));
            }
            ui.separator();
        }
        if !self.is_masked(c)
            && item(
                ui,
                Icon::ListFilter,
                "Filtrar por este valor",
                keys.hint(Action::GridMatch),
            )
        {
            self.intent = Some(Intent::Match);
        }
        if (self.exact.is_some() || !self.search.is_empty() || self.has_report_filter())
            && item(
                ui,
                Icon::X,
                "Limpar filtros",
                keys.hint(Action::GridClearFilter),
            )
        {
            self.intent = Some(Intent::Clear);
        }
        if target.is_some() && !self.uncertain {
            ui.separator();
            if item(
                ui,
                Icon::Plus,
                "Inserir linha",
                keys.hint(Action::GridInsert),
            ) {
                self.intent = Some(Intent::Add(false));
            }
            if item(
                ui,
                Icon::CopyPlus,
                "Duplicar linhas",
                keys.hint(Action::GridDuplicate),
            ) {
                self.intent = Some(Intent::Add(true));
            }
            let label = if self.changes.deleted(r) {
                "Desfazer exclusão"
            } else {
                "Excluir linha(s)"
            };
            if self.selection.axis != Axis::Column
                && item(ui, Icon::Trash2, label, keys.hint(Action::GridDelete))
            {
                self.intent = Some(Intent::Delete);
            }
        }
    }

    fn copy_selection(&self, ui: &Ui, set: &ResultSet, headers: bool) {
        if self.selected.is_some() {
            ui.ctx().copy_text(self.selection_text(set, headers, '\t'));
        }
    }

    fn copy_rows(&self, ui: &Ui, set: &ResultSet) {
        let rows = self.selection.rows.iter().map(|&i| self.order.row(i));
        ui.ctx().copy_text(clipboard::shared_tsv(
            self,
            set,
            rows,
            0..=set.columns.len() - 1,
            false,
        ));
    }

    pub(super) fn shortcuts(
        &mut self,
        ui: &Ui,
        set: &ResultSet,
        target: Option<&GridTarget>,
        row_action: &mut dyn FnMut(usize, usize, RowAction) -> bool,
    ) -> bool {
        use Action::*;
        let keys = shortcuts::bindings(ui.ctx());
        let command = keys.consume_group(ui.ctx(), shortcuts::Group::Grid);
        match command {
            Some(GridSelectAll) => self.select_all(),
            Some(GridExport) => self.request = Some(GridRequest::Export(CsvScope::Visible)),
            Some(GridInsert) if target.is_some() => self.intent = Some(Intent::Add(false)),
            Some(GridClearFilter)
                if self.exact.is_some() || !self.search.is_empty() || self.has_report_filter() =>
            {
                self.intent = Some(Intent::Clear)
            }
            Some(GridView) if self.cell().is_some() => self.detail_page = Some(0),
            Some(GridCopyRows) if self.cell().is_some() => self.copy_rows(ui, set),
            Some(GridMatch) if self.cell().is_some_and(|(_, col)| !self.is_masked(col)) => {
                self.intent = Some(Intent::Match)
            }
            _ => return self.cell_shortcut(ui, set, target, command, row_action),
        }
        true
    }

    fn cell_shortcut(
        &mut self,
        ui: &Ui,
        set: &ResultSet,
        target: Option<&GridTarget>,
        command: Option<Action>,
        row_action: &mut dyn FnMut(usize, usize, RowAction) -> bool,
    ) -> bool {
        use Action::*;
        let Some((row, col)) = self.cell() else {
            return false;
        };
        let enter = command.is_none() && ui.input(|i| i.events.iter().any(|e| {
            matches!(e, Event::Key { key: Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none())
        }));
        if target.is_none() {
            let inspector = match command {
                Some(GridEdit) => Some(RowAction::Rename),
                Some(GridDelete) => Some(RowAction::Delete),
                _ if enter && self.opens_column(col, set.rows[row][col].as_deref()) => {
                    Some(RowAction::Open)
                }
                _ => None,
            };
            if inspector.is_some_and(|action| row_action(row, col, action)) {
                return true;
            }
        }
        if enter || matches!(command, Some(GridEdit | GridEditWindow)) {
            if target.is_none_or(|t| t.columns[col].generated) || self.changes.deleted(row) {
                self.detail_page = Some(0);
            } else {
                self.intent = Some(Intent::Edit(command == Some(GridEditWindow)));
            }
            return true;
        }
        if command == Some(GridCopyHeaders) || ui.input(|i| i.events.contains(&Event::Copy)) {
            self.copy_selection(ui, set, command == Some(GridCopyHeaders));
            return true;
        }
        let Some(target) = target else { return false };
        // Reuse the same local intents and write review as the toolbar.
        self.intent = Some(match command {
            Some(GridToggle) if super::toggle_type(&target.columns[col].data_type) => {
                Intent::Toggle
            }
            Some(GridDelete) => Intent::Delete,
            Some(GridNull) => Intent::Null,
            Some(GridDuplicate) => Intent::Add(true),
            Some(GridReset) => Intent::Reset,
            _ => {
                let Some(text) = ui.input(|i| {
                    i.events.iter().find_map(|event| match event {
                        Event::Paste(text) => Some(text.clone()),
                        _ => None,
                    })
                }) else {
                    return false;
                };
                Intent::Paste(text)
            }
        });
        true
    }
}

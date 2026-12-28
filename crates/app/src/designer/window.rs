use super::*;
use egui::{
    Align, ComboBox, Frame, Label, Layout, RichText, ScrollArea, TextEdit, Ui, UiBuilder, vec2,
};
use ui::{Kind, action, palette, tool};

pub(super) enum Intent {
    None,
    Apply,
    Connect,
    Editor(String),
    Stop,
    Close,
}

impl Designer {
    fn heading(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let k = self.spec.kind;
        if matches!(k, "MAINTENANCE" | "ALTER" | "DROP" | "RENAME") {
            return;
        }
        let width = ui.available_width();
        let fixed = self.spec.parent.is_some();
        let oracle = matches!(self.form, Form::Oracle(_));
        let select_table = k == "INDEX" || (oracle && k == "TRIGGER");
        if fixed {
            ui.horizontal(|ui| {
                ui.label(theme::icon(Icon::Table2, 14., palette(ui).muted));
                ui.label(
                    RichText::new(format!("{}.{}", self.schema, self.relation))
                        .font(theme::bold(13.)),
                );
            });
        }
        ui.horizontal(|ui| {
            if !fixed && self.spec.schema.is_some() {
                ui.label("Esquema");
                let before = self.schema.clone();
                ComboBox::from_id_salt("design-schema")
                    .width((width * 0.23).min(186.))
                    .truncate()
                    .selected_text(&self.schema)
                    .show_ui(ui, |ui| {
                        for s in &catalog.schemas {
                            ui.selectable_value(&mut self.schema, s.name.clone(), &s.name);
                        }
                    });
                if before != self.schema && select_table {
                    self.relation.clear();
                }
            }
            if oracle && matches!(k, "EDIT COLUMN" | "EDIT TABLE") {
                if k == "EDIT COLUMN" {
                    ui.label(format!("Coluna  ·  {}", self.name));
                }
                return;
            }
            ui.label("Nome");
            if k == "EXTENSION"
                && let Some(options) = catalog.sections.get("Extensões disponíveis")
            {
                ComboBox::from_id_salt("extension")
                    .width(ui.available_width() - 8.)
                    .truncate()
                    .selected_text(if self.name.is_empty() {
                        "Escolha uma extensão"
                    } else {
                        &self.name
                    })
                    .show_ui(ui, |ui| {
                        for name in options {
                            ui.selectable_value(&mut self.name, name.clone(), name);
                        }
                    });
            } else {
                let suggest = matches!(self.form, Form::Relation(_)) && !self.relation.is_empty();
                let input = TextEdit::singleline(&mut self.name)
                    .id_salt("object-name")
                    .desired_width(ui.available_width() - if suggest { 40. } else { 0. })
                    .hint_text(match k {
                        "TABLE" => "Ex. pedidos",
                        "DATABASE" => "Ex. loja",
                        "COLUMN" => "Ex. cliente_id",
                        "SCHEMA" => "Ex. vendas",
                        "INDEX" => "Ex. idx_pedidos_cliente",
                        "FOREIGN KEY" => "Ex. fk_pedidos_cliente",
                        "TRIGGER" => "Ex. atualizar_pedido",
                        _ => "Nome do objeto",
                    });
                let resp = ui.add(input);
                if self.first {
                    resp.request_focus();
                }
                if suggest
                    && tool(ui, Icon::Wand, "Sugerir nome usando a tabela e as colunas")
                    && let Form::Relation(form) = &self.form
                {
                    self.name = form.suggest(k, &self.relation);
                }
            }
        });
        if !fixed && select_table {
            ui.horizontal(|ui| {
                ui.label("Tabela");
                let before = self.relation.clone();
                ComboBox::from_id_salt("index-table")
                    .width(240.)
                    .truncate()
                    .selected_text(if self.relation.is_empty() {
                        "Selecione a tabela"
                    } else {
                        &self.relation
                    })
                    .show_ui(ui, |ui| {
                        for obj in catalog
                            .schemas
                            .iter()
                            .filter(|s| s.name == self.schema)
                            .flat_map(|s| &s.objects)
                            .filter(|o| {
                                o.kind == database::ObjectKind::Table
                                    || (k == "INDEX"
                                        && o.kind == database::ObjectKind::MaterializedView)
                            })
                        {
                            ui.selectable_value(&mut self.relation, obj.name.clone(), &obj.name);
                        }
                    });
                if before != self.relation {
                    if let Form::Oracle(form) = &mut self.form {
                        form.reset_selection();
                    } else {
                        self.form = Form::Relation(Box::new(RelationForm::new(k)));
                    }
                }
            });
        }
        ui.separator();
    }

    fn body(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let k = self.spec.kind;
        self.heading(ui, catalog);
        let cols = if matches!(self.form, Form::Relation(_)) {
            self.columns(catalog)
        } else {
            vec![]
        };
        let parent = self.parent(catalog);
        let block = primary_block(parent);
        if catalog.engine == Engine::Oracle {
            ui.colored_label(palette(ui).warning, "O Oracle pode confirmar transações pendentes ao executar DDL. Confira a prévia antes de salvar.");
        }
        match &mut self.form {
            Form::Oracle(form) => form.show(ui, &self.spec, catalog, &self.schema, &self.relation),
            Form::Properties(form) => form.show(ui, catalog),
            Form::Table(table) => {
                table.pk_block = block;
                table.foreign =
                    parent.is_some_and(|o| o.kind == database::ObjectKind::ForeignTable);
                table.show(ui, catalog);
            }
            Form::Alter(form) => form.show(ui, catalog),
            Form::Component(form) => form.show(ui, catalog),
            Form::Change(change) => {
                ui.label(RichText::new(&change.target).font(theme::bold(14.)));
                if let Some(name) = &mut change.new_name {
                    ui.label("Novo nome");
                    let input = ui.add(TextEdit::singleline(name).desired_width(f32::INFINITY));
                    if self.first {
                        input.request_focus();
                        let mut state =
                            TextEdit::load_state(ui.ctx(), input.id).unwrap_or_default();
                        state
                            .cursor
                            .set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::new(0),
                                egui::text::CCursor::new(name.chars().count()),
                            )));
                        state.store(ui.ctx(), input.id);
                    }
                } else {
                    ui.colored_label(palette(ui).danger, "A exclusão pode remover dados permanentemente. Confira o destino antes de confirmar.");
                }
                if change.database {
                    ui.colored_label(palette(ui).warning, "Para alterar o banco em uso, abra o SQL em uma conexão com outro banco do mesmo servidor e desconecte o banco de destino.");
                }
                if let Ok(sql) = change.sql() {
                    if sql.starts_with("DROP SUBSCRIPTION ") {
                        ui.colored_label(palette(ui).warning,"A exclusão da assinatura pode remover o slot de replicação no servidor de origem.");
                    }
                    render_sql(ui, &sql);
                }
            }
            Form::Relation(form) => {
                form.pk_block = block;
                if self.relation.is_empty() {
                    ui.label("Escolha a tabela para listar as colunas.");
                } else {
                    form.show(ui, k, catalog, &self.schema, &self.relation, &cols);
                }
            }
            Form::General(form) => form.show(ui, k, catalog, &self.schema, &self.relation),
            Form::Maintenance(sql) => {
                if sql.starts_with("TRUNCATE") {
                    ui.colored_label(
                        palette(ui).danger,
                        "Todos os registros desta tabela serão removidos.",
                    );
                } else if sql.starts_with("VACUUM") || sql.starts_with("REINDEX (VERBOSE) DATABASE")
                {
                    ui.label("Execute fora de uma transação.");
                }
                if sql.starts_with("REINDEX") {
                    ui.label("A reconstrução pode bloquear gravações até terminar.");
                }
                render_sql(ui, sql);
            }
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        path: &str,
        catalog: &Catalog,
        connected: bool,
        ready: bool,
    ) -> Intent {
        let p = palette(ui);
        let mut intent = Intent::None;
        let k = self.spec.kind;
        let tool_action = matches!(&self.form, Form::Maintenance(_) | Form::Change(_));
        let title =
            if self.source.is_some() || matches!(k, "EDIT COLUMN" | "EDIT TABLE" | "MAINTENANCE") {
                self.title().to_owned()
            } else if k == "TABLE" {
                "Propriedades".to_owned()
            } else {
                format!("Criar {}", self.title().to_lowercase())
            };
        ui.spacing_mut().item_spacing.y = 0.;
        ui::bar(ui, 36., 6., p.bg, |ui| {
            if action(
                ui,
                if k == "TABLE" {
                    Icon::ListTree
                } else {
                    self.icon()
                },
                &title,
                if !self.preview {
                    Kind::Selected
                } else {
                    Kind::Plain
                },
            )
            .clicked()
            {
                self.preview = false;
            }
            if !tool_action
                && action(
                    ui,
                    Icon::FileCode,
                    "Prévia SQL",
                    if self.preview {
                        Kind::Selected
                    } else {
                        Kind::Plain
                    },
                )
                .clicked()
            {
                self.preview = true;
            }
            if ui.available_width() > 50. {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.add(Label::new(RichText::new(path).size(12.).color(p.muted)).truncate())
                        .on_hover_text(path);
                });
            }
        });
        let mut rect = ui.available_rect_before_wrap();
        ui.allocate_space(rect.size());
        let bottom = rect.max.y;
        rect.max.y -= 38. + if self.error.is_some() { 46. } else { 0. };
        let mut content = ui.new_child(UiBuilder::new().max_rect(rect));
        content.set_clip_rect(rect.intersect(ui.clip_rect()));
        if self.phase != Phase::Draft {
            content.disable();
        }
        let previous =
            (self.error.is_some() && self.phase == Phase::Draft).then(|| self.sql(catalog));
        if matches!(self.form, Form::Table(_)) && k == "TABLE" && !self.preview {
            self.new_table_ui(&mut content, catalog);
        } else {
            ScrollArea::both()
                .id_salt(("object-form", self.preview))
                .auto_shrink([false; 2])
                .show(&mut content, |ui| {
                    Frame::NONE.inner_margin(12.).show(ui, |ui| {
                        ui.set_width(
                            ui.available_width()
                                .clamp(450., if self.preview { 1400. } else { 900. }),
                        );
                        ui.spacing_mut().item_spacing = vec2(7., 8.);
                        if self.preview {
                            match self.sql(catalog) {
                                Ok(sql) => render_sql(ui, &sql),
                                Err(msg) => {
                                    ui.colored_label(p.warning, msg);
                                }
                            }
                        } else {
                            self.body(ui, catalog);
                        }
                    });
                });
        }
        if !self.preview {
            self.first = false;
        }
        let sql = self.sql(catalog);
        if previous.is_some_and(|before| before != sql) {
            self.error = None;
            ui.ctx().request_repaint();
        }
        let mut footer =
            ui.new_child(UiBuilder::new().max_rect(rect.with_min_y(rect.max.y).with_max_y(bottom)));
        let ui = &mut footer;
        if let Some(err) = self.error.as_ref() {
            ui::bar(ui, 46., 9., p.subtle, |ui| {
                if tool(ui, Icon::Copy, "Copiar mensagem") {
                    ui.ctx().copy_text(err.clone());
                }
                ScrollArea::vertical()
                    .id_salt("save-error")
                    .min_scrolled_height(16.)
                    .max_height(42.)
                    .show(ui, |ui| {
                        ui.add(
                            Label::new(RichText::new(err).size(12.).color(p.danger))
                                .wrap()
                                .selectable(true),
                        );
                    });
            });
        }
        ui::bar(ui, 38., 7., p.subtle, |ui| {
            if self.pending() {
                ui.spinner();
                ui.colored_label(
                    p.accent,
                    if self.phase == Phase::Refreshing {
                        "Atualizando catálogo…"
                    } else {
                        "Aplicando alterações…"
                    },
                );
                if self.phase == Phase::Running
                    && !self.stop_requested
                    && action(ui, Icon::Square, "Interromper", Kind::Outline).clicked()
                {
                    intent = Intent::Stop;
                }
                return;
            }
            if !connected && action(ui, Icon::Plug, "Conectar", Kind::Outline).clicked() {
                intent = Intent::Connect;
            }
            if !self.other_database() && self.phase == Phase::Draft && connected {
                let (label, icon, kind) = match k {
                    "DROP" => ("Excluir", Icon::Trash2, Kind::Danger),
                    "MAINTENANCE" => ("Executar", Icon::Check, Kind::Primary),
                    "RENAME" => ("Renomear", Icon::Pencil, Kind::Primary),
                    _ => ("Salvar", Icon::Save, Kind::Primary),
                };
                let reason = if !ready {
                    "Aguarde a conexão ficar disponível."
                } else if let Err(e) = &sql {
                    e.as_str()
                } else if self.shortcut_save() {
                    "Salvar alterações  ·  Ctrl+S"
                } else {
                    label
                };
                if ui
                    .add_enabled_ui(ready && sql.is_ok(), |ui| action(ui, icon, label, kind))
                    .inner
                    .on_disabled_hover_text(reason)
                    .on_hover_text(reason)
                    .clicked()
                {
                    intent = Intent::Apply;
                }
            }
            if action(
                ui,
                Icon::Undo2,
                if tool_action {
                    "Cancelar"
                } else if self.phase == Phase::Uncertain {
                    "Fechar"
                } else {
                    "Reverter"
                },
                Kind::Plain,
            )
            .clicked()
            {
                intent = Intent::Close;
            }
            if let Ok(statement) = &sql {
                ui::spacer(ui);
                if action(ui, Icon::SquareTerminal, "Abrir SQL", Kind::Plain).clicked() {
                    intent = Intent::Editor(statement.clone());
                }
                if tool(ui, Icon::Copy, "Copiar SQL") {
                    ui.ctx().copy_text(statement.clone());
                }
            } else if let Err(err) = &sql
                && !self.preview
                && !matches!(&self.form, Form::Table(t) if t.shows_inline(catalog, err))
                && (!self.name.is_empty() || self.source.is_some())
            {
                ui.add(Label::new(RichText::new(err).size(12.).color(p.muted)).truncate())
                    .on_hover_text(err);
            }
        });
        if tool_action && !self.pending() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            intent = Intent::Close;
        }
        intent
    }
}

impl App {
    pub(crate) fn design_workspace(&mut self, ui: &mut Ui) {
        let Some(tab) = self.tab() else { return };
        let tab_id = tab.id;
        let id = tab.connection.unwrap();
        let connected = self.connection(Some(id)).is_some_and(|c| c.live.is_some());
        let split = tab.object.is_some() && ui.available_width() >= 900.;
        let draw = |ui: &mut Ui| {
            let conn = self.connections.iter().find(|c| c.id == id).unwrap();
            let profile = &conn.profile;
            let live = conn.live.as_ref();
            let empty = Catalog {
                engine: profile.engine,
                oracle_legacy: profile.oracle_legacy,
                ..Default::default()
            };
            let catalog = live.map_or(&empty, |l| &l.catalog);
            let tab = self.tabs.iter_mut().find(|t| t.id == tab_id).unwrap();
            let ready = live.is_some_and(|l| !l.busy()) && !tab.running();
            let form = tab.design.as_mut().unwrap();
            let mut path = format!("{}  /  {}", profile.name, profile.database);
            if let Some(location) = form
                .source
                .as_ref()
                .map(|s| &s.path)
                .or_else(|| form.spec.schema.as_ref().map(|_| &form.schema))
            {
                path.push_str("  /  ");
                path.push_str(location);
            }
            let intent = ui
                .push_id(form.instance, |ui| {
                    form.show(ui, &path, catalog, connected, ready)
                })
                .inner;
            if tab.object.is_none() && form.spec.kind != "MAINTENANCE" {
                if form.name.is_empty() {
                    tab.name = format!("Criar {}", form.title().to_lowercase());
                } else if tab.name != form.name {
                    tab.name.clone_from(&form.name);
                }
            }
            intent
        };
        let intent = if split {
            let width = ui.available_width();
            egui::Panel::right(egui::Id::unique(("object-edit", tab_id)))
                .frame(Frame::NONE.fill(palette(ui).surface))
                .resizable(true)
                .default_size((width * 0.48).clamp(490., 690.))
                .size_range(480.0..=(width - 380.).max(480.))
                .show_separator_line(true)
                .show(ui, draw)
                .inner
        } else {
            let mut draw = draw;
            draw(ui)
        };
        if split {
            self.object_workspace(ui);
        }
        if self.active != Some(tab_id) {
            return;
        }
        match intent {
            Intent::Apply => self.save_design(true),
            Intent::Close => self.revert_design(),
            Intent::Stop => self.stop_design(),
            Intent::Connect => {
                self.connect(id);
            }
            Intent::Editor(sql) => {
                let form = self.tab().unwrap().design.as_ref().unwrap();
                let title = form.title().to_owned();
                let sql = if form.other_database() {
                    format!(
                        "-- Selecione outro banco do mesmo servidor e desconecte o banco de destino.\n{sql}"
                    )
                } else {
                    sql
                };
                self.new_tab(Some(title), sql, Some(id));
                self.tab_mut().unwrap().refresh_after_success = true;
            }
            Intent::None => {}
        }
    }
}

fn render_sql(ui: &mut Ui, sql: &str) {
    Frame::NONE
        .fill(palette(ui).subtle)
        .corner_radius(5)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.add(
                Label::new(RichText::new(sql).font(theme::script_font()))
                    .wrap()
                    .selectable(true),
            );
        });
}

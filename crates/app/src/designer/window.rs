use super::*;
use egui::{
    Align, Color32, ComboBox, FontId, Frame, Label, Layout, Margin, RichText, ScrollArea, Stroke,
    TextEdit, TextStyle, Ui, UiBuilder, vec2,
};
use ui::{Kind, action, palette, tool};

const FOOTER_HEIGHT: f32 = 54.;
const STATUS_HEIGHT: f32 = 48.;

pub(super) fn section(ui: &mut Ui, title: &str) {
    ui.add_space(2.);
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.;
        ui.separator();
        ui.label(RichText::new(title).font(theme::bold(15.)));
    });
}

pub(super) fn field<R>(ui: &mut Ui, label: &str, contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 5.;
        ui.label(RichText::new(label).font(theme::bold(13.)));
        contents(ui)
    })
    .inner
}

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
        let fixed = self.spec.parent.is_some();
        let oracle = matches!(self.form, Form::Oracle(_));
        let mysql = matches!(self.form, Form::MySql(_));
        let mssql = matches!(self.form, Form::SqlServer(_));
        let select_table = k == "INDEX" || ((oracle || mysql || mssql) && k == "TRIGGER");
        let global = (mysql && k == "DATABASE") || (mssql && matches!(k, "DATABASE" | "SCHEMA"));
        if !fixed && self.spec.schema.is_some() && !global {
            let before = self.schema.clone();
            field(ui, "Esquema", |ui| {
                ComboBox::from_id_salt("design-schema")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(&self.schema)
                    .show_ui(ui, |ui| {
                        for s in &catalog.schemas {
                            ui.selectable_value(&mut self.schema, s.name.clone(), &s.name);
                        }
                    });
            });
            if before != self.schema && select_table {
                self.relation.clear();
            }
        }
        if !fixed && select_table {
            let before = self.relation.clone();
            field(ui, "Tabela", |ui| {
                ComboBox::from_id_salt("index-table")
                    .width(ui.available_width())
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
            });
            if before != self.relation {
                if let Form::Oracle(form) = &mut self.form {
                    form.reset_selection();
                } else if let Form::MySql(form) = &mut self.form {
                    form.selected.clear();
                } else if let Form::SqlServer(form) = &mut self.form {
                    form.reset_selection();
                } else {
                    self.form = Form::Relation(Box::new(RelationForm::new(k)));
                }
            }
        }
        if (oracle || mysql || mssql) && matches!(k, "EDIT COLUMN" | "EDIT TABLE") {
            return;
        }
        if k == "EXTENSION"
            && let Some(options) = catalog.sections.get("Extensões disponíveis")
        {
            field(ui, "Extensão", |ui| {
                ComboBox::from_id_salt("extension")
                    .width(ui.available_width())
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
            });
            return;
        }
        let label = if matches!(k, "COLUMN" | "EDIT COLUMN") {
            "Nome da coluna"
        } else {
            "Nome"
        };
        field(ui, label, |ui| {
            ui.horizontal(|ui| {
                let suggest = matches!(self.form, Form::Relation(_)) && !self.relation.is_empty();
                let input = TextEdit::singleline(&mut self.name)
                    .id_salt("object-name")
                    .min_size(vec2(0., ui.spacing().interact_size.y))
                    .desired_width(if suggest {
                        (ui.available_width() - 38.).max(1.)
                    } else {
                        f32::INFINITY
                    })
                    .hint_text(match k {
                        "TABLE" => "Ex. pedidos",
                        "DATABASE" => "Ex. loja",
                        "COLUMN" => "Ex. cliente_id",
                        "SCHEMA" => "Ex. vendas",
                        "INDEX" => "Ex. idx_pedidos_cliente",
                        "FOREIGN KEY" => "Ex. fk_pedidos_cliente",
                        "TRIGGER" => "Ex. atualizar_pedido",
                        _ => "",
                    });
                let response = ui.add(input);
                if self.first {
                    response.request_focus();
                }
                if suggest
                    && tool(ui, Icon::Wand, "Sugerir nome usando a tabela e as colunas")
                    && let Form::Relation(form) = &self.form
                {
                    self.name = form.suggest(k, &self.relation);
                }
            });
        });
    }

    fn body(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let k = self.spec.kind;
        if catalog.engine == Engine::MySql {
            callout(
                ui,
                "O DDL do MySQL faz commit implícito. Conclua transações pendentes e confira a prévia SQL antes de aplicar.",
                palette(ui).warning,
            );
        }
        if catalog.engine == Engine::Oracle {
            callout(
                ui,
                "O Oracle pode confirmar transações pendentes ao executar DDL. Confira o SQL antes de salvar.",
                palette(ui).warning,
            );
        }
        self.heading(ui, catalog);
        let cols = if matches!(self.form, Form::Relation(_)) {
            self.columns(catalog)
        } else {
            vec![]
        };
        let parent = self.parent(catalog);
        let block = primary_block(parent);
        match &mut self.form {
            Form::SqlServer(form) => {
                form.show(ui, &self.spec, catalog, &self.schema, &self.relation)
            }
            Form::Oracle(form) => form.show(ui, &self.spec, catalog, &self.schema, &self.relation),
            Form::MySql(form) => form.show(ui, &self.spec, catalog, &self.schema, &self.relation),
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
                field(ui, "Objeto", |ui| {
                    ui.add(Label::new(RichText::new(&change.target).monospace()).wrap());
                });
                if let Some(name) = &mut change.new_name {
                    let input = field(ui, "Novo nome", |ui| {
                        ui.add(
                            TextEdit::singleline(name)
                                .min_size(vec2(0., ui.spacing().interact_size.y))
                                .desired_width(f32::INFINITY),
                        )
                    });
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
                    callout(
                        ui,
                        "A exclusão pode remover dados permanentemente. Confira o destino antes de confirmar.",
                        palette(ui).danger,
                    );
                }
                if change.database {
                    callout(
                        ui,
                        "Para alterar o banco em uso, abra o SQL em uma conexão com outro banco do mesmo servidor e desconecte o banco de destino.",
                        palette(ui).warning,
                    );
                }
                if let Ok(sql) = change.sql() {
                    if sql.starts_with("DROP SUBSCRIPTION ") {
                        callout(
                            ui,
                            "A exclusão da assinatura pode remover o slot de replicação no servidor de origem.",
                            palette(ui).warning,
                        );
                    }
                    section(ui, "SQL da operação");
                    render_sql(ui, &sql, catalog.engine);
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
                    callout(
                        ui,
                        "Todos os registros desta tabela serão removidos.",
                        palette(ui).danger,
                    );
                } else if sql.starts_with("VACUUM") || sql.starts_with("REINDEX (VERBOSE) DATABASE")
                {
                    callout(ui, "Execute fora de uma transação.", palette(ui).warning);
                }
                if sql.starts_with("REINDEX") {
                    callout(
                        ui,
                        "A reconstrução pode bloquear gravações até terminar.",
                        palette(ui).warning,
                    );
                }
                section(ui, "SQL da operação");
                render_sql(ui, sql, catalog.engine);
            }
        }
    }

    fn header(&mut self, ui: &mut Ui, connection: &str, tool_action: bool) {
        let p = palette(ui);
        let title = if self.source.is_some()
            || matches!(
                self.spec.kind,
                "EDIT COLUMN" | "EDIT TABLE" | "MAINTENANCE" | "DROP" | "RENAME"
            ) {
            self.title().to_owned()
        } else {
            format!("Criar {}", self.title().to_lowercase())
        };
        let target = if let Some(source) = &self.source {
            Some(source.path.clone())
        } else if self.spec.parent.is_some() {
            let mut target = format!("{}.{}", self.schema, self.relation);
            if self.spec.kind == "EDIT COLUMN"
                && let Some(column) = &self.spec.column
            {
                target.push('.');
                target.push_str(&column.name);
            }
            Some(target)
        } else {
            None
        };
        let header = Frame::NONE
            .fill(p.bg)
            .inner_margin(Margin::symmetric(16, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing = vec2(10., 5.);
                ui.horizontal(|ui| {
                    let color = if self.spec.kind == "DROP" {
                        p.danger
                    } else {
                        p.accent
                    };
                    Frame::NONE
                        .fill(p.subtle.lerp_to_gamma(color, 0.10))
                        .corner_radius(6)
                        .inner_margin(8)
                        .show(ui, |ui| {
                            ui.label(theme::icon(self.icon(), 19., color));
                        });
                    ui.vertical(|ui| {
                        ui.add(Label::new(RichText::new(title).font(theme::bold(19.))).truncate());
                        ui.add(
                            Label::new(RichText::new(connection).size(12.).color(p.muted))
                                .truncate(),
                        )
                        .on_hover_text(connection);
                    });
                });
                if let Some(target) = target {
                    ui.add(Label::new(RichText::new(&target).size(13.)).truncate())
                        .on_hover_text(target);
                }
            })
            .response;
        if tool_action {
            ui::hline(ui, header.rect);
            return;
        }
        let row = ui.available_rect_before_wrap();
        ui::bar(ui, 38., 16., p.bg, |ui| {
            ui.spacing_mut().interact_size.y = 30.;
            let selected = self.preview;
            for (preview, icon, label) in [
                (false, Icon::ListChecks, "Formulário"),
                (true, Icon::FileCode, "Prévia SQL"),
            ] {
                let kind = if selected == preview {
                    Kind::Selected
                } else {
                    Kind::Plain
                };
                if action(ui, icon, label, kind).clicked() {
                    self.preview = preview;
                }
            }
        });
        ui::hline(ui, row.with_max_y(row.top() + 38.));
    }

    fn status<'a>(
        &'a self,
        sql: &'a Result<String, String>,
        catalog: &Catalog,
        connected: bool,
        ready: bool,
    ) -> Option<(&'a str, bool)> {
        if let Some(error) = self.error.as_deref() {
            return Some((error, true));
        }
        if self.pending() {
            return None;
        }
        if !connected {
            return Some(("Conecte ao banco para aplicar alterações.", false));
        }
        if !ready && self.phase == Phase::Draft {
            return Some(("Aguarde a conexão ficar disponível.", false));
        }
        let err = sql.as_ref().err()?;
        if self.preview
            || matches!(&self.form, Form::Table(t) if t.shows_inline(catalog, err))
            || (self.name.is_empty()
                && self.source.is_none()
                && !matches!(&self.form, Form::Change(_)))
        {
            return None;
        }
        Some((err, false))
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
        let k = self.spec.kind;
        let tool_action = matches!(&self.form, Form::Maintenance(_) | Form::Change(_));
        ui.spacing_mut().item_spacing.y = 0.;
        self.header(ui, path, tool_action);

        let previous = self.error.is_some().then(|| self.sql(catalog));
        let status_id = ui.make_persistent_id("design-status-visible");
        let show_status = self.error.is_some()
            || ui.data(|data| data.get_temp::<bool>(status_id).unwrap_or_default());
        let footer_height = FOOTER_HEIGHT + if show_status { STATUS_HEIGHT } else { 0. };
        let area = ui.available_rect_before_wrap();
        ui.allocate_space(area.size());
        let body_rect = area.with_max_y((area.bottom() - footer_height).max(area.top()));
        let mut content = ui.new_child(UiBuilder::new().max_rect(body_rect));
        content.set_clip_rect(body_rect.intersect(ui.clip_rect()));
        if self.phase != Phase::Draft {
            content.disable();
        }
        let preview_sql = self.preview.then(|| {
            previous
                .as_ref()
                .cloned()
                .unwrap_or_else(|| self.sql(catalog))
        });
        if matches!(self.form, Form::Table(_)) && k == "TABLE" && !self.preview {
            self.new_table_ui(&mut content, catalog);
        } else {
            let scroll = &mut content.spacing_mut().scroll;
            scroll.floating = true;
            scroll.floating_width = 4.;
            scroll.dormant_handle_opacity = 0.40;
            scroll.active_handle_opacity = 0.62;
            ScrollArea::both()
                .id_salt(("object-form", self.preview))
                .auto_shrink([false; 2])
                .show(&mut content, |ui| {
                    Frame::NONE
                        .inner_margin(Margin::symmetric(18, 14))
                        .show(ui, |ui| {
                            ui.set_width(
                                ui.available_width()
                                    .min(if self.preview { 1160. } else { 760. })
                                    .max(1.),
                            );
                            let style = ui.style_mut();
                            style.spacing.item_spacing = vec2(8., 8.);
                            style.spacing.interact_size.y = 30.;
                            for role in [TextStyle::Body, TextStyle::Button] {
                                style.text_styles.insert(role, FontId::proportional(14.));
                            }
                            if let Some(preview_sql) = &preview_sql {
                                match preview_sql {
                                    Ok(sql) => render_sql(ui, sql, catalog.engine),
                                    Err(message) => callout(ui, message, p.warning),
                                }
                            } else {
                                self.body(ui, catalog);
                            }
                        });
                });
        }
        let sql = if let Some(preview_sql) = preview_sql {
            preview_sql
        } else {
            self.first = false;
            let sql = self.sql(catalog);
            if self.phase == Phase::Draft && previous.is_some_and(|previous| previous != sql) {
                self.error = None;
            }
            sql
        };
        let status = self.status(&sql, catalog, connected, ready);
        if status.is_some() != show_status {
            ui.data_mut(|data| data.insert_temp(status_id, status.is_some()));
            ui.ctx().request_repaint();
        }

        let footer_rect = area.with_min_y(body_rect.bottom());
        let mut footer = ui.new_child(UiBuilder::new().max_rect(footer_rect));
        footer.set_clip_rect(footer_rect.intersect(ui.clip_rect()));
        if show_status {
            ui::bar(&mut footer, STATUS_HEIGHT, 16., p.subtle, |ui| {
                if let Some((message, error)) = status {
                    if error {
                        if tool(ui, Icon::Copy, "Copiar mensagem") {
                            ui.ctx().copy_text(message.to_owned());
                        }
                    } else {
                        ui.label(theme::icon(Icon::Info, 15., p.muted));
                        ui.add_space(4.);
                    }
                    ScrollArea::vertical()
                        .id_salt("design-status")
                        .min_scrolled_height(0.)
                        .max_height(STATUS_HEIGHT - 8.)
                        .show(ui, |ui| {
                            ui.add(
                                Label::new(RichText::new(message).size(13.).color(if error {
                                    p.danger
                                } else {
                                    p.muted
                                }))
                                .wrap()
                                .selectable(true),
                            );
                        });
                }
            });
        }
        let top = footer.available_rect_before_wrap();
        ui::rule(ui, top.left_top(), top.right_top());
        let mut intent = ui::bar(&mut footer, FOOTER_HEIGHT, 16., p.subtle, |ui| {
            self.actions(ui, &sql, connected, ready)
        });
        if tool_action && !self.pending() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            intent = Intent::Close;
        }
        intent
    }

    fn actions(
        &self,
        ui: &mut Ui,
        sql: &Result<String, String>,
        connected: bool,
        ready: bool,
    ) -> Intent {
        ui.spacing_mut().interact_size.y = 32.;
        ui.spacing_mut().item_spacing.x = 6.;
        let p = palette(ui);
        if self.pending() {
            ui::busy(ui);
            ui.colored_label(
                p.accent,
                if self.phase == Phase::Refreshing {
                    "Atualizando catálogo…"
                } else {
                    "Aplicando alterações…"
                },
            );
            if self.phase == Phase::Running && !self.stop_requested {
                return ui
                    .with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if action(ui, Icon::Square, "Interromper", Kind::Plain).clicked() {
                            Intent::Stop
                        } else {
                            Intent::None
                        }
                    })
                    .inner;
            }
            return Intent::None;
        }
        let compact = ui.available_width() < 368.;
        let close = if matches!(self.phase, Phase::Uncertain | Phase::AppliedWithoutCatalog) {
            "Fechar"
        } else {
            "Cancelar"
        };
        if action(ui, Icon::X, close, Kind::Plain)
            .on_hover_text(if self.phase == Phase::Draft {
                "Descartar a edição"
            } else {
                close
            })
            .clicked()
        {
            return Intent::Close;
        }
        if let Ok(statement) = sql {
            if action(
                ui,
                Icon::SquareTerminal,
                if compact { "" } else { "Abrir SQL" },
                Kind::Plain,
            )
            .on_hover_text("Abrir SQL em uma nova aba")
            .clicked()
            {
                return Intent::Editor(statement.clone());
            }
            if tool(ui, Icon::Copy, "Copiar SQL") {
                ui.ctx().copy_text(statement.clone());
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if !connected {
                return if action(ui, Icon::Plug, "Conectar", Kind::Primary).clicked() {
                    Intent::Connect
                } else {
                    Intent::None
                };
            }
            if self.other_database() || self.phase != Phase::Draft {
                return Intent::None;
            }
            let (label, icon, kind) = match self.spec.kind {
                "DROP" => ("Excluir", Icon::Trash2, Kind::DangerFilled),
                "MAINTENANCE" => ("Executar", Icon::Check, Kind::Primary),
                "RENAME" => ("Renomear", Icon::Pencil, Kind::Primary),
                _ => ("Salvar", Icon::Save, Kind::Primary),
            };
            let save_hint =
                shortcuts::bindings(ui.ctx()).tooltip(shortcuts::Action::Save, "Salvar alterações");
            let reason = if !ready {
                "Aguarde a conexão ficar disponível."
            } else if let Err(error) = sql {
                error.as_str()
            } else if self.shortcut_save() {
                save_hint.as_str()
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
                Intent::Apply
            } else {
                Intent::None
            }
        })
        .inner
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
            let path = format!("{}  /  {}", profile.name, profile.database);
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

fn callout(ui: &mut Ui, message: &str, color: Color32) {
    let p = palette(ui);
    Frame::NONE
        .fill(p.subtle.lerp_to_gamma(color, 0.08))
        .corner_radius(5)
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.label(theme::icon(Icon::Info, 15., color));
                ui.add(Label::new(RichText::new(message).color(color)).wrap());
            });
        });
}

fn render_sql(ui: &mut Ui, sql: &str, engine: Engine) {
    let p = palette(ui);
    Frame::NONE
        .fill(p.bg)
        .stroke(Stroke::new(1., p.line))
        .corner_radius(6)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            let font = theme::editor_text_font(ui, 13.);
            let job = sql_editor::highlight_with_font(engine, sql, ui.visuals().dark_mode, font);
            ui.add(Label::new(job).wrap().selectable(true));
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_and_rendering_designer_forms_does_not_create_pending_edits() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for (kind, engine) in [
            ("TABLE", Engine::PostgreSql),
            ("VIEW", Engine::PostgreSql),
            ("FOREIGN KEY", Engine::PostgreSql),
            ("PROCEDURE", Engine::Oracle),
        ] {
            let mut spec = Design::new(kind, Some("vendas"), None);
            if kind == "FOREIGN KEY" {
                spec.relation = Some("pedidos".into());
                spec.parent = Some(42);
            }
            let catalog = Catalog {
                engine,
                ..Default::default()
            };
            let mut draft = Designer::new_for(spec, egui::Id::unique(kind), engine);
            assert!(!draft.has_unsaved_changes(), "{kind}");
            ctx.run_ui(egui::RawInput::default(), |ui| {
                draft.show(ui, "Teste", &catalog, true, true);
            })
            .drop_without_applying_deltas();
            assert!(!draft.has_unsaved_changes(), "{kind}");
            draft.name = "temporário".into();
            assert!(draft.has_unsaved_changes(), "{kind}");
            draft.phase = Phase::Uncertain;
            assert!(draft.has_unsaved_changes(), "{kind}");
            draft.catalog_failed("Teste");
            assert!(!draft.has_unsaved_changes(), "{kind}");
            draft.phase = Phase::Draft;
            draft.name.clear();
            assert!(!draft.has_unsaved_changes(), "{kind}");
        }
    }
}

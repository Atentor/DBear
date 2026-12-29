//! A new table uses the same property sections as a persisted table. All
//! rows and nested objects belong to the tab until its DDL is saved.
use super::window::field;
use super::{Catalog, Child, Design, Designer, Form, RelationForm};
use egui::{Align, ComboBox, Frame, Layout, RichText, ScrollArea, TextEdit, Ui, UiBuilder, vec2};
use theme::{Icon, bold};
use ui::{Kind, action, bar, palette, tool};

const SECTIONS: [(&str, &str); 7] = [
    ("COLUMN", "Colunas"),
    ("CONSTRAINT", "Restrições"),
    ("FOREIGN KEY", "Chaves estrangeiras"),
    ("INDEX", "Índices"),
    ("TRIGGER", "Triggers"),
    ("RULE", "Regras"),
    ("POLICY", "Políticas"),
];

impl Designer {
    pub(super) fn new_table_ui(&mut self, ui: &mut Ui, catalog: &Catalog) {
        let Form::Table(table) = &mut self.form else {
            return;
        };
        ui.spacing_mut().item_spacing.y = 0.;
        table.header(ui, catalog, &mut self.schema, &mut self.name, self.first);

        let wide = ui.available_width() >= 610.;
        let previous = table.section;
        if !wide {
            bar(ui, 42., 12., palette(ui).subtle, |ui| {
                ui.spacing_mut().interact_size.y = 29.;
                ui.label(RichText::new("Seção da tabela").font(bold(13.)));
                ComboBox::from_id_salt("draft-table-section")
                    .width(ui.available_width())
                    .truncate()
                    .selected_text(SECTIONS[table.section].1)
                    .show_ui(ui, |ui| {
                        for (index, (_, label)) in SECTIONS.iter().enumerate() {
                            ui.selectable_value(&mut table.section, index, *label);
                        }
                    });
            });
        }
        let mut area = ui.available_rect_before_wrap();
        ui.allocate_space(area.size());
        if wide {
            let sidebar = area.with_max_x(area.left() + 172.);
            let mut side = ui.new_child(UiBuilder::new().max_rect(sidebar));
            side.set_clip_rect(sidebar.intersect(ui.clip_rect()));
            if let Some(index) = crate::object::section_nav(
                &mut side,
                SECTIONS.iter().map(|(_, label)| *label),
                table.section,
            ) {
                table.section = index;
            }
            area.min.x = sidebar.right();
        }
        if previous != table.section {
            self.child = self
                .children
                .iter()
                .position(|c| c.kind == SECTIONS[table.section].0);
        }
        let mut body = ui.new_child(UiBuilder::new().max_rect(area));
        body.set_clip_rect(area.intersect(ui.clip_rect()));
        let (kind, label) = SECTIONS[table.section];
        ScrollArea::both()
            .id_salt(("draft-section", kind))
            .auto_shrink([false; 2])
            .show(&mut body, |ui| {
                if kind == "COLUMN" {
                    ui.set_min_width(408.);
                    table.pk_block = self
                        .children
                        .iter()
                        .any(|c| c.kind == "CONSTRAINT" && c.form.primary())
                        .then_some(super::DRAFT_PK);
                    if let Some((old, new)) = table.structure(ui, catalog) {
                        for item in &mut self.children {
                            item.form.rename_local(&old, &new);
                        }
                    }
                } else {
                    let count = self
                        .children
                        .iter()
                        .filter(|item| item.kind == kind)
                        .count();
                    let title = Design::new(kind, None, None).title;
                    let mut add = false;
                    let mut remove = false;
                    bar(ui, 38., 12., palette(ui).subtle, |ui| {
                        ui.label(RichText::new(label).font(bold(13.)));
                        ui.colored_label(palette(ui).muted, count_text(count));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            add = create_button(ui, title);
                            if self.child.is_some() {
                                remove = tool(ui, Icon::Trash2, "Excluir do rascunho");
                            }
                        });
                    });
                    if add {
                        self.child = Some(self.children.len());
                        self.children.push(Child {
                            kind,
                            name: String::new(),
                            form: RelationForm::new(kind),
                        });
                    } else if remove && let Some(i) = self.child {
                        self.children.remove(i);
                        self.child = self.children.iter().rposition(|item| item.kind == kind);
                    }
                    if self.child.is_none() {
                        Frame::NONE.inner_margin(14).show(ui, |ui| {
                            ui.colored_label(palette(ui).muted, "Nenhum item nesta seção.");
                        });
                        return;
                    }
                    ScrollArea::vertical()
                        .id_salt(("draft-objects", kind))
                        .max_height((ui.available_height() * 0.25).clamp(54., 180.))
                        .show(ui, |ui| {
                            for (i, item) in self
                                .children
                                .iter()
                                .enumerate()
                                .filter(|(_, c)| c.kind == kind)
                            {
                                let selected = self.child == Some(i);
                                let name = if item.name.is_empty() {
                                    "Sem nome"
                                } else {
                                    &item.name
                                };
                                let row = ui.add_sized(
                                    [ui.available_width(), 26.],
                                    egui::Button::selectable(selected, name).truncate(),
                                );
                                if row.clicked() {
                                    self.child = Some(i);
                                }
                                if add && selected {
                                    row.scroll_to_me(None);
                                }
                            }
                        });
                    let Some(i) = self.child else {
                        return;
                    };
                    let blocked = table.has_primary()
                        || self
                            .children
                            .iter()
                            .enumerate()
                            .any(|(j, c)| j != i && c.kind == "CONSTRAINT" && c.form.primary());
                    let item = &mut self.children[i];
                    item.form.pk_block = blocked.then_some(super::DRAFT_PK);
                    ui.push_id((kind, i), |ui| {
                        Frame::NONE.inner_margin(14).show(ui, |ui| {
                            ui.set_max_width(ui.available_width().min(830.));
                            ui.spacing_mut().item_spacing = vec2(8., 9.);
                            ui.spacing_mut().interact_size.y = 29.;
                            field(ui, "Nome", |ui| {
                                ui.horizontal(|ui| {
                                    let name = ui.add(
                                        TextEdit::singleline(&mut item.name)
                                            .desired_width((ui.available_width() - 36.).max(1.))
                                            .min_size(vec2(0., 29.))
                                            .hint_text(title),
                                    );
                                    if add {
                                        name.request_focus();
                                    }
                                    if ui
                                        .add_enabled_ui(!self.name.is_empty(), |ui| {
                                            tool(ui, Icon::Wand, "Sugerir nome")
                                        })
                                        .inner
                                    {
                                        item.name = item.form.suggest(kind, &self.name);
                                    }
                                });
                            });
                            item.form.show(
                                ui,
                                kind,
                                catalog,
                                &self.schema,
                                &self.name,
                                &table.names(),
                            );
                        });
                    });
                }
            });
    }
}

pub(super) fn count_text(n: usize) -> String {
    if n == 1 {
        "1 item".into()
    } else {
        format!("{n} itens")
    }
}

pub(super) fn create_button(ui: &mut Ui, title: &str) -> bool {
    let text = format!("Criar {}", title.to_lowercase());
    action(
        ui,
        Icon::Plus,
        if ui.available_width() > 205. {
            &text
        } else {
            ""
        },
        Kind::Outline,
    )
    .on_hover_text(text)
    .clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Pos2, RawInput, Rect};

    fn render(
        ctx: &Context,
        draft: &mut Designer,
        width: f32,
        events: Vec<Event>,
        text: &str,
    ) -> Pos2 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 460.))),
            events,
            ..Default::default()
        };
        let mut catalog = Catalog::default();
        catalog
            .sections
            .insert("Espaços de tabelas".into(), vec!["pg_default".into()]);
        let frame = ctx.run_ui(input, |ui| {
            draft.new_table_ui(ui, &catalog);
            draft.first = false;
        });
        let pos = frame.shapes.iter().find_map(|item| match &item.shape {
            egui::Shape::Text(t) if t.galley.text() == text => {
                let bounds = t.galley.rect.translate(t.pos.to_vec2());
                Some((bounds, item.clip_rect))
            }
            _ => None,
        });
        frame.drop_without_applying_deltas();
        let (bounds, clip) = pos.unwrap_or_else(|| panic!("Missing {text}"));
        assert!(
            clip.expand(1.).contains_rect(bounds),
            "{text} at {bounds:?} outside viewport {clip:?}"
        );
        bounds.center()
    }

    fn click(pos: Pos2) -> Vec<Event> {
        let mut events = vec![Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }));
        events
    }

    #[test]
    fn editing_an_unsaved_table_preserves_sections_and_removes_only_selected_items() {
        let ctx = Context::default();
        theme::install(&ctx);
        let mut draft = Designer::new(
            Design::new("TABLE", Some("public"), None),
            egui::Id::unique("new"),
        );
        render(&ctx, &mut draft, 480., vec![], "UQ");
        let rls = render(
            &ctx,
            &mut draft,
            480.,
            vec![Event::Text("pedidos".into())],
            "Segurança por linha (RLS)",
        );
        assert_eq!(draft.name, "pedidos");
        render(
            &ctx,
            &mut draft,
            480.,
            click(rls),
            "Segurança por linha (RLS)",
        );
        assert!(
            draft
                .sql(&Catalog::default())
                .unwrap()
                .contains(r#"ALTER TABLE "public"."pedidos" ENABLE ROW LEVEL SECURITY;"#)
        );
        let fk = render(&ctx, &mut draft, 990., vec![], "Chaves estrangeiras");
        let create = render(&ctx, &mut draft, 990., click(fk), "Criar chave estrangeira");
        render(&ctx, &mut draft, 990., click(create), "Selecionar tabela");
        let cols = render(
            &ctx,
            &mut draft,
            990.,
            vec![Event::Text("fk_cliente".into())],
            "Colunas",
        );
        assert_eq!(draft.children[0].name, "fk_cliente");
        let fk = render(&ctx, &mut draft, 990., click(cols), "Chaves estrangeiras");
        render(&ctx, &mut draft, 990., click(fk), "fk_cliente");
        render(&ctx, &mut draft, 480., vec![], "Selecionar tabela");
        let trash = render(
            &ctx,
            &mut draft,
            480.,
            vec![],
            &char::from(Icon::Trash2).to_string(),
        );
        render(
            &ctx,
            &mut draft,
            480.,
            click(trash),
            "Nenhum item nesta seção.",
        );
        assert!(draft.children.is_empty());
        assert!(draft.sql(&Catalog::default()).unwrap().contains("pedidos"));
    }
}

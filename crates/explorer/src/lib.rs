//! PostgreSQL object browser.

use database::{Catalog, ObjectKind};
use egui::{Align2, FontId, Rect, Response, Sense, Ui, vec2};
use std::collections::HashSet;
use theme::Icon;
use ui::{glyph, palette};

pub struct Preview {
    pub title: String,
    pub sql: String,
}

#[derive(Default)]
pub struct Tree {
    toggled: HashSet<egui::Id>,
}

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn group(kind: ObjectKind) -> (&'static str, Icon) {
    match kind {
        ObjectKind::Table => ("Tabelas", Icon::Table2),
        ObjectKind::View => ("Views", Icon::Eye),
        ObjectKind::MaterializedView => ("Views materializadas", Icon::Layers),
        ObjectKind::ForeignTable => ("Tabelas externas", Icon::Server),
        ObjectKind::Function => ("Funções", Icon::SquareFunction),
        ObjectKind::Procedure => ("Procedures", Icon::Braces),
        ObjectKind::Sequence => ("Sequências", Icon::ListOrdered),
    }
}

fn row(
    ui: &mut Ui,
    depth: usize,
    expanded: Option<bool>,
    icon: Icon,
    label: &str,
    suffix: &str,
) -> Response {
    let p = palette(ui);
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.), Sense::click());
    if !ui.is_rect_visible(r) {
        return resp;
    }
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_filled(r, 5, p.hover);
    }
    let at = r.left_center() + vec2(10. + depth as f32 * 14., 0.);
    if let Some(open) = expanded {
        glyph(
            ui,
            at,
            if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            13.,
            p.muted,
        );
    }
    let c = match icon {
        Icon::KeyRound => p.warning,
        Icon::Layers | Icon::Table2 | Icon::Eye | Icon::SquareFunction => p.accent,
        _ => p.muted,
    };
    glyph(ui, at + vec2(18., 0.), icon, 15., c);
    let max_width = if suffix.is_empty() {
        0.
    } else {
        r.width() * 0.28
    };
    let suffix_rect = ui
        .painter()
        .with_clip_rect(ui.clip_rect().intersect(Rect::from_min_max(
            r.right_top() - vec2(max_width, 0.),
            r.right_bottom(),
        )))
        .text(
            r.right_center() - vec2(6., 0.),
            Align2::RIGHT_CENTER,
            suffix,
            FontId::proportional(12.),
            p.muted,
        );
    let right = r.right() - (suffix_rect.width() + 12.).min(max_width + 4.);
    let label_rect = ui
        .painter()
        .with_clip_rect(
            ui.clip_rect()
                .intersect(Rect::from_min_max(r.min, egui::pos2(right, r.max.y))),
        )
        .text(
            at + vec2(32., 0.),
            Align2::LEFT_CENTER,
            label,
            if depth == 0 {
                theme::bold(14.)
            } else {
                FontId::proportional(14.)
            },
            p.text,
        );
    if label_rect.right() > right || suffix_rect.width() > max_width {
        resp.on_hover_text(format!("{label}  {suffix}"))
    } else {
        resp
    }
}

impl Tree {
    fn toggle(&mut self, key: egui::Id) {
        if !self.toggled.remove(&key) {
            self.toggled.insert(key);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, catalog: &Catalog, filter: &str) -> Option<Preview> {
        let mut preview = None;
        let needle = filter.trim().to_lowercase();
        let searching = !needle.is_empty();
        let mut found = false;
        for schema in &catalog.schemas {
            let schema_match = schema.name.to_lowercase().contains(&needle);
            let matches = |name: &str| schema_match || name.to_lowercase().contains(&needle);
            if !schema_match && !schema.objects.iter().any(|o| matches(&o.name)) {
                continue;
            }
            found = true;
            let schema_id = egui::Id::unique(&schema.name);
            let open = searching
                || ((schema.name == "public" || catalog.schemas.len() == 1)
                    ^ self.toggled.contains(&schema_id));
            if row(ui, 0, Some(open), Icon::Layers, &schema.name, "").clicked() {
                self.toggle(schema_id);
            }
            if !open {
                continue;
            }
            if schema.objects.is_empty() {
                ui.label(egui::RichText::new("          Schema vazio").color(palette(ui).muted));
            }
            for kind in [
                ObjectKind::Table,
                ObjectKind::View,
                ObjectKind::MaterializedView,
                ObjectKind::ForeignTable,
                ObjectKind::Function,
                ObjectKind::Procedure,
                ObjectKind::Sequence,
            ] {
                let (label, icon) = group(kind);
                let objects = schema
                    .objects
                    .iter()
                    .filter(|o| o.kind == kind && matches(&o.name));
                let count = objects.clone().count();
                if count == 0 {
                    continue;
                }
                let group_id = schema_id.with(kind);
                let open =
                    searching || ((kind == ObjectKind::Table) ^ self.toggled.contains(&group_id));
                if row(
                    ui,
                    1,
                    Some(open),
                    if open { Icon::FolderOpen } else { Icon::Folder },
                    label,
                    &count.to_string(),
                )
                .clicked()
                {
                    self.toggle(group_id);
                }
                if !open {
                    continue;
                }
                for obj in objects {
                    let key = group_id.with(&obj.name);
                    let open = self.toggled.contains(&key);
                    let can_read = matches!(
                        kind,
                        ObjectKind::Table
                            | ObjectKind::ForeignTable
                            | ObjectKind::View
                            | ObjectKind::MaterializedView
                    );
                    let resp = row(
                        ui,
                        2,
                        (!obj.columns.is_empty()).then_some(open),
                        icon,
                        &obj.name,
                        "",
                    );
                    let qualified = if matches!(kind, ObjectKind::Function | ObjectKind::Procedure)
                    {
                        format!("{}.{}", quote(&schema.name), obj.name)
                    } else {
                        format!("{}.{}", quote(&schema.name), quote(&obj.name))
                    };
                    let mut read = can_read && resp.double_clicked();
                    if resp.clicked() && !obj.columns.is_empty() {
                        self.toggle(key);
                    }
                    resp.context_menu(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.;
                        if can_read && ui.button("Visualizar 200 linhas").clicked() {
                            read = true;
                            ui.close();
                        }
                        if ui.button("Copiar nome qualificado").clicked() {
                            ui.ctx().copy_text(qualified.clone());
                            ui.close();
                        }
                    });
                    if can_read {
                        resp.on_hover_text("Clique para ver as colunas. Clique duas vezes para consultar 200 linhas.");
                    }
                    if read {
                        preview = Some(Preview {
                            title: obj.name.clone(),
                            sql: format!("SELECT *\nFROM {qualified}\nLIMIT 200;"),
                        });
                    }
                    if open {
                        for col in &obj.columns {
                            let info = format!(
                                "{}  ·  {}{}",
                                col.data_type,
                                if col.nullable { "NULL" } else { "NOT NULL" },
                                if col.primary_key { "  ·  PK" } else { "" }
                            );
                            let resp = row(
                                ui,
                                3,
                                None,
                                if col.primary_key {
                                    Icon::KeyRound
                                } else {
                                    Icon::Columns2
                                },
                                &col.name,
                                &col.data_type,
                            );
                            if resp.on_hover_text(info).double_clicked() {
                                ui.ctx().copy_text(quote(&col.name));
                            }
                        }
                    }
                }
            }
        }
        if !found {
            ui.colored_label(
                palette(ui).muted,
                if searching {
                    "Nenhum objeto encontrado"
                } else {
                    "Nenhum schema disponível"
                },
            );
        }
        preview
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quotes_sql_identifiers() {
        assert_eq!(
            super::quote("A\"; DROP TABLE admin; --"),
            "\"A\"\"; DROP TABLE admin; --\""
        );
    }
}

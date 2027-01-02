//! Selection controls shared by provider-specific object forms.
use super::{
    Catalog, DbObject,
    window::{field, section},
};
use database::ObjectKind;
use egui::{ComboBox, TextEdit, Ui};

pub(super) fn choice(
    ui: &mut Ui,
    label: &str,
    current: &mut &'static str,
    values: &[&'static str],
) {
    field(ui, label, |ui| {
        ComboBox::from_id_salt(label)
            .width(ui.available_width())
            .selected_text(*current)
            .show_ui(ui, |ui| {
                for &s in values {
                    ui.selectable_value(current, s, s);
                }
            });
    });
}
pub(super) fn input(ui: &mut Ui, label: &str, value: &mut String, hint: &str) {
    field(ui, label, |ui| {
        ui.add(
            TextEdit::singleline(value)
                .desired_width(f32::INFINITY)
                .hint_text(hint),
        );
    });
}
pub(super) fn table<'a>(catalog: &'a Catalog, schema: &str, name: &str) -> Option<&'a DbObject> {
    catalog
        .schemas
        .iter()
        .find(|s| s.name == schema)?
        .objects
        .iter()
        .find(|o| o.kind == ObjectKind::Table && o.name == name)
}
pub(super) fn columns(ui: &mut Ui, label: &str, t: Option<&DbObject>, selected: &mut Vec<String>) {
    section(ui, label);
    let Some(t) = t else {
        ui.weak("Escolha a tabela para listar as colunas.");
        return;
    };
    ui.push_id(label, |ui| {
        ui.horizontal_wrapped(|ui| {
            for col in &t.columns {
                let mut checked = selected.contains(&col.name);
                if ui.checkbox(&mut checked, &col.name).changed() {
                    if checked {
                        selected.push(col.name.clone())
                    } else {
                        selected.retain(|n| *n != col.name)
                    }
                }
            }
        });
        if !selected.is_empty() {
            ui.weak(format!("Ordem de seleção · {}", selected.join(", ")));
        }
    });
}

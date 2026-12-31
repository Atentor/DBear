use egui::{Align, Layout, RichText, ScrollArea, Sense, Ui, vec2};
use theme::{Icon, bold};
use ui::{glyph, palette, tool};

pub(super) const WIDTH: f32 = 960.;
pub(super) const COLUMNS_MIN_WIDTH: f32 = 670.;

pub(super) fn title(ui: &mut Ui, title: &str, icon: Icon, closable: bool) -> bool {
    ui.horizontal(|ui| {
        let p = palette(ui);
        let (rect, _) = ui.allocate_exact_size(vec2(32., 32.), Sense::hover());
        ui.painter().rect_filled(rect, 6, p.tint);
        glyph(ui, rect.center(), icon, 16., p.accent);
        ui.label(RichText::new(title).font(bold(20.)));
        closable
            && ui
                .with_layout(Layout::right_to_left(Align::Center), |ui| {
                    tool(ui, Icon::X, "Fechar")
                })
                .inner
    })
    .inner
}

pub(super) fn section(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).font(bold(15.)));
}

pub(super) fn body(ui: &mut Ui, max_height: f32, content: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        ui.set_max_height(max_height.max(1.));
        ui.spacing_mut().item_spacing.y = 6.;
        ui.spacing_mut().interact_size.y = 24.;
        ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, content);
    });
}

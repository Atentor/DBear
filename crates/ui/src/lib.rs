use egui::{Align2, Color32, FontId, Pos2, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use theme::{Icon, Palette, bold, icon_font};

pub const ACTION_HEIGHT: f32 = 26.;

/// Keep progress visible without requesting frames at monitor frequency.
pub fn busy(ui: &mut Ui) {
    let size = ui.spacing().interact_size.y;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    glyph(ui, rect.center(), Icon::Clock, 15., palette(ui).accent);
}

pub fn dialog<R>(
    ctx: &egui::Context,
    id: egui::Id,
    preferred_width: f32,
    content: impl FnOnce(&mut Ui) -> R,
) -> egui::containers::modal::ModalResponse<R> {
    show_dialog(ctx, ctx.global_style(), id, preferred_width, content)
}

/// Open a modal using the style of the UI that owns the action.
pub fn dialog_for_ui<R>(
    ui: &Ui,
    id: egui::Id,
    preferred_width: f32,
    content: impl FnOnce(&mut Ui) -> R,
) -> egui::containers::modal::ModalResponse<R> {
    show_dialog(ui.ctx(), ui.style().clone(), id, preferred_width, content)
}

fn show_dialog<R>(
    ctx: &egui::Context,
    style: std::sync::Arc<egui::Style>,
    id: egui::Id,
    preferred_width: f32,
    content: impl FnOnce(&mut Ui) -> R,
) -> egui::containers::modal::ModalResponse<R> {
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .frame(
            egui::Frame::popup(&style)
                .inner_margin(egui::Margin::symmetric(24, 20))
                .corner_radius(9),
        )
        .show(ctx, |ui| {
            ui.set_style(style);
            ui.set_width(preferred_width.min((ctx.content_rect().width() - 80.).max(1.)));
            let style = ui.style_mut();
            style.spacing.item_spacing = vec2(14., 10.);
            style.spacing.interact_size.y = 32.;
            for role in [egui::TextStyle::Body, egui::TextStyle::Button] {
                style.text_styles.insert(role, FontId::proportional(14.));
            }
            content(ui)
        })
}

/// Space for a scrolling body between a single-row title and a fixed action row.
pub fn dialog_body_height(ctx: &egui::Context) -> f32 {
    (ctx.content_rect().height() - 176.).max(1.)
}

pub fn palette(ui: &Ui) -> Palette {
    Palette::for_ui(ui)
}
pub fn glyph(ui: &Ui, at: Pos2, icon: Icon, size: f32, color: Color32) {
    ui.painter().text(
        at,
        Align2::CENTER_CENTER,
        char::from(icon),
        icon_font(size),
        color,
    );
}
pub const TREE_ARROW_SIZE: f32 = 17.;

pub fn tree_arrow_clicked(row: &Response, center: Pos2) -> bool {
    row.clicked_by(egui::PointerButton::Primary)
        && row
            .interact_pointer_pos()
            .is_some_and(|pos| Rect::from_center_size(center, vec2(18., 18.)).contains(pos))
}

pub fn text(ui: &Ui, at: Pos2, label: &str, font: FontId, color: Color32) -> Rect {
    ui.painter()
        .text(at, Align2::LEFT_CENTER, label, font, color)
}
pub fn rule(ui: &Ui, a: Pos2, b: Pos2) {
    ui.painter()
        .line_segment([a, b], Stroke::new(1., palette(ui).line));
}
pub fn hline(ui: &Ui, rect: Rect) {
    rule(ui, rect.left_bottom(), rect.right_bottom());
}
pub fn spacer(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(9., 20.), Sense::hover());
    rule(
        ui,
        rect.center_top() + vec2(0., 2.),
        rect.center_bottom() - vec2(0., 2.),
    );
}
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Plain,
    Outline,
    Primary,
    Danger,
    DangerFilled,
    Selected,
}
pub fn action(ui: &mut Ui, icon: Icon, label: &str, kind: Kind) -> Response {
    let p = palette(ui);
    let font = bold(13.);
    let width = if label.is_empty() {
        ACTION_HEIGHT
    } else {
        ui.painter()
            .layout_no_wrap(label.to_owned(), font.clone(), p.text)
            .size()
            .x
            + if kind == Kind::Plain { 33. } else { 38. }
    };
    let height = ACTION_HEIGHT.max(ui.spacing().interact_size.y);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let hovered = response.hovered() || response.has_focus();
    let (bg, fg) = match kind {
        Kind::Primary => (
            if hovered { p.primary_hover } else { p.primary },
            Color32::WHITE,
        ),
        Kind::Danger => (
            if hovered {
                p.hover
            } else {
                Color32::TRANSPARENT
            },
            p.danger,
        ),
        Kind::DangerFilled => (
            p.subtle
                .lerp_to_gamma(p.danger, if hovered { 0.24 } else { 0.14 }),
            p.danger,
        ),
        Kind::Selected => (p.tint, p.accent),
        _ => (
            if hovered {
                p.hover
            } else {
                Color32::TRANSPARENT
            },
            if label.is_empty() { p.muted } else { p.text },
        ),
    };
    let paint = ui.painter();
    let radius = ui.visuals().widgets.inactive.corner_radius.at_most(5);
    paint.rect_filled(rect, radius, bg);
    if kind == Kind::Outline || response.has_focus() {
        let border = if response.has_focus() {
            p.accent
        } else {
            p.line
        };
        paint.rect_stroke(
            rect,
            radius,
            Stroke::new(1., border),
            egui::StrokeKind::Inside,
        );
    }
    let at = if label.is_empty() {
        rect.center()
    } else {
        rect.left_center() + vec2(if kind == Kind::Plain { 13. } else { 16. }, 0.)
    };
    glyph(ui, at, icon, 15., fg);
    if !label.is_empty() {
        text(ui, at + vec2(13., -0.5), label, font, fg);
    }
    response
}

pub fn tool(ui: &mut Ui, icon: Icon, hint: &str) -> bool {
    action(ui, icon, "", Kind::Plain)
        .on_hover_text(hint)
        .clicked()
}

/// Reserve one row without inheriting the default vertical spacing.
pub fn bar<R>(
    ui: &mut Ui,
    height: f32,
    inset: f32,
    fill: Color32,
    build: impl FnOnce(&mut Ui) -> R,
) -> R {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    ui.painter().rect_filled(rect, 0, fill);
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(inset, 0.)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    child.spacing_mut().item_spacing.x = 4.;
    build(&mut child)
}

pub fn section(ui: &mut Ui, label: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.), Sense::hover());
    text(
        ui,
        pos2(r.left(), r.center().y),
        label,
        bold(12.),
        palette(ui).muted,
    );
}

mod connection;
pub use connection::{ConnectAction, ConnectionForm};

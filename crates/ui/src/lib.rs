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
    let color = palette(ui).accent;
    if ui.style().animation_time == 0. {
        glyph(ui, rect.center(), Icon::Clock, 15., color);
        return;
    }
    let t = ui.input(|i| (i.time * 12.).floor() as f32);
    let radius = size.min(20.) * 0.37;
    for i in 0..10 {
        let r = egui::Vec2::angled((t + i as f32) * std::f32::consts::TAU / 12.) * radius;
        ui.painter().circle_filled(
            rect.center() + r,
            1.3,
            color.gamma_multiply((i + 1) as f32 / 10.),
        );
    }
    ui.ctx().request_repaint_after_secs(1. / 12.);
}

pub fn dialog<R>(
    ctx: &egui::Context,
    id: egui::Id,
    preferred_width: f32,
    content: impl FnOnce(&mut Ui) -> R,
) -> egui::containers::modal::ModalResponse<R> {
    egui::Modal::new(id)
        .area(egui::Modal::default_area(id).fade_in(false))
        .frame(
            egui::Frame::popup(&ctx.global_style())
                .inner_margin(egui::Margin::symmetric(24, 20))
                .corner_radius(9),
        )
        .show(ctx, |ui| {
            ui.set_width(preferred_width.min((ctx.content_rect().width() - 80.).max(1.)));
            let style = ui.style_mut();
            style.spacing.item_spacing = vec2(14., 10.);
            style.spacing.interact_size.y = 32.;
            style.spacing.scroll = egui::style::ScrollStyle::solid();
            style.spacing.scroll.foreground_color = true;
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
    Palette::new(ui.visuals().dark_mode)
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
            if hovered {
                Color32::from_rgb(0, 103, 89)
            } else {
                p.primary
            },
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

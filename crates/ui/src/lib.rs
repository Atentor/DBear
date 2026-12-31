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

pub fn dialog_text_field(
    ui: &mut Ui,
    id: egui::Id,
    value: &mut String,
    hint: &str,
    autofocus: bool,
) -> egui::text_edit::TextEditOutput {
    ui.scope(|ui| {
        let p = palette(ui);
        let focused = autofocus || ui.memory(|memory| memory.has_focus(id));
        let border = if focused {
            p.line.lerp_to_gamma(p.accent, 0.48)
        } else {
            p.line
        };
        let visuals = ui.visuals_mut();
        visuals.selection.bg_fill = p.tint.lerp_to_gamma(p.accent, 0.12);
        visuals.selection.stroke.color = p.text;
        visuals.text_cursor.stroke.color = p.accent;
        egui::TextEdit::singleline(value)
            .id(id)
            .hint_text(hint)
            .text_color(p.text)
            // With a custom frame, the text edit uses the frame's own padding.
            .frame(
                egui::Frame::NONE
                    .fill(p.bg)
                    .stroke((1., border))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(11, 7)),
            )
            .align(Align2::LEFT_CENTER)
            .desired_width(f32::INFINITY)
            .show(ui)
    })
    .inner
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
pub const TREE_ARROW_SIZE: f32 = 19.;

pub fn tree_arrow_clicked(row: &Response, center: Pos2) -> bool {
    row.clicked_by(egui::PointerButton::Primary)
        && row.interact_pointer_pos().is_some_and(|pos| {
            Rect::from_center_size(center, egui::Vec2::splat(TREE_ARROW_SIZE + 1.)).contains(pos)
        })
}

pub fn text(ui: &Ui, at: Pos2, label: &str, font: FontId, color: Color32) -> Rect {
    ui.painter()
        .text(at, Align2::LEFT_CENTER, label, font, color)
}

pub fn text_line_height(ui: &Ui, font: FontId) -> f32 {
    ui.fonts_mut(|fonts| fonts.row_height(&font))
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
    Primary,
    Danger,
    DangerFilled,
    Selected,
}
pub fn action(ui: &mut Ui, icon: Icon, label: &str, kind: Kind) -> Response {
    let p = palette(ui);
    let font = bold(13.);
    let mut height = ACTION_HEIGHT.max(ui.spacing().interact_size.y);
    let width = if label.is_empty() {
        ACTION_HEIGHT
    } else {
        let size = ui
            .painter()
            .layout_no_wrap(label.to_owned(), font.clone(), p.text)
            .size();
        height = height.max(size.y + 6.);
        size.x + if kind == Kind::Plain { 33. } else { 38. }
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let focused = response.has_focus();
    let hovered = response.hovered() || focused;
    let (bg, fg) = match kind {
        Kind::Primary => (
            if hovered { p.primary_hover } else { p.primary },
            Color32::WHITE,
        ),
        Kind::Danger => (
            if focused {
                p.tint
            } else if hovered {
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
        Kind::Plain => (
            if focused {
                p.tint
            } else if hovered {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialog_fields_inset_and_center_the_value_and_placeholder() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        for dark in [true, false] {
            theme::apply(&ctx, dark);
            for (value, label) in [("teste fixo", "teste fixo"), ("", "Nome da aba")] {
                let mut field = Rect::NOTHING;
                let mut value = value.to_owned();
                let mut render = || {
                    ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(500., 260.))),
                            ..Default::default()
                        },
                        |_| {
                            dialog(
                                &ctx,
                                egui::Id::unique("test-dialog-field-spacing"),
                                360.,
                                |ui| {
                                    let id = ui.make_persistent_id("name");
                                    field =
                                        dialog_text_field(ui, id, &mut value, "Nome da aba", true)
                                            .response
                                            .rect;
                                },
                            );
                        },
                    )
                };
                render().drop_without_applying_deltas();
                let frame = render();
                let text = frame
                    .shapes
                    .iter()
                    .find_map(|painted| match &painted.shape {
                        egui::Shape::Text(text) if text.galley.text() == label => {
                            Some(Rect::from_min_size(text.pos, text.galley.size()))
                        }
                        _ => None,
                    })
                    .unwrap();
                assert!((text.left() - field.left() - 12.).abs() <= 1.);
                assert!((text.center().y - field.center().y).abs() <= 1.);
                frame.drop_without_applying_deltas();
            }
        }
    }

    #[test]
    fn action_and_menu_buttons_have_no_border_including_on_keyboard_focus() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut input = String::new();
        for dark in [false, true] {
            theme::apply(&ctx, dark);
            let mut action_id = None;
            for focused in [false, true] {
                if let Some(id) = action_id {
                    ctx.memory_mut(|memory| memory.request_focus(id));
                }
                let mut rects = None;
                let frame = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let action = action(ui, Icon::FileCode, "Abrir script", Kind::Plain);
                    let menu = ui.menu_button("Mais ações", |_| {});
                    let edit = ui.text_edit_singleline(&mut input);
                    action_id = Some(action.id);
                    assert_eq!(action.has_focus(), focused);
                    rects = Some((action.rect, menu.response.rect, edit.rect));
                });
                let (action_rect, menu_rect, edit_rect) = rects.unwrap();
                let painted_rects = frame.shapes.iter().filter_map(|painted| {
                    if let egui::Shape::Rect(rect) = &painted.shape {
                        Some(rect)
                    } else {
                        None
                    }
                });
                assert!(!painted_rects.clone().any(|rect| rect.stroke.width > 0.
                    && (rect.rect.contains(action_rect.center())
                        || rect.rect.contains(menu_rect.center()))
                    && !rect.rect.contains(edit_rect.center())));
                assert!(painted_rects.clone().any(|rect| rect.stroke.width > 0.
                    && rect.rect.contains(edit_rect.center())
                    && !rect.rect.contains(menu_rect.center())));
                if focused {
                    assert!(painted_rects.clone().any(|rect| rect.rect == action_rect
                        && rect.fill == theme::Palette::new(dark).tint));
                }
                frame.drop_without_applying_deltas();
                ctx.memory_mut(|memory| memory.surrender_focus(action_id.unwrap()));
            }
        }
    }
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
    let font = bold(12.);
    let height = 24_f32.max(text_line_height(ui, font.clone()) + 6.);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    text(
        ui,
        pos2(r.left(), r.center().y),
        label,
        font,
        palette(ui).muted,
    );
}

mod connection;
pub use connection::{
    ConnectAction, ConnectionForm, OracleClientDownload, OracleClientProgress, OracleClientSetup,
};

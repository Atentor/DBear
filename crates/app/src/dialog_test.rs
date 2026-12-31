//! Exercise the same event path as the native window at the smallest supported size.
use super::App;
use egui::{Event, Key, Modifiers, RawInput, Rect, Shape, vec2};

pub(super) fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        pressed: true,
        repeat: false,
        physical_key: None,
    }
}

pub(super) fn render(app: &mut App, events: Vec<Event>) -> egui::FullOutput {
    let ctx = app.ctx.clone();
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
        events,
        ..Default::default()
    };
    app.raw_input_hook(&ctx, &mut input);
    ctx.run_ui(input, |ui| {
        app.run_logic(&ctx);
        app.draw_ui(ui);
    })
}

pub(super) fn frame(app: &mut App, events: Vec<Event>) {
    render(app, events).drop_without_applying_deltas();
}

pub(super) fn click(app: &mut App, label: &str) {
    frame(app, vec![]);
    let output = render(app, vec![]);
    let mut visible = Vec::new();
    let mut pos = None;
    for shape in &output.shapes {
        if let Shape::Text(t) = &shape.shape {
            let center = t.pos + t.galley.size() * 0.5;
            if shape.clip_rect.contains(center) {
                visible.push(t.galley.text());
                if t.galley.text() == label {
                    pos = Some(center);
                }
            }
        }
    }
    let pos = pos.unwrap_or_else(|| panic!("missing {label:?} in {visible:?}"));
    output.drop_without_applying_deltas();
    let mut events = vec![Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }));
    frame(app, events);
}

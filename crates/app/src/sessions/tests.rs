use super::*;
use egui::{Event, FullOutput, PointerButton, Pos2, RawInput, Rect, Shape};

fn row(pid: i32, state: &str) -> SessionActivity {
    SessionActivity {
        pid,
        state: Some(state.into()),
        backend_start: Some("start".into()),
        query_start: Some("query-start".into()),
        query: Some(format!("SELECT\n{pid}")),
        backend_type: Some("client backend".into()),
        same_database_and_user: true,
        ..Default::default()
    }
}

#[test]
fn restored_session_preferences_keep_only_the_view_options() {
    let mut view = SessionsView {
        show_idle: false,
        sort: Some((1, true)),
        page: InspectorPage::Plan,
        ..Default::default()
    };
    view.replace_rows(vec![row(1234, "active")]);
    view.select_pid(1234);
    let saved = serde_json::to_string(&view.preferences()).unwrap();
    assert!(!saved.contains("1234") && !saved.contains("SELECT"));
    let restored = SessionsView::reopen(serde_json::from_str(&saved).unwrap());
    assert!(restored.preferences() == view.preferences());
    assert!(restored.selected.is_none() && restored.requested_pid.is_none());
    assert!(restored.rows.is_empty() && restored.plan.is_none() && restored.confirm.is_none());
}

#[test]
fn refresh_filter_and_late_plan_follow_backend_and_query_identity() {
    let mut view = SessionsView::default();
    let idle = row(321, "idle");
    let mut tx = row(412, "idle in transaction");
    let mut restricted = row(730, "active");
    restricted.state = None;
    restricted.query = Some("<insufficient privilege>".into());
    view.select_pid(tx.pid);
    view.replace_rows(vec![idle.clone(), tx.clone(), restricted.clone()]);
    let target = tx.plan_target().unwrap();
    view.set_plan(target.clone(), vec!["Result".into()]);
    assert!(view.plan.is_some());
    assert!(query(&restricted).is_none());
    view.show_idle = false;
    view.sort = Some((0, false));
    view.reorder();
    assert_eq!(view.order, [1, 2]);
    tx.query_start = Some("new-query".into());
    view.replace_rows(vec![tx.clone(), restricted, idle.clone()]);
    assert_eq!(view.selected, Some(0));
    assert!(view.plan.is_none());
    view.set_plan(target, vec!["Result".into()]);
    assert!(view.plan.is_none());
    tx.backend_start = Some("replacement".into());
    view.replace_rows(vec![idle.clone(), tx]);
    assert!(view.selected.is_none());
    view.select_pid(idle.pid);
    assert!(view.show_idle);
    assert_eq!(view.selected, Some(0));
}

fn position(frame: &FullOutput, label: &str) -> Pos2 {
    frame
        .shapes
        .iter()
        .rev()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => {
                let center = Rect::from_min_size(t.pos, t.galley.size()).center();
                s.clip_rect.contains(center).then_some(center)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing visible widget: {label}"))
}

#[test]
fn session_grid_and_context_menu_target_the_clicked_row_in_both_layouts() {
    for width in [460., 1080.] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut view = SessionsView::default();
        let active = row(1553, "active");
        view.replace_rows(vec![row(1420, "idle"), active.clone()]);
        view.select_pid(1420);
        let frame = |view: &mut SessionsView, events| {
            let mut request = None;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 495.))),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                if let Some(r) = view.show(ui, true) {
                    request = Some(r);
                }
            });
            output.textures_delta.clear();
            (output, request)
        };
        let click = |pos, button| {
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: Default::default(),
                },
                Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        };
        frame(&mut view, vec![]);
        let (out, _) = frame(&mut view, vec![]);
        let pid_pos = position(&out, "1553");
        assert!(pid_pos.y < position(&out, "Plano de execução").y);
        position(
            &out,
            if width < 730. {
                "Detalhes"
            } else {
                "Detalhes da sessão"
            },
        );
        frame(&mut view, click(pid_pos, PointerButton::Secondary));
        let (out, _) = frame(&mut view, vec![]);
        assert_eq!(view.selected, Some(1));
        let cancel = position(&out, "Cancelar consulta");
        let (_, request) = frame(&mut view, click(cancel, PointerButton::Primary));
        assert!(request.is_none());
        let (out, _) = frame(&mut view, vec![]);
        position(&out, "Cancelar consulta?");
        let confirm = position(&out, "Cancelar consulta");
        let (_, request) = frame(&mut view, click(confirm, PointerButton::Primary));
        let Some(SessionRequest::Control(target, SessionAction::CancelQuery)) = request else {
            panic!("No confirmed cancellation at width {width}");
        };
        assert_eq!(Some(target), active.target(SessionAction::CancelQuery));
    }
}

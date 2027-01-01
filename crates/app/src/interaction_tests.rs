use crate::{model::*, provider::Session};
use database::{Catalog, DbObject, ObjectKind, Profile, QueryResult, ResultSet, Schema};
use egui::{Context, Event, RawInput, Rect, Shape, pos2, vec2};
use std::time::Instant;

#[path = "oracle_invalid_roundtrip.rs"]
mod oracle_invalid_roundtrip;

fn workspace(ctx: &Context, lines: usize, tables: u32) -> App {
    let mut app = App::new(
        ctx,
        Ok(settings::Settings {
            profiles: vec![Profile {
                name: "Teste".into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
    );
    app.settings_writer = None;
    let objects = (1..=tables)
        .map(|oid| DbObject {
            oid,
            name: format!("pedidos_{oid:05}"),
            kind: ObjectKind::Table,
            routine_name: None,
            return_type: None,
            routine_args: None,
            is_domain: false,
            ordered_set: false,
            table_options: None,
            size: Some("16 MB".into()),
            columns: vec![],
            sections: Default::default(),
        })
        .collect();
    app.connections[0].connecting = Some(Session::with_catalog(Catalog {
        schemas: vec![Schema {
            name: "public".into(),
            objects,
        }],
        ..Default::default()
    }));
    app.connections[0].open = true;
    app.poll();
    app.connections[0].open_tables_for_test("public");
    let sql = "select a.id, 'ação' from pedidos_00001 a where a.id = 1;\n".repeat(lines);
    let end = sql.chars().count();
    app.new_tab(None, sql, Some(0));
    let tab = app.tab_mut().unwrap();
    tab.editor.restore_selection([end; 2]);
    tab.output = Output::Finished(QueryResult {
        sets: vec![ResultSet {
            columns: (0..8).map(|i| format!("campo_{i}")).collect(),
            rows: (1..=100).map(|i| vec![Some(i.to_string()); 8]).collect(),
            ..Default::default()
        }],
        ..Default::default()
    });
    app
}

fn frame(app: &mut App, events: Vec<Event>) {
    let ctx = app.ctx.clone();
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1366., 768.))),
        events,
        ..Default::default()
    };
    app.raw_input_hook(&ctx, &mut input);
    ctx.run_ui(input, |ui| app.shell(ui))
        .drop_without_applying_deltas();
}

#[test]
fn editor_and_result_grid_number_dividers_meet_at_the_panel_boundary() {
    for (scale, font_size) in [(1.0, None), (1.5, None), (1.5, Some(24))] {
        let ctx = Context::default();
        ctx.set_pixels_per_point(scale);
        let mut app = workspace(&ctx, 1, 5);
        theme::set_font_preferences(
            &ctx,
            settings::FontPreferences {
                editor_style: settings::FontStyle {
                    size: font_size,
                    ..Default::default()
                },
                grid_style: settings::FontStyle {
                    size: font_size,
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        for line_count in [1, 1_000] {
            app.tab_mut().unwrap().editor.text = "select 1;\n".repeat(line_count).into();
            frame(&mut app, vec![]);
            let mut gutter_width = 0.0;
            let output = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1366., 768.))),
                    ..Default::default()
                },
                |ui| {
                    app.shell(ui);
                    gutter_width = app
                        .tab()
                        .unwrap()
                        .editor
                        .line_number_width(ui)
                        .max(data_grid::required_row_number_width(ui, 100));
                },
            );
            let header = output
                .shapes
                .iter()
                .find_map(|painted| match &painted.shape {
                    Shape::Text(text) if text.galley.text() == "#" => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap();
            let dividers: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|painted| match &painted.shape {
                    Shape::LineSegment { points: [a, b], .. }
                        if a.x == b.x && (a.x - (header.x + gutter_width / 2.)).abs() < 5. =>
                    {
                        Some((*a, *b))
                    }
                    _ => None,
                })
                .collect();
            let &(_, editor_end) = dividers
                .iter()
                .find(|(start, end)| end.y < header.y && end.y - start.y > 60.)
                .unwrap();
            let &(grid_start, _) = dividers
                .iter()
                .find(|(start, end)| start.y < header.y && end.y > header.y)
                .unwrap();
            output.drop_without_applying_deltas();
            assert_eq!(editor_end.x, grid_start.x);
            assert!(dividers.contains(&(editor_end, grid_start)));
        }
    }
}

#[test]
fn gdi_tab_press_draws_the_new_editor_and_drag_restores_the_previous_selection() {
    let ctx = Context::default();
    ctx.set_pixels_per_point(1.5);
    let mut app = App::new(
        &ctx,
        Ok(settings::Settings {
            profiles: vec![Profile::default(), Profile::default()],
            ..Default::default()
        }),
    );
    app.settings_writer = None;
    app.new_tab(None, "SELECT 1;".into(), Some(0));
    app.new_tab(None, "SELECT 2;".into(), Some(1));
    let first = app.tabs[0].id;
    let second = app.tabs[1].id;
    let draw = |app: &mut App, events| {
        ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1200., 700.))),
                events,
                ..Default::default()
            },
            |ui| {
                app.run_logic(ui.ctx());
                app.draw_ui(ui);
            },
        )
    };
    let button = |pos, pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    draw(&mut app, vec![]).drop_without_applying_deltas();
    let rect = ctx.read_response(app.tab_targets[0].0).unwrap().rect;
    let pos = rect.center();
    let close = rect.right_center() + vec2(10., 0.);
    draw(&mut app, vec![Event::PointerMoved(pos)]).drop_without_applying_deltas();
    let Some(hit) = app.pointer.area.get() else {
        panic!("expected a tab")
    };
    assert!(hit.contains(pos * 1.5));
    assert!(!hit.contains(close * 1.5));
    let shortcut = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    let pressed = draw(
        &mut app,
        vec![button(pos, true), shortcut(egui::Key::Enter)],
    );
    assert_eq!(app.active, Some(first));
    assert_eq!(app.selected, Some(0));
    assert!(app.dialog.is_none() && app.history.is_empty());
    assert!(
        pressed
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "SELECT 1;"))
    );
    pressed.drop_without_applying_deltas();
    draw(&mut app, vec![shortcut(egui::Key::W)]).drop_without_applying_deltas();
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(app.tabs[0].editor.text, "SELECT 1;");
    let below = pos + vec2(0., 70.);
    draw(&mut app, vec![Event::PointerMoved(below)]).drop_without_applying_deltas();
    assert_eq!((app.active, app.selected), (Some(second), Some(1)));
    draw(&mut app, vec![button(below, false)]).drop_without_applying_deltas();
    draw(
        &mut app,
        vec![Event::PointerMoved(close), button(close, true)],
    )
    .drop_without_applying_deltas();
    assert_eq!(app.active, Some(second));
    draw(
        &mut app,
        vec![Event::PointerMoved(below), button(below, false)],
    )
    .drop_without_applying_deltas();
    draw(&mut app, vec![Event::PointerMoved(pos), button(pos, true)])
        .drop_without_applying_deltas();
    let revision = app.navigation_revision;
    assert_eq!(app.active, Some(first));
    draw(&mut app, vec![button(pos, false)]).drop_without_applying_deltas();
    assert_eq!(app.active, Some(first));
    assert!(app.tab_press.is_none());
    assert_eq!(app.navigation_revision, revision);
    draw(&mut app, vec![Event::Text("/* test */".into())]).drop_without_applying_deltas();
    assert!(app.tabs[0].editor.text.contains("/* test */"));
    assert_eq!(app.tabs[1].editor.text, "SELECT 2;");
}

#[test]
fn repeated_ctrl_tab_in_a_single_batch_visits_only_the_final_editor() {
    let ctx = Context::default();
    let mut app = App::new(&ctx, Ok(Default::default()));
    app.settings_writer = None;
    for _ in 0..4 {
        app.new_tab(None, String::new(), None);
    }
    let key = |backward| Event::Key {
        key: egui::Key::Tab,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers {
            shift: backward,
            ..egui::Modifiers::COMMAND
        },
    };
    let revision = app.navigation_revision;
    for (events, target) in [
        (vec![key(false), key(false)], 1),
        (vec![key(true), key(false), key(true)], 0),
    ] {
        ctx.run_ui(
            RawInput {
                events,
                ..Default::default()
            },
            |ui| app.run_logic(ui.ctx()),
        )
        .drop_without_applying_deltas();
        assert_eq!(app.active, Some(app.tabs[target].id));
    }
    assert_eq!(app.navigation_revision, revision + 2);
}

#[test]
fn passive_regions_follow_physical_pixels_and_exclude_buttons_and_dialogs() {
    let ctx = Context::default();
    ctx.set_pixels_per_point(1.5);
    let mut app = workspace(&ctx, 120, 50);
    frame(&mut app, vec![]);
    let profile = pos2(152., 100.);
    frame(&mut app, vec![Event::PointerMoved(profile)]);
    let Some(profiles) = app.pointer.area.get() else {
        panic!("connection above the expanded tree")
    };
    let scale = ctx.pixels_per_point();
    assert!(profiles.contains(profile * scale));
    assert!(!profiles.contains(pos2(152., 50.) * scale)); // search
    assert!(!profiles.contains(pos2(app.layout.explorer_width - 2., 100.) * scale)); // splitter
    let pos = pos2(152., 401.);
    assert!(!profiles.contains(pos * scale));
    frame(&mut app, vec![Event::PointerMoved(pos)]);
    let Some(area) = app.pointer.area.get() else {
        panic!("visible table under pointer")
    };
    let row = app.connections[0].tree.hovered_row().unwrap();
    assert!(row.contains(pos));
    assert!(area.contains(pos * ctx.pixels_per_point()));
    assert!(area.contains(row.center() * ctx.pixels_per_point()));
    assert!(!area.contains((row.center() + vec2(0., row.height())) * scale));
    assert!(!area.contains(profile * scale));
    let next_row = row.center() + vec2(0., row.height());
    frame(&mut app, vec![Event::PointerMoved(next_row)]);
    assert!(app.pointer.area.get().unwrap().contains(next_row * scale));
    assert!(
        !app.pointer
            .area
            .get()
            .unwrap()
            .contains(row.center() * scale)
    );
    let text = pos2(605., 180.);
    frame(&mut app, vec![Event::PointerMoved(text)]);
    let Some(area) = app.pointer.area.get() else {
        panic!("visible SQL text under pointer")
    };
    assert!(area.contains(text * ctx.pixels_per_point()));
    assert!(!area.contains(pos * ctx.pixels_per_point()));
    // Locate a visible result cell from the grid layout at this scale.
    let cell = ctx.viewport(|v| {
        let widgets = &v.prev_pass.widgets;
        widgets
            .layers()
            .flat_map(|(_, layer)| layer)
            .find_map(|w| {
                widgets
                    .get(w.id.with((1_usize, 1_usize)))
                    .filter(|cell| cell.interact_rect.is_positive())
                    .map(|cell| cell.interact_rect)
            })
            .expect("second row and column of the result grid")
    });
    let grid = cell.center();
    frame(&mut app, vec![Event::PointerMoved(grid)]);
    let Some(area) = app.pointer.area.get() else {
        panic!("visible result cell under pointer")
    };
    assert!(
        area.contains(grid * ctx.pixels_per_point()),
        "{area:?} {cell:?}"
    );
    assert!(!area.contains((grid + vec2(0., cell.height())) * ctx.pixels_per_point()));
    assert!(!area.contains(text * ctx.pixels_per_point()));
    frame(&mut app, vec![Event::PointerMoved(pos)]);
    frame(&mut app, vec![Event::Text("select 42".into())]);
    assert!(app.tab().unwrap().editor.text.ends_with("select 42"));
    frame(
        &mut app,
        vec![Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.pointer.area.get().is_none());
    frame(
        &mut app,
        vec![Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    app.dialog = Some(Dialog::GettingStarted);
    frame(&mut app, vec![Event::PointerMoved(pos)]);
    assert!(app.pointer.area.get().is_none());
}

#[test]
fn moving_updates_the_hover_and_completion_disables_passive_regions() {
    use egui::{Key, Modifiers};
    let ctx = Context::default();
    let mut app = workspace(&ctx, 120, 50);
    frame(&mut app, vec![]);
    frame(&mut app, vec![Event::PointerMoved(pos2(560., 610.))]);
    assert!(app.pointer.area.get().unwrap().contains(pos2(560., 610.)));
    let text = pos2(620., 180.);
    frame(&mut app, vec![Event::PointerMoved(text)]);
    assert_eq!(ctx.pointer_hover_pos(), Some(text));
    assert!(app.pointer.area.get().unwrap().contains(text));
    frame(
        &mut app,
        vec![
            Event::ModifiersChanged(Modifiers::CTRL),
            Event::Key {
                key: Key::Space,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::CTRL,
            },
        ],
    );
    assert!(app.pointer.area.get().is_none());
    frame(&mut app, vec![Event::ModifiersChanged(Modifiers::NONE)]);
    // Completion is drawn by the editor without using egui's popup memory.
    assert!(app.pointer.area.get().is_none());
}

#[test]
fn tooltips_wait_one_second_on_each_target_in_both_themes() {
    for dark in [false, true] {
        let ctx = Context::default();
        theme::install(&ctx);
        theme::apply(&ctx, dark);
        let frame = |time, events| {
            let mut output = ctx.run_ui(
                RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(400., 200.))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.horizontal(|ui| {
                        ui.add_sized([100., 24.], egui::Button::new("Primeiro"))
                            .on_hover_text("Dica A");
                        ui.add_enabled_ui(false, |ui| {
                            ui.add_sized([100., 24.], egui::Button::new("Segundo"))
                                .on_disabled_hover_text("Dica B");
                        });
                    });
                },
            );
            output.textures_delta.clear();
            output
        };
        let has_hint = |output: &egui::FullOutput, label| {
            output
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == label))
        };

        frame(0., vec![]);
        for (time, pos, expected) in [
            (1., pos2(50., 12.), "Dica A"),
            (3., pos2(155., 12.), "Dica B"),
        ] {
            for output in [
                frame(time, vec![Event::PointerMoved(pos)]),
                frame(time + 0.999, vec![]),
            ] {
                assert!(!has_hint(&output, "Dica A"));
                assert!(!has_hint(&output, "Dica B"));
            }
            // The tooltip area can need a sizing pass at the deadline.
            frame(time + 1., vec![]);
            let output = frame(time + 1., vec![]);
            assert!(has_hint(&output, expected), "{expected}");
        }
    }
}

#[test]
fn idle_editor_tree_and_grid_stop_scheduling_visual_repaints_in_both_themes() {
    for dark in [false, true] {
        let ctx = Context::default();
        let mut app = workspace(&ctx, 120, 50);
        app.dark = dark;
        theme::apply(&ctx, dark);
        let mut tick = 0;
        for pos in [
            pos2(605., 180.),
            pos2(152., 100.),
            pos2(152., 401.),
            pos2(560., 610.),
        ] {
            // Advance only the input clock. Allow layout, tooltip and
            // deferred egui passes to settle after the pointer stops.
            for frame in 0..8 {
                tick += 1;
                let input = RawInput {
                    time: Some(f64::from(tick)),
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1366., 768.))),
                    events: if frame == 0 {
                        vec![Event::PointerMoved(pos)]
                    } else {
                        vec![]
                    },
                    ..Default::default()
                };
                let out = ctx.run_ui(input, |ui| app.shell(ui));
                if frame >= 6 {
                    assert!(app.pointer.area.get().is_some());
                    assert_eq!(
                        out.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
                        std::time::Duration::MAX,
                        "dark {dark}, pointer {pos:?}"
                    );
                }
                out.drop_without_applying_deltas();
            }
        }
    }
}

#[test]
fn a_wheel_notch_moves_the_full_line_distance_without_a_tail() {
    use egui::{Modifiers, MouseWheelSource, MouseWheelUnit, TouchPhase};
    let ctx = Context::default();
    let wheel = |modifiers, unit, source| Event::MouseWheel {
        unit,
        delta: vec2(0., -1.),
        modifiers,
        source,
        phase: TouchPhase::Move,
    };
    let step = ctx.options(|o| o.input_options.line_scroll_speed);
    let scroll = |events| {
        let mut raw = RawInput {
            events,
            ..Default::default()
        };
        crate::desktop::direct_wheel_steps(&mut raw);
        let mut delta = egui::Vec2::ZERO;
        ctx.run_ui(raw, |ui| delta = ui.input(|i| i.smooth_scroll_delta()))
            .drop_without_applying_deltas();
        delta
    };
    let notch = wheel(
        Modifiers::NONE,
        MouseWheelUnit::Line,
        MouseWheelSource::Unknown,
    );
    assert_eq!(
        scroll(vec![notch.clone(), notch.clone()]),
        vec2(0., -2. * step)
    );
    assert_eq!(scroll(vec![]), egui::Vec2::ZERO);
    let shift = wheel(
        Modifiers::SHIFT,
        MouseWheelUnit::Line,
        MouseWheelSource::Wheel,
    );
    assert_eq!(scroll(vec![shift]), vec2(-step, 0.));
    assert_eq!(scroll(vec![notch]), vec2(0., -step));
    assert_eq!(scroll(vec![]), egui::Vec2::ZERO);
    let untouched = vec![
        wheel(
            Modifiers::CTRL,
            MouseWheelUnit::Line,
            MouseWheelSource::Wheel,
        ),
        wheel(
            Modifiers::NONE,
            MouseWheelUnit::Point,
            MouseWheelSource::Trackpad,
        ),
    ];
    let mut raw = RawInput {
        events: untouched.clone(),
        ..Default::default()
    };
    crate::desktop::direct_wheel_steps(&mut raw);
    assert_eq!(raw.events, untouched);
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows desktop, runs in its own process"]
fn gdi_window_captures_one_workspace() {
    use winit::platform::windows::EventLoopBuilderExtWindows;

    let mut builder = winit::event_loop::EventLoop::with_user_event();
    builder.with_any_thread(true);
    capture_window(&mut builder.build().unwrap());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires an X11 display or Wayland compositor, runs in its own process"]
fn linux_window_captures_one_workspace() {
    use winit::platform::x11::EventLoopBuilderExtX11;

    let mut builder = winit::event_loop::EventLoop::with_user_event();
    // Both Unix backends share this event-loop option.
    builder.with_any_thread(true);
    capture_window(&mut builder.build().unwrap());
}

#[cfg(any(windows, target_os = "linux"))]
fn capture_window(events: &mut winit::event_loop::EventLoop<crate::native::UserEvent>) {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([960., 640.])
        .with_active(false);
    let mut starts = 0;
    let captured = Arc::new(AtomicBool::new(false));
    crate::native::software::run(events, viewport, |ctx| {
        starts += 1;
        let mut app = App::new(ctx, Ok(Default::default()));
        app.settings_writer = None;
        app.new_tab(None, "SELECT 42;".into(), None);
        let captured = captured.clone();
        ctx.on_end_pass(
            "capture workspace",
            Arc::new(move |ctx| {
                if captured.load(Ordering::Relaxed) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    let captured = captured.clone();
                    let repaint = ctx.clone();
                    ctx.request_screenshot(move |image| {
                        assert!(image.width() > 0 && image.height() > 0);
                        assert!(image.pixels().iter().any(|p| p != &image.pixels()[0]));
                        captured.store(true, Ordering::Relaxed);
                        repaint.request_repaint();
                    });
                }
            }),
        );
        app
    })
    .unwrap();
    assert_eq!(starts, 1);
    assert!(captured.load(Ordering::Relaxed));
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[test]
#[ignore = "requires a Windows desktop, runs in its own process"]
fn software_window_handles_worker_wakeup_and_close_while_minimized() {
    use egui::ViewportCommand;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use winit::platform::windows::EventLoopBuilderExtWindows;

    let mut events = winit::event_loop::EventLoop::with_user_event()
        .with_any_thread(true)
        .build()
        .unwrap();
    let viewport = egui::ViewportBuilder::default()
        .with_inner_size([960., 640.])
        .with_active(false);
    let closed = Arc::new(AtomicBool::new(false));
    crate::native::software::run(&mut events, viewport, |ctx| {
        let mut app = App::new(ctx, Ok(Default::default()));
        app.settings_writer = None;
        app.new_tab(None, "select 42;".into(), None);
        let started = AtomicBool::new(false);
        let closed = closed.clone();
        ctx.on_end_pass(
            "minimize then close",
            Arc::new(move |ctx| {
                if ctx.input(|i| i.viewport().close_requested()) {
                    closed.store(true, Ordering::Relaxed);
                } else if ctx.cumulative_frame_nr() > 0 && !started.swap(true, Ordering::Relaxed) {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    });
                } else if ctx.cumulative_frame_nr() == 0 {
                    ctx.request_repaint();
                }
            }),
        );
        app
    })
    .unwrap();
    assert!(closed.load(Ordering::Relaxed));
}

#[test]
#[ignore = "release CPU benchmark with synthetic sessions, no graphics driver"]
fn typing_and_hover() {
    for lines in [10, 1000, 10_000] {
        let ctx = Context::default();
        let mut app = workspace(&ctx, lines, 50_000);
        let mut time = 0.;
        let mut frame = |event: Option<Event>, dt: f64| {
            time += dt;
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1366., 768.))),
                time: Some(time),
                events: event.into_iter().collect(),
                ..Default::default()
            };
            let start = Instant::now();
            app.poll();
            let mut out = ctx.run_ui(input, |ui| app.shell(ui));
            let shapes = std::mem::take(&mut out.shapes);
            if time < 0.1 {
                assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().starts_with("pedidos_"))));
            }
            let meshes = crate::native::software::tessellate(&ctx, shapes, out.pixels_per_point);
            out.drop_without_applying_deltas();
            (start.elapsed().as_secs_f64() * 1000., meshes.len())
        };
        for _ in 0..12 {
            frame(None, 1. / 60.);
        }
        let mut hover = Vec::new();
        let mut count = 0;
        for i in 0..240 {
            let pos = pos2(150., 350. + (i * 7 % 360) as f32);
            let (ms, meshes) = frame(Some(Event::PointerMoved(pos)), 1. / 120.);
            hover.push(ms);
            count += meshes;
        }
        let input = "select 1234567890; ".repeat(5);
        let mut typing: Vec<_> = input
            .chars()
            .map(|c| frame(Some(Event::Text(c.to_string())), 0.06).0)
            .collect();
        assert!(app.tab().unwrap().editor.text.ends_with(&input));
        println!("{lines} lines, {} meshes/frame", count / hover.len());
        for (name, samples) in [("hover", &mut hover), ("typing", &mut typing)] {
            samples.sort_by(f64::total_cmp);
            println!(
                "{name} n={} p50={:.3} ms p95={:.3} ms",
                samples.len(),
                samples[samples.len() / 2],
                samples[samples.len() * 95 / 100]
            );
        }
    }
}

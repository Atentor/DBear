use crate::{model::*, provider::Session};
use database::{Catalog, DbObject, ObjectKind, Profile, QueryResult, ResultSet, Schema};
use egui::{Context, Event, RawInput, Rect, Shape, pos2, vec2};
use std::time::Instant;

#[path = "oracle_invalid_roundtrip.rs"]
mod oracle_invalid_roundtrip;

pub(crate) fn open_tables(conn: &mut Connection, schema_name: &str) {
    let root = egui::Id::unique("server");
    let db = root.with(("db", conn.live.as_ref().unwrap().info.database.as_str()));
    let schema = egui::Id::unique(("schema", schema_name));
    let path = [
        root,
        root.with("dbs"),
        db,
        db.with("schemas"),
        schema,
        schema.with(ObjectKind::Table),
    ];
    conn.tree.restore_expansion(
        path.windows(2)
            .map(|pair| (pair[1].value(), pair[0].value()))
            .collect(),
    );
}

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
    open_tables(&mut app.connections[0], "public");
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
    eframe::App::raw_input_hook(app, &ctx, &mut input);
    ctx.run_ui(input, |ui| app.shell(ui))
        .drop_without_applying_deltas();
}

#[test]
fn passive_regions_follow_physical_pixels_and_exclude_buttons_and_dialogs() {
    let ctx = Context::default();
    ctx.set_pixels_per_point(1.5);
    let mut app = workspace(&ctx, 120, 50);
    frame(&mut app, vec![]);
    let pos = pos2(152., 401.);
    frame(&mut app, vec![Event::PointerMoved(pos)]);
    let Some(PassiveArea::Tree(area)) = app.pointer.area.get() else {
        panic!("visible table under pointer")
    };
    let row = app.connections[0].tree.hovered_row().unwrap();
    assert!(row.contains(pos));
    assert!(area.contains(pos * ctx.pixels_per_point()));
    assert!(area.contains(row.center() * ctx.pixels_per_point()));
    let text = pos2(605., 180.);
    frame(&mut app, vec![Event::PointerMoved(text)]);
    let Some(PassiveArea::Text(area)) = app.pointer.area.get() else {
        panic!("visible SQL text under pointer")
    };
    assert!(area.contains(text * ctx.pixels_per_point()));
    assert!(!area.contains(pos * ctx.pixels_per_point()));
    frame(&mut app, vec![Event::PointerMoved(pos2(560., 610.))]);
    // At fractional scaling the sample point can fall on a cell boundary.
    let cell = ctx.viewport(|v| v.hits.click.expect("grid cell").interact_rect);
    let grid = cell.center();
    frame(&mut app, vec![Event::PointerMoved(grid)]);
    let Some(PassiveArea::Hover(area)) = app.pointer.area.get() else {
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
    app.dialog = Some(Dialog::Shortcuts);
    frame(&mut app, vec![Event::PointerMoved(pos)]);
    assert!(app.pointer.area.get().is_none());
}

#[test]
fn moving_clears_the_old_hover_until_the_next_point_or_a_popup() {
    use egui::{Key, Modifiers};
    let ctx = Context::default();
    let mut app = workspace(&ctx, 120, 50);
    frame(&mut app, vec![]);
    frame(&mut app, vec![Event::PointerMoved(pos2(560., 610.))]);
    assert!(matches!(
        app.pointer.area.get(),
        Some(PassiveArea::Hover(_))
    ));
    app.pointer.area.set(Some(PassiveArea::Moving));
    frame(&mut app, vec![Event::PointerMoved(pos2(500., 412.))]);
    frame(&mut app, vec![]);
    assert!(ctx.pointer_hover_pos().is_none());
    assert_eq!(app.pointer.area.get(), Some(PassiveArea::Moving));
    app.pointer.area.set(None);
    let text = pos2(620., 180.);
    frame(&mut app, vec![Event::PointerMoved(text)]);
    assert_eq!(ctx.pointer_hover_pos(), Some(text));
    assert!(matches!(app.pointer.area.get(), Some(PassiveArea::Text(_))));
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
fn tooltips_sleep_until_the_delay_instead_of_polling_pointer_velocity() {
    for dark in [false, true] {
        let ctx = Context::default();
        theme::install(&ctx);
        theme::apply(&ctx, dark);
        let frame = |time, events| {
            ctx.run_ui(
                RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.button("Ação").on_hover_text("Dica");
                },
            )
        };
        for i in 0..5 {
            frame(
                1. + i as f64 * 0.008,
                vec![Event::PointerMoved(pos2(8. + 3. * i as f32, 12.))],
            )
            .drop_without_applying_deltas();
        }
        frame(1.040, vec![]).drop_without_applying_deltas();
        let waiting = frame(1.048, vec![]);
        assert!(ctx.input(|i| i.pointer.is_moving()));
        let delay = waiting.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        assert!((0.4..=0.5).contains(&delay.as_secs_f32()), "{delay:?}");
        waiting.drop_without_applying_deltas();
        frame(1.6, vec![]).drop_without_applying_deltas();
        let shown = frame(1.7, vec![]);
        assert!(
            shown
                .shapes
                .iter()
                .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Dica"))
        );
        shown.drop_without_applying_deltas();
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
        for pos in [pos2(605., 180.), pos2(152., 401.), pos2(560., 610.)] {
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
#[ignore = "requires a Windows desktop and a working OpenGL driver"]
fn native_graphics_fallback_creates_one_workspace() {
    use eframe::{Renderer, egui_wgpu::WgpuSetup, wgpu::DeviceType};
    use std::sync::Arc;
    use winit::platform::windows::EventLoopBuilderExtWindows;

    let mut events = winit::event_loop::EventLoop::with_user_event()
        .with_any_thread(true)
        .build()
        .unwrap();
    let mut options = eframe::NativeOptions {
        renderer: Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default()
            .with_decorations(false)
            .with_active(false),
        persist_window: false,
        ..Default::default()
    };
    // Reproduce a Windows machine where WGPU only has a software adapter.
    // If none is installed, exercise failed adapter selection instead.
    let WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup else {
        unreachable!();
    };
    setup.native_adapter_selector = Some(Arc::new(|adapters, surface| {
        let cpu = adapters.iter().find(|a| {
            a.get_info().device_type == DeviceType::Cpu
                && surface.is_none_or(|s| a.is_surface_supported(s))
        });
        println!("CPU adapter: {:?}", cpu.map(|a| a.get_info().name));
        cpu.cloned().ok_or_else(|| "No CPU adapter".into())
    }));
    let mut starts = 0;
    crate::native::run(&mut events, options, |cc| {
        starts += 1;
        assert!(cc.gl.is_some());
        let mut app = App::new(&cc.egui_ctx, Ok(Default::default()));
        app.settings_writer = None;
        cc.egui_ctx.on_end_pass(
            "close smoke window",
            Arc::new(|ctx| ctx.send_viewport_cmd(egui::ViewportCommand::Close)),
        );
        app
    })
    .unwrap();
    assert_eq!(starts, 1);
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
            let meshes = ctx.tessellate(shapes, out.pixels_per_point);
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

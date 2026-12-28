use crate::{model::*, provider::Session};
use database::{Catalog, DbObject, ObjectKind, Profile, QueryResult, ResultSet, Schema};
use egui::{Context, Event, RawInput, Rect, Shape, pos2, vec2};
use std::time::Instant;

fn workspace(ctx: &Context, lines: usize, tables: u32) -> App {
    let mut app = App::new(
        ctx,
        Ok(settings::Settings {
            profiles: vec![Profile {
                name: "Teste".into(),
                ..Default::default()
            }],
            performance: settings::Performance::Legacy,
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

#[test]
fn only_passive_tree_rows_are_coalesced_in_window_pixels() {
    let ctx = Context::default();
    ctx.set_pixels_per_point(1.5);
    let mut app = workspace(&ctx, 120, 50);
    let frame = |app: &mut App, events| {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1366., 768.))),
            events,
            ..Default::default()
        };
        ctx.run_ui(input, |ui| app.shell(ui))
            .drop_without_applying_deltas();
    };
    frame(&mut app, vec![]);
    let pos = pos2(152., 401.);
    frame(&mut app, vec![Event::PointerMoved(pos)]);
    let hover = app.tree_hover.get().expect("visible table under pointer");
    assert!(hover.row.contains(pos * ctx.pixels_per_point()));
    assert!(!hover.row.contains(pos));
    assert!(hover.area.contains_rect(hover.row));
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
    assert!(app.tree_hover.get().is_none());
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
    assert!(app.tree_hover.get().is_none());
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

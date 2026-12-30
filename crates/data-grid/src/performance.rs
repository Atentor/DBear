//! Reproduce with cargo test -p data-grid --release grid_workload -- --ignored --nocapture
use super::*;
use std::{
    hint::black_box,
    time::{Duration, Instant},
};

// Measure time to completed order, including the worker. Drive the egui slices
// immediately without adding vsync or the intentional text-input debounce.
fn finish(grid: &mut DataGrid, ctx: &egui::Context, set: &ResultSet, slices: &mut Vec<Duration>) {
    let start = Instant::now();
    while grid.ordering.is_some() {
        assert!(start.elapsed().as_secs() < 30);
        let step = Instant::now();
        grid.advance_order(ctx, set);
        slices.push(step.elapsed());
        if matches!(grid.ordering, Some(order::Task::Sort(_))) {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

fn measure(mut step: impl FnMut(usize), samples: usize, name: &str) {
    let mut elapsed = Vec::with_capacity(samples);
    for i in 0..samples {
        let start = Instant::now();
        step(i);
        elapsed.push(start.elapsed());
    }
    elapsed.sort_unstable();
    println!(
        "{name}: n={samples} median={:.3}ms p95={:.3}ms",
        elapsed[samples / 2].as_secs_f64() * 1000.,
        elapsed[(samples * 95).div_ceil(100) - 1].as_secs_f64() * 1000.
    );
}

fn records(rows: std::ops::Range<usize>) -> Vec<Vec<Option<String>>> {
    rows.map(|r| {
        let n = (r * 7919) % 100_003;
        vec![
            Some(format!("{n}.013")),
            Some(format!("row {r}")),
            None,
            Some("active".into()),
            Some(format!("User {n}")),
            Some(format!("File {n}")),
            Some("12".into()),
            Some("x".repeat(80)),
        ]
    })
    .collect()
}

#[test]
#[ignore = "release CPU benchmark including tessellation, excludes GPU and database"]
fn grid_mouse_outside() {
    let set = ResultSet {
        columns: (0..8).map(|i| format!("campo_{i}")).collect(),
        rows: records(0..100),
        ..Default::default()
    };
    let mut grid = DataGrid::default();
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut frame = |i| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1038., 300.))),
            events: vec![Event::PointerMoved(pos2(-140., (i % 300) as f32))],
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| grid.show(ui, &set));
        let meshes = ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point);
        out.drop_without_applying_deltas();
        black_box(meshes.len())
    };
    for i in 0..10 {
        frame(i);
    }
    println!("meshes/frame={}", frame(10));
    measure(
        |i| {
            frame(i);
        },
        500,
        "pointer outside grid",
    );
}

#[test]
#[ignore = "release CPU benchmark with egui, excludes GPU and database"]
fn grid_workload() {
    let mut set = ResultSet {
        columns: (0..8).map(|i| format!("col{i}")).collect(),
        column_types: vec!["numeric".into()],
        rows: records(0..100_000),
        ..Default::default()
    };
    let mut grid = DataGrid::default();
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut frame = |scroll| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(1280., 720.))),
            events: if scroll {
                vec![
                    Event::PointerMoved(pos2(140., 110.)),
                    Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: vec2(0., -ROW),
                        phase: egui::TouchPhase::Move,
                        source: egui::MouseWheelSource::Unknown,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            } else {
                vec![]
            },
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| grid.show(ui, &set));
        black_box(out.shapes.len());
        out.drop_without_applying_deltas();
    };
    for _ in 0..5 {
        frame(false);
    }
    measure(|_| frame(false), 120, "visible frame");
    measure(|_| frame(true), 120, "scroll frame");
    measure(
        |i| {
            grid.select((i * 991, i % 8), false);
            black_box(grid.selection.count);
        },
        100,
        "select cell",
    );
    measure(
        |_| {
            grid.select_all();
            black_box(grid.selection.count);
        },
        20,
        "select all",
    );
    let mut slices = Vec::new();
    measure(
        |_| {
            grid.search = "absent".into();
            grid.reorder(&set);
            finish(&mut grid, &ctx, &set, &mut slices);
            assert!(grid.order.is_empty());
        },
        7,
        "filter absent",
    );
    grid.search.clear();
    measure(
        |_| {
            grid.sorting = Some((0, Direction::Ascending));
            grid.reorder(&set);
            finish(&mut grid, &ctx, &set, &mut slices);
            assert_eq!(grid.order.len(), set.rows.len());
        },
        7,
        "numeric sort",
    );
    let mut batches = (0..10)
        .map(|i| {
            let start = 100_000 + 1000 * i;
            records(start..start + 1000)
        })
        .collect::<Vec<_>>()
        .into_iter();
    let mut page_slices = Vec::new();
    measure(
        |_| {
            let started = Instant::now();
            grid.append(&mut set, batches.next().unwrap());
            page_slices.push(started.elapsed());
            finish(&mut grid, &ctx, &set, &mut page_slices);
            assert_eq!(grid.order.len(), set.rows.len());
        },
        10,
        "append sorted page",
    );
    println!(
        "longest foreground ordering slice: {:?}",
        slices.iter().max()
    );
    println!(
        "longest foreground page slice: {:?}",
        page_slices.iter().max()
    );
}

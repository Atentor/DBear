//! Run with cargo test -p sql-editor --release --test performance -- --ignored --nocapture --test-threads=1
use egui::{Context, Event, RawInput, Rect, pos2, vec2};
use sql_editor::SqlEditor;
use std::{fmt::Write, time::Instant};

#[test]
#[ignore = "reproducible CPU benchmark, no graphics driver"]
fn long_script() {
    script_frames(10_000);
}

#[test]
#[ignore = "reproducible CPU benchmark, no graphics driver"]
fn regular_scripts() {
    for lines in [10, 1000] {
        script_frames(lines);
    }
}

fn script_frames(lines: usize) {
    let ctx = Context::default();
    theme::install(&ctx);
    let mut script = String::new();
    for i in 0..lines {
        writeln!(
            script,
            "select a.id, 'ação' from orders a where a.id = {i};"
        )
        .unwrap();
    }
    let bytes = script.len();
    let end = script.chars().count();
    let mut editor = SqlEditor::new(script);
    editor.restore_selection([end; 2]);
    editor.request_focus();
    let frame = |editor: &mut SqlEditor, events| {
        let input = RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 660.))),
            ..Default::default()
        };
        let t = Instant::now();
        let mut output = ctx.run_ui(input, |ui| editor.show(ui));
        std::hint::black_box(
            ctx.tessellate(std::mem::take(&mut output.shapes), output.pixels_per_point),
        );
        output.drop_without_applying_deltas();
        t.elapsed().as_secs_f64() * 1000.
    };
    let first = frame(&mut editor, vec![]);
    for _ in 0..3 {
        frame(&mut editor, vec![]);
    }
    let mut warm: Vec<_> = (0..30).map(|_| frame(&mut editor, vec![])).collect();
    let move_pointer = |editor: &mut SqlEditor, i: usize| {
        frame(
            editor,
            vec![Event::PointerMoved(pos2(6., 10. + 12. * i as f32))],
        )
    };
    let mut pointer: Vec<_> = (0..30).map(|i| move_pointer(&mut editor, i)).collect();
    let mut typing: Vec<_> = "select 1234567890;"
        .chars()
        .map(|c| frame(&mut editor, vec![Event::Text(c.to_string())]))
        .collect();
    assert!(editor.text.ends_with("\nselect 1234567890;"));
    // Include the deferred analysis after a burst of typing.
    let settle = (0..10)
        .map(|_| frame(&mut editor, vec![]))
        .fold(0., f64::max);
    let mut jump = Vec::new();
    for index in [0, end / 2, end, end / 3, 0] {
        editor.restore_selection([index; 2]);
        for _ in 0..3 {
            jump.push(frame(&mut editor, vec![]));
        }
    }
    editor.restore_selection([0, end]);
    for _ in 0..3 {
        frame(&mut editor, vec![]);
    }
    let mut selection: Vec<_> = (0..10).map(|i| move_pointer(&mut editor, i)).collect();
    println!("SQL {bytes} bytes, {lines} statements, first {first:.3} ms");
    println!("post-typing n=10 maximum {settle:.3} ms");
    for (action, times) in [
        ("warm", &mut warm),
        ("pointer", &mut pointer),
        ("typing", &mut typing),
        ("jump", &mut jump),
        ("selection", &mut selection),
    ] {
        times.sort_by(f64::total_cmp);
        println!(
            "{action} n={} p50 {:.3} ms p95 {:.3} ms",
            times.len(),
            times[times.len() / 2],
            times[times.len() * 95 / 100],
        );
    }
}

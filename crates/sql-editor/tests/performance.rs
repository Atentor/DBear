//! Run with cargo test -p sql-editor --release --test performance -- --ignored --nocapture --test-threads=1
use egui::{Context, Event, Key, Modifiers, RawInput, Rect, pos2, vec2};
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

#[test]
#[ignore = "reproducible tab-return benchmark, no graphics driver"]
fn return_to_scripts() {
    for lines in [10, 1000, 2048, 10_000, 50_000, 1] {
        let text = if lines == 1 {
            format!("select '{}';", "a".repeat(128 * 1024))
        } else {
            "select a.id, 'ação' from orders a where a.id = 42;\n".repeat(lines)
        };
        let ctx = Context::default();
        theme::install(&ctx);
        let mut first = SqlEditor::new(text);
        let mut second = SqlEditor::new("select 2;");
        let frame = |editor: &mut SqlEditor, events| {
            let start = Instant::now();
            let mut out = ctx.run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 660.))),
                    events,
                    ..Default::default()
                },
                |ui| editor.show(ui),
            );
            std::hint::black_box(
                ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point),
            );
            out.drop_without_applying_deltas();
            start.elapsed().as_secs_f64() * 1000.
        };
        first.request_focus();
        let cold = frame(&mut first, vec![]);
        let estimate = |editor: &SqlEditor| {
            let start = Instant::now();
            std::hint::black_box(editor.view_cache_bytes());
            start.elapsed().as_secs_f64() * 1000.
        };
        let first_estimate = estimate(&first);
        let mut estimates = Vec::new();
        if lines > 10 {
            for _ in 0..30 {
                frame(
                    &mut first,
                    vec![
                        Event::PointerMoved(pos2(240., 160.)),
                        Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: vec2(0., -960.),
                            modifiers: Modifiers::NONE,
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Unknown,
                        },
                    ],
                );
                estimates.push(estimate(&first));
            }
            first.restore_selection([0; 2]);
            frame(&mut first, vec![]);
        }
        let mut retained = Vec::new();
        let mut evicted = Vec::new();
        let mut select_all = Vec::new();
        let command = |pressed| Event::Key {
            key: Key::A,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        };
        for _ in 0..3 {
            for run in 0..3 {
                for _ in 0..30 {
                    first.deactivate_view();
                    if run == 1 {
                        first.evict_view_cache();
                    }
                    second.request_focus();
                    frame(&mut second, vec![]);
                    first.request_focus();
                    if run == 2 {
                        let time = frame(&mut first, vec![command(true)]);
                        assert_eq!(first.current_sql(), first.text.trim_ascii());
                        select_all.push(time);
                        frame(&mut first, vec![command(false)]);
                        first.restore_selection([0; 2]);
                        frame(&mut first, vec![]);
                    } else {
                        let time = frame(&mut first, vec![]);
                        if run == 1 {
                            evicted.push(time);
                        } else {
                            retained.push(time);
                        }
                    }
                    assert!(first.view_cache_ready(), "{lines} lines");
                }
            }
        }
        println!(
            "return, {lines} source lines, {} bytes, {} cache bytes, cold {cold:.3} ms, first estimate {first_estimate:.3} ms",
            first.text.len(),
            first.view_cache_bytes(),
        );
        for (phase, times) in [
            ("retained", &mut retained),
            ("evicted", &mut evicted),
            ("select all", &mut select_all),
            ("after scrolling, estimate cache", &mut estimates),
        ] {
            if times.is_empty() {
                continue;
            }
            times.sort_by(f64::total_cmp);
            println!(
                "{phase} n={} p50 {:.3} ms p95 {:.3} ms max {:.3} ms >50 ms {} >100 ms {}",
                times.len(),
                times[times.len() / 2],
                times[times.len() * 95 / 100],
                times.last().unwrap(),
                times.iter().filter(|&&time| time > 50.).count(),
                times.iter().filter(|&&time| time > 100.).count(),
            );
        }
    }
}

#[test]
#[ignore = "reproducible wheel scrolling benchmark, no graphics driver"]
fn wheel_scroll() {
    for (lines, selected) in [(10_000, false), (50_000, false), (10_000, true)] {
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
        let mut editor = SqlEditor::new(script);
        if selected {
            editor.restore_selection([editor.text.chars().count(), 0]);
        }
        editor.request_focus();
        let mut times = Vec::new();
        let mut last_line = 0;
        for frame in 0..100 {
            let mut events = vec![Event::PointerMoved(pos2(240., 140.))];
            if frame >= 4 {
                events.push(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0., -120.),
                    modifiers: Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                });
            }
            let input = RawInput {
                events,
                time: Some(frame as f64 / 60.),
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1100., 660.))),
                ..Default::default()
            };
            let start = Instant::now();
            let mut out = ctx.run_ui(input, |ui| editor.show(ui));
            if frame == 99 {
                last_line = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text().len() < 8 => {
                            t.galley.text().parse::<usize>().ok()
                        }
                        _ => None,
                    })
                    .max()
                    .unwrap();
            }
            std::hint::black_box(
                ctx.tessellate(std::mem::take(&mut out.shapes), out.pixels_per_point),
            );
            out.drop_without_applying_deltas();
            if frame >= 4 {
                times.push(start.elapsed().as_secs_f64() * 1000.);
            }
        }
        assert!(last_line > 400, "wheel stopped at line {last_line}");
        times.sort_by(f64::total_cmp);
        println!(
            "wheel {lines} lines, selected={selected}, last line {last_line}, p50 {:.3} ms p95 {:.3} ms",
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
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
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let mut cycle = Vec::new();
    for _ in 0..15 {
        for (letter, text) in [(Key::A, "a"), (Key::Backspace, "")] {
            let mut down = vec![key(letter)];
            if !text.is_empty() {
                down.push(Event::Text(text.into()));
            }
            let mut up = key(letter);
            if let Event::Key { pressed, .. } = &mut up {
                *pressed = false;
            }
            cycle.push(
                frame(&mut editor, down)
                    + frame(&mut editor, vec![up])
                    + frame(&mut editor, vec![]),
            );
        }
    }
    assert!(editor.text.ends_with("\nselect 1234567890;"));
    let mut enter = Vec::new();
    for _ in 0..24 {
        frame(&mut editor, vec![Event::Text("select 7;".into())]);
        enter.push(frame(&mut editor, vec![key(Key::Enter)]));
    }
    let half = editor.text.floor_char_boundary(editor.text.len() / 2);
    let middle = editor.text[..half].rfind('\n').unwrap() + 1;
    let pos = editor.text[..middle].chars().count();
    editor.restore_selection([pos; 2]);
    for _ in 0..3 {
        frame(&mut editor, vec![]);
    }
    let mut edits = Vec::new();
    for _ in 0..20 {
        edits.push(frame(&mut editor, vec![Event::Text("ç".into())]));
        edits.push(frame(&mut editor, vec![key(Key::Backspace)]));
    }
    assert!(editor.text[middle..].starts_with("select"));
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
        ("cycle", &mut cycle),
        ("enter", &mut enter),
        ("middle", &mut edits),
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

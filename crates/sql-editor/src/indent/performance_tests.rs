//! cargo test --locked -p sql-editor --release --lib indent::performance_tests -- --ignored --nocapture --test-threads=1
//! Measures the formatter alone. Input generation and assertions are untimed.
use super::{format_prefix, format_sql, integrity};
use database::Engine::{self, Oracle, PostgreSql};
use std::{hint::black_box, time::Instant};

#[test]
#[ignore = "local egui frame timings for asynchronous indentation"]
fn editor_frames_for_large_manual_format() {
    use crate::SqlEditor;
    let ctx = crate::test_context();
    let row = "select id,name from clients where active=1 and name='ação';\n";
    let sql = row.repeat(1024 * 1024 / row.len());
    let frame = |editor: &mut SqlEditor| {
        let start = Instant::now();
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Default::default(),
                    egui::vec2(900., 520.),
                )),
                ..Default::default()
            },
            |ui| editor.show(ui),
        )
        .drop_without_applying_deltas();
        start.elapsed()
    };
    for _ in 0..3 {
        let mut editor = SqlEditor::new(&sql);
        editor.request_focus();
        frame(&mut editor);
        editor
            .highlighted
            .as_mut()
            .unwrap()
            .finish_index(editor.engine, &mut editor.brackets);
        frame(&mut editor);
        let start = Instant::now();
        editor.request_indent();
        let launch = frame(&mut editor);
        assert!(editor.indent_pending());
        let mut busiest = launch;
        while editor.indent_pending() {
            assert!(start.elapsed().as_secs() < 10);
            std::thread::sleep(std::time::Duration::from_millis(2));
            busiest = busiest.max(frame(&mut editor));
        }
        let done = start.elapsed();
        assert!(editor.text.starts_with("select id, name\n  from clients"));
        eprintln!("egui 1 MiB: launch {launch:?}, slowest frame {busiest:?}, elapsed {done:?}");
    }
}

fn measure(name: &str, engine: Engine, source: &str, run: impl Fn(&str) -> String) -> String {
    let example = run(source);
    assert!(integrity::preserved(engine, source, &example), "{name}");
    let samples = match source.len() {
        0..=1024 => 101,
        1025..=16384 => 21,
        16385..=131072 => 7,
        _ => 3,
    };
    let mut timings = Vec::with_capacity(samples);
    let mut changes = 0;
    for _ in 0..samples {
        let start = Instant::now();
        let result = black_box(run(black_box(source)));
        timings.push(start.elapsed().as_secs_f64() * 1_000.);
        changes += usize::from(result != source);
        assert!(result == source || result == example, "{name}");
    }
    timings.sort_unstable_by(f64::total_cmp);
    eprintln!(
        "{engine:?} {name}: {} bytes, median {:.3} ms, max {:.3} ms, formatted {changes}/{samples}",
        source.len(),
        timings[samples / 2],
        timings[samples - 1]
    );
    example
}

#[test]
#[ignore = "local SQL formatter CPU benchmark"]
fn ordinary_statements_and_routines() {
    let query = "SELECT a.id,a.name FROM accounts a WHERE a.status=1 AND a.name='ação';";
    let window = "WITH totals AS (SELECT id,SUM(amount) OVER (PARTITION BY id ORDER BY created \
                  ROWS BETWEEN 3 PRECEDING AND CURRENT ROW) total FROM entries) \
                  SELECT id,total FROM totals WHERE total>0 ORDER BY id;";
    for engine in [PostgreSql, Oracle] {
        for (label, source) in [("SELECT", query), ("CTE + window", window)] {
            let result = measure(label, engine, source, |s| format_sql(engine, s, "\n"));
            assert!(result.contains("\n  FROM "));
        }
        let prefix = "UPDATE clients SET active=1 WHERE id=:id AND ";
        let result = measure("typing AND", engine, prefix, |s| {
            format_prefix(engine, s, "\n", false).0
        });
        assert!(result.ends_with("\n   AND "));
    }
    for (engine, source) in [
        (
            PostgreSql,
            "DO $b$BEGIN IF ok THEN EXECUTE 'SELECT  1'; END IF; END;$b$;",
        ),
        (
            Oracle,
            "BEGIN IF ok THEN EXECUTE IMMEDIATE 'SELECT  1'; END IF; END;\n/",
        ),
    ] {
        let result = measure("routine", engine, source, |s| format_sql(engine, s, "\n"));
        assert!(result.contains("\n    IF ok THEN") && result.contains("'SELECT  1'"));
    }
}

#[test]
#[ignore = "local SQL formatter CPU benchmark"]
fn large_scripts_and_adversarial_inputs() {
    let row = "SELECT id,name FROM clients WHERE active=1 AND name='ação';\n";
    for bytes in [16 * 1024, 128 * 1024, 1024 * 1024] {
        let script = row.repeat(bytes / row.len());
        measure("many statements", PostgreSql, &script, |s| {
            format_sql(PostgreSql, s, "\n")
        });
    }
    // Exercise a single large in-progress command independently from the
    // document above. Report skips as skips, not as fast formatting.
    for n in [512, 4096, 32768] {
        let dense = format!("SELECT {}id FROM t WHERE ", "a,".repeat(n));
        measure("dense prefix", PostgreSql, &dense, |s| {
            format_prefix(PostgreSql, s, "\n", false).0
        });
    }
    let deep = format!("SELECT {}id{} FROM t", "(".repeat(4096), ")".repeat(4096));
    let result = measure("deep nesting", Oracle, &deep, |s| {
        format_sql(Oracle, s, "\n")
    });
    assert!(result == deep);
}

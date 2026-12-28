use super::*;
use crate::{SqlEditor, test_context};
use egui::{Event, Key, Modifiers, RawInput, pos2, vec2};

#[test]
fn incremental_offsets_match_a_full_scan_across_utf8_and_line_boundaries() {
    let mut index = Brackets::default();
    let mut cache = None;
    let base = "á\t🐻;\r\n\nselect 'ação';\r\n";
    let pad = "select '🐻';\n".repeat(95);
    let original = format!("{pad}{base}{pad}");
    let engine = Engine::PostgreSql;
    for (at, ch) in base.char_indices() {
        for replacement in ["", "à", "🐼\t", "\r\n\n", "\nç;\n", "x"] {
            Document::sync(&mut cache, &mut index, engine, &original);
            let mut edited = original.clone();
            let byte = pad.len() + at;
            edited.replace_range(byte..byte + ch.len_utf8(), replacement);
            Document::sync(&mut cache, &mut index, engine, &edited);
            let doc = cache.as_ref().unwrap();
            assert_eq!(doc.count(), edited.split('\n').count());
            for (i, (byte, _)) in edited.char_indices().enumerate() {
                assert_eq!(doc.cursor_byte(i), byte);
            }
            assert_eq!(doc.cursor_byte(edited.chars().count()), edited.len());
        }
    }
}

#[test]
fn successive_buffer_mutations_preserve_offsets_across_cursor_moves_and_undo() {
    let mut index = Brackets::default();
    let mut cache = None;
    let mut text = "select '🐻';\r\n\tselect 'á';\nselect 'fim';".to_owned();
    Document::sync(&mut cache, &mut index, Engine::PostgreSql, &text);
    let mut buffer = cache.as_ref().unwrap().buffer(text.clone(), 20);
    for (start, end, replacement) in [
        (18, 18, "🐼"),
        (11, 20, "ç"),
        (0, 2, "s"),
        (17, 22, "\tá\n"),
    ] {
        let range = CharIndex(start)..CharIndex(end);
        buffer.delete_char_range(range.clone());
        text.delete_char_range(range);
        buffer.insert_text(replacement, CharIndex(start));
        text.insert_text(replacement, CharIndex(start));
        assert_eq!(buffer.text, text);
    }
    buffer.replace_with("água");
    buffer.insert_text("!", CharIndex(4));
    assert_eq!(buffer.text, "água!");
}

#[test]
fn edits_reuse_unchanged_rows_but_refresh_multiline_syntax() {
    let ctx = test_context();
    let mut index = Brackets::default();
    let mut cache = None;
    let engine = Engine::PostgreSql;
    let mut layout = |sql: &str| {
        Document::sync(&mut cache, &mut index, engine, sql);
        let doc = cache.as_mut().unwrap();
        ctx.run_ui(Default::default(), |ui| {
            doc.layout(
                ui,
                engine,
                &index,
                Rect::from_min_size(pos2(0., 0.), vec2(820., 160.)),
            );
        })
        .drop_without_applying_deltas();
        [0, 2, 100].map(|i| Arc::clone(doc.lines[i].layout.as_ref().unwrap()))
    };
    let tail = "\tselect 'á';\n".repeat(150);
    let before = layout(&format!("select 1;\nselect 2;\n{tail}"));
    let after = layout(&format!("select 1;\n/*\n{tail}"));
    assert!(Arc::ptr_eq(&before[0], &after[0]));
    assert_ne!(before[1].job.sections, after[1].job.sections);
    assert!(Arc::ptr_eq(&before[2], &after[2]));
}

#[test]
fn pointer_redraws_clip_selection_without_changing_copy_edit_undo_or_hit_targets() {
    for scale in [1., 1.25, 1.5] {
        let ctx = test_context();
        ctx.set_pixels_per_point(scale);
        let text = "select 'ação';\r\n".repeat(600);
        let end = text.chars().count();
        let mut editor = SqlEditor::new(&text);
        editor.restore_selection([end, 0]);
        editor.request_focus();
        let frame = |editor: &mut SqlEditor, events| {
            let mut out = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(pos2(0., 0.), vec2(900., 180.))),
                    ..Default::default()
                },
                |ui| editor.show(ui),
            );
            out.textures_delta.clear();
            out
        };
        let painted = |out: &egui::FullOutput| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some((t.pos, Arc::clone(&t.galley)))
                    }
                    _ => None,
                })
                .unwrap()
        };
        for _ in 0..3 {
            frame(&mut editor, vec![]);
        }
        let native = frame(&mut editor, vec![Event::Copy]);
        let (pos, selected) = painted(&native);
        assert!(native.platform_output.ime.is_some());
        let moved = frame(&mut editor, vec![Event::PointerMoved(pos2(6., 80.))]);
        let (passive_pos, passive) = painted(&moved);
        assert_eq!(passive_pos, pos);
        assert_eq!(moved.platform_output.ime, native.platform_output.ime);
        assert_eq!(
            passive.rows[0].visuals.mesh.vertices,
            selected.rows[0].visuals.mesh.vertices
        );
        assert!(
            passive
                .rows
                .iter()
                .filter(|r| !r.visuals.mesh.is_empty())
                .count()
                < 32
        );
        assert_eq!(editor.selection_indices(), [end, 0]);
        let copied = frame(&mut editor, vec![Event::Copy]);
        assert!(
            copied
                .platform_output
                .commands
                .contains(&egui::OutputCommand::CopyText(text.clone()))
        );
        frame(&mut editor, vec![]);
        frame(&mut editor, vec![Event::Text("select 2;".into())]);
        assert_eq!(editor.text, "select 2;");
        frame(
            &mut editor,
            vec![Event::Key {
                key: Key::Z,
                physical_key: None,
                modifiers: Modifiers::COMMAND,
                pressed: true,
                repeat: false,
            }],
        );
        assert_eq!(editor.text, text);
        for _ in 0..3 {
            frame(&mut editor, vec![]);
        }
        let point = pos + vec2(1., 10.);
        for pressed in [true, false] {
            frame(
                &mut editor,
                vec![
                    Event::PointerMoved(point),
                    Event::PointerButton {
                        pos: point,
                        pressed,
                        button: egui::PointerButton::Primary,
                        modifiers: Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(editor.selection_indices(), [0; 2]);
        frame(&mut editor, vec![Event::PointerMoved(pos2(2., 80.))]);
        frame(&mut editor, vec![Event::Text("á".into())]);
        assert_eq!(editor.text, format!("á{text}"));
    }
}

#[test]
fn viewport_preserves_unicode_positions_and_multiline_syntax_at_different_scales() {
    let ctx = test_context();
    let mut index = Brackets::default();
    let mut cache = None;
    let mut text = "select 'á';\r\n".repeat(2500);
    text.push_str("select $tag$;\n");
    text.push_str(&"\t🐻 linha;\n".repeat(32));
    text.push_str("fechamento$tag$;\n");
    text.push_str(&"select f(1);\n".repeat(2500));
    let engine = Engine::PostgreSql;
    Document::sync(&mut cache, &mut index, engine, &text);
    let doc = cache.as_mut().unwrap();
    for scale in [1., 1.25, 1.37, 1.5, 2.] {
        ctx.set_pixels_per_point(scale);
        ctx.run_ui(Default::default(), |ui| {
            let viewport = |offset| Rect::from_min_size(pos2(0., offset), vec2(820., 160.));
            let top = doc.layout(ui, engine, &index, viewport(0.));
            assert_eq!(top.text(), text);
            assert_eq!(top.end().index.0, text.chars().count());
            assert_eq!(top.rows.len(), 5035);
            assert!(
                top.rows
                    .iter()
                    .filter(|r| !r.visuals.mesh.is_empty())
                    .count()
                    < 25
            );
            assert!(Arc::ptr_eq(
                &top,
                &doc.layout(ui, engine, &index, viewport(20.))
            ));
            let y = top.rows[2516].pos.y;
            let middle = doc.layout(ui, engine, &index, viewport(y));
            assert_eq!(middle.rows[2516].text(), "\t🐻 linha;");
            let expected = ui.fonts_mut(|f| {
                f.layout_job(crate::highlight(
                    "select $tag$;\n\t🐻 linha;\nfechamento$tag$;",
                    ui.visuals().dark_mode,
                ))
            });
            assert_eq!(
                middle.rows[2516].visuals.mesh.vertices,
                expected.rows[1].visuals.mesh.vertices
            );
            assert_eq!(middle.pixels_per_point, ui.pixels_per_point());
        })
        .drop_without_applying_deltas();
    }
}

#[test]
fn screen_reader_can_read_offscreen_glyphs() {
    let ctx = test_context();
    ctx.enable_accesskit();
    let mut editor = SqlEditor::new(format!("{}select 42;", "select 1;\n".repeat(500)));
    ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(600., 160.))),
            ..Default::default()
        },
        |ui| editor.show(ui),
    )
    .drop_without_applying_deltas();
    let galley = &editor
        .highlighted
        .as_ref()
        .unwrap()
        .cache
        .as_ref()
        .unwrap()
        .galley;
    assert_eq!(galley.rows[500].text(), "select 42;");
}

#[test]
fn virtual_rows_keep_reversed_selections_undo_redo_and_execution() {
    let ctx = test_context();
    let text = "select 'ação';\r\n".repeat(700);
    let mut editor = SqlEditor::new(&text);
    let end = text.chars().count();
    editor.restore_selection([end - 2, 0]);
    editor.request_focus();
    let frame = |editor: &mut SqlEditor, events| {
        ctx.run_ui(
            RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 160.))),
                ..Default::default()
            },
            |ui| editor.show(ui),
        )
        .drop_without_applying_deltas();
    };
    let shortcut = |key| Event::Key {
        key,
        physical_key: None,
        modifiers: Modifiers::COMMAND,
        pressed: true,
        repeat: false,
    };
    frame(&mut editor, vec![]);
    assert_eq!(editor.current_sql(), text.trim());
    frame(&mut editor, vec![Event::Text("select 42;".into())]);
    assert_eq!(editor.text, "select 42;\r\n");
    frame(&mut editor, vec![shortcut(Key::Z)]);
    assert_eq!(editor.text, text);
    assert_eq!(editor.selection_indices(), [end - 2, 0]);
    frame(&mut editor, vec![shortcut(Key::Y)]);
    assert_eq!(editor.text, "select 42;\r\n");
}

#[test]
fn late_background_colors_are_tied_to_one_document() {
    let ctx = test_context();
    let mut index = Brackets::default();
    let mut cache = None;
    let engine = Engine::Oracle;
    let text = format!("select q'[{}]' from dual;", "abc;\n".repeat(16_000));
    Document::sync(&mut cache, &mut index, engine, &text);
    let run = |cache: &mut Option<Document>, index: &Brackets, time| {
        ctx.run_ui(
            RawInput {
                time: Some(time),
                ..Default::default()
            },
            |ui| {
                cache.as_mut().unwrap().layout(
                    ui,
                    engine,
                    index,
                    Rect::from_min_size(pos2(0., 0.), vec2(960., 200.)),
                );
            },
        )
        .drop_without_applying_deltas();
    };
    run(&mut cache, &index, 0.);
    assert!(!cache.as_ref().unwrap().analysis.as_ref().unwrap().pending);
    run(&mut cache, &index, 0.15);
    let analysis = cache.as_ref().unwrap().analysis.as_ref().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while analysis.colors.get().is_none() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    run(&mut cache, &index, 0.25);
    assert!(cache.as_ref().unwrap().cache.as_ref().unwrap().colored);
    Document::sync(&mut cache, &mut index, engine, "select 42;");
    run(&mut cache, &index, 0.35);
    assert!(cache.as_ref().unwrap().analysis.is_none());
}

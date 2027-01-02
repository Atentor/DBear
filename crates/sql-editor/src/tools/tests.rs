use super::*;
mod blocks;
use egui::{Modifiers, RawInput, Rect, Shape, vec2};

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

fn frame(
    ctx: &Context,
    editor: &mut SqlEditor,
    events: Vec<Event>,
) -> Vec<egui::epaint::ClippedShape> {
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(460., 190.))),
            events,
            ..Default::default()
        },
        |ui| editor.show(ui),
    );
    out.textures_delta.clear();
    std::mem::take(&mut out.shapes)
}

fn setup(sql: &str) -> (Context, SqlEditor) {
    let ctx = crate::test_context();
    let mut editor = SqlEditor::new(sql);
    editor.request_focus();
    frame(&ctx, &mut editor, vec![]);
    (ctx, editor)
}

#[test]
fn auto_indent_tracks_the_caret_and_only_formats_the_active_command() {
    for engine in [database::Engine::PostgreSql, database::Engine::Oracle] {
        let untouched = "SELECT   'á' FROM outra;\n";
        let (ctx, mut ed) = setup(&format!("{untouched}select  ação,id "));
        ed.set_engine(engine);
        ed.auto_indent = true;
        ed.restore_selection([usize::MAX; 2]);
        for c in "from itens where id=1 and ".chars() {
            frame(&ctx, &mut ed, vec![Event::Text(c.to_string())]);
        }
        let expected = format!("{untouched}select ação, id\n  from itens\n where id = 1\n   and ");
        assert_eq!(ed.text, expected);
        assert_eq!(ed.selection_indices(), [expected.chars().count(); 2]);
        frame(&ctx, &mut ed, vec![Event::Text("x=2;".into())]);
        assert_eq!(ed.text, format!("{expected}x = 2;"));
        frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
        assert_eq!(ed.text, format!("{expected}x=2;"));
    }
}

#[test]
fn auto_indent_aligns_clauses_progressively_without_moving_the_caret_off_the_query() {
    let (ctx, mut ed) = setup("");
    ed.auto_indent = true;
    let mut expected = String::new();
    for (typed, added) in [
        ("select count(a.*), b.nome", "select count(a.*), b.nome"),
        (" from ", "\n  from "),
        ("pg_tokens a join ", "pg_tokens a\n  join "),
        (
            "tbusuar b on a.id=b.id where ",
            "tbusuar b on a.id = b.id\n where ",
        ),
        ("a.ativo=true and ", "a.ativo = true\n   and "),
        ("a.validade>=now() group ", "a.validade >= now()\n group "),
        ("by 2 order ", "by 2\n order "),
        ("by 1;", "by 1;"),
    ] {
        for ch in typed.chars() {
            frame(&ctx, &mut ed, vec![Event::Text(ch.to_string())]);
            assert_eq!(ed.selection_indices(), [ed.text.chars().count(); 2]);
            assert!(!ed.text.contains("\n\n"), "{}", ed.text);
        }
        expected.push_str(added);
        assert_eq!(ed.text, expected);
    }
    ed.request_indent();
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, expected);
}

#[test]
fn auto_indent_waits_for_a_word_boundary_and_skips_protected_text() {
    for tail in [
        "'WHERE", "/* FROM", "-- AND", "\"FROM", "$q$WHERE", ":FROM", "a.WHERE", "android",
        "id_from",
    ] {
        let sql = format!("select   a,b from t where {tail}");
        let (ctx, mut ed) = setup(&sql);
        ed.auto_indent = true;
        ed.restore_selection([usize::MAX; 2]);
        frame(&ctx, &mut ed, vec![Event::Text(" ".into())]);
        assert_eq!(ed.text, format!("{sql} "), "{tail}");
    }
    let (ctx, mut ed) = setup("select   a,b ");
    ed.auto_indent = true;
    ed.restore_selection([usize::MAX; 2]);
    frame(&ctx, &mut ed, vec![Event::Text("from".into())]);
    assert_eq!(ed.text, "select   a,b from");
    frame(&ctx, &mut ed, vec![Event::Text("_cache".into())]);
    frame(&ctx, &mut ed, vec![Event::Paste(" from t where ".into())]);
    assert_eq!(ed.text, "select   a,b from_cache from t where ");
}

#[test]
fn auto_indent_keeps_room_to_type_before_the_next_clause_or_terminator() {
    for (start, suffix, word) in [
        ("select á FROM", ";", "clientes"),
        ("select * from t WHERE", "\nORDER BY id", "ativo"),
        ("select * from t WHERE", ";", "ativo"),
    ] {
        let (ctx, mut ed) = setup(&format!("{start}{suffix}"));
        ed.auto_indent = true;
        ed.restore_selection([start.chars().count(); 2]);
        frame(&ctx, &mut ed, vec![Event::Text(" ".into())]);
        frame(&ctx, &mut ed, vec![Event::Text(word.into())]);
        assert!(
            ed.text.ends_with(&format!(" {word}{suffix}")),
            "{}",
            ed.text
        );
    }
    let (ctx, mut ed) = setup("select   id from");
    ed.auto_indent = true;
    ed.restore_selection([usize::MAX; 2]);
    frame(
        &ctx,
        &mut ed,
        vec![Event::Text(" ".into()), Event::Text("t".into())],
    );
    assert_eq!(ed.text, "select id\n  from t");
}

#[test]
fn auto_indent_on_keyword_completion_and_inside_sql_routines() {
    let (ctx, mut ed) = setup("select id ");
    ed.auto_indent = true;
    ed.restore_selection([usize::MAX; 2]);
    frame(&ctx, &mut ed, vec![Event::Text("fro".into())]);
    frame(&ctx, &mut ed, vec![key(Key::Tab, Modifiers::NONE)]);
    assert_eq!(ed.text, "select id\n  from");
    frame(&ctx, &mut ed, vec![Event::Text(" itens".into())]);
    assert_eq!(ed.text, "select id\n  from itens");

    let prefix = "DO $f$BEGIN SELECT a,b FROM t WHERE";
    let (ctx, mut ed) = setup(&format!("{prefix}; END;$f$;"));
    ed.auto_indent = true;
    ed.restore_selection([prefix.len(); 2]);
    frame(&ctx, &mut ed, vec![Event::Text(" ".into())]);
    frame(&ctx, &mut ed, vec![Event::Text("ativo".into())]);
    assert!(ed.text.contains("\n     WHERE ativo;"), "{}", ed.text);

    let prefix = "DO $$BEGIN ";
    let part = "SELECT a,b FROM t";
    let (ctx, mut ed) = setup(&format!("{prefix}{part}; END;$$;"));
    ed.restore_selection([prefix.len(), prefix.len() + part.len()]);
    ed.request_indent();
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, "DO $$BEGIN SELECT a, b\n  FROM t; END;$$;");
}

#[test]
fn format_shortcut_indents_sql_without_auto_indent() {
    let (ctx, mut ed) = setup("select a,b from t");
    ed.auto_indent = false;
    frame(&ctx, &mut ed, vec![key(Key::F, CTRL | Modifiers::ALT)]);
    assert_eq!(ed.text, "select a, b\n  from t");
}

#[test]
fn automatic_merge_matches_manual_layout_and_keeps_the_following_command() {
    let sql = "MERGE INTO dest d USING src s ON (s.id=d.id) WHEN MATCHED THEN UPDATE SET n=s.n WHEN NOT MATCHED THEN INSERT (id,n) VALUES (s.id,s.n);";
    for engine in [database::Engine::PostgreSql, database::Engine::Oracle] {
        let suffix = "\n\nSELECT   x FROM other;";
        let (ctx, mut editor) = setup(suffix);
        editor.set_engine(engine);
        editor.restore_selection([0; 2]);
        editor.auto_indent = true;
        for piece in sql.split_inclusive(' ') {
            frame(&ctx, &mut editor, vec![Event::Text(piece.into())]);
            assert!(editor.text.ends_with(suffix));
        }
        let expected = crate::indent::format_sql(engine, sql, "\n");
        assert!(expected.contains("\n WHEN MATCHED THEN\n    UPDATE\n       SET n = s.n"));
        assert_eq!(editor.text, format!("{expected}{suffix}"));
        assert_eq!(editor.selection_indices(), [expected.chars().count(); 2]);
    }
}

#[test]
fn manual_format_is_deferred_undoable_and_cancellable_for_large_buffers() {
    let source = "select a,b from t;\n".repeat(1100);
    let (ctx, mut editor) = setup(&source);
    editor.request_indent();
    frame(&ctx, &mut editor, vec![]);
    assert!(editor.indent_pending());
    assert_eq!(editor.text, source);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while editor.indent_pending() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
        frame(&ctx, &mut editor, vec![]);
    }
    assert_eq!(editor.text, "select a, b\n  from t;\n".repeat(1100));
    frame(&ctx, &mut editor, vec![key(Key::Z, CTRL)]);
    assert_eq!(editor.text, source);
    editor.request_indent();
    frame(&ctx, &mut editor, vec![]);
    assert!(editor.indent_pending());
    frame(&ctx, &mut editor, vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(!editor.indent_pending());
    assert_eq!(editor.text, source);
}

#[test]
fn auto_indent_respects_copy_payloads_and_oracle_unit_boundaries() {
    let sql = "COPY t FROM STDIN;\nselect  id from t where";
    let (ctx, mut editor) = setup(sql);
    editor.auto_indent = true;
    editor.restore_selection([sql.len(); 2]);
    frame(&ctx, &mut editor, vec![Event::Text(" ".into())]);
    assert_eq!(editor.text, format!("{sql} "));
    editor.auto_pairs = true;
    frame(&ctx, &mut editor, vec![Event::Text("(".into())]);
    assert_eq!(editor.text, format!("{sql} ("));

    let before = "BEGIN n:=1;\n/\nSELECT   y FROM other;\n";
    let (ctx, mut editor) = setup(&format!("{before}select   x from t where"));
    editor.set_engine(database::Engine::Oracle);
    editor.auto_indent = true;
    editor.restore_selection([usize::MAX; 2]);
    frame(&ctx, &mut editor, vec![Event::Text(" ".into())]);
    assert_eq!(editor.text, format!("{before}select x\n  from t\n where "));
}

#[test]
fn typing_skips_oversized_commands_but_can_format_a_short_indexed_query() {
    let prefix = "select  id from t;\n".repeat(3700);
    let (ctx, mut ed) = setup(&format!("{prefix}select  a from t where"));
    ed.auto_indent = true;
    ed.restore_selection([usize::MAX; 2]);
    frame(&ctx, &mut ed, vec![Event::Text(" ".into())]);
    assert_eq!(ed.text, format!("{prefix}select a\n  from t\n where "));
    let dense = format!("select {}id from t where", "a,\n".repeat(5500));
    let (ctx, mut ed) = setup(&dense);
    ed.auto_indent = true;
    ed.restore_selection([usize::MAX; 2]);
    frame(&ctx, &mut ed, vec![Event::Text(" ".into())]);
    assert_eq!(ed.text, format!("{dense} "));
}

#[test]
fn manual_alignment_keeps_the_caret_on_the_clause_start() {
    let (ctx, mut ed) = setup("select ação from t where ativo");
    ed.restore_selection(["select ação ".chars().count(); 2]);
    ed.request_indent();
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, "select ação\n  from t\n where ativo");
    assert_eq!(
        ed.selection_indices(),
        ["select ação\n  ".chars().count(); 2]
    );
}

#[test]
fn manual_indent_never_treats_part_of_a_literal_as_a_statement() {
    let sql = "SELECT 'a  FROM b' FROM t";
    let (ctx, mut ed) = setup(sql);
    ed.restore_selection([8, 17]);
    ed.request_indent();
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, sql);
}

#[test]
fn enter_and_manual_indent_are_undoable_and_keep_unicode_selections() {
    let (ctx, mut ed) = setup("select   ação from");
    ed.auto_indent = true;
    ed.restore_selection([usize::MAX; 2]);
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(ed.text, "select ação\n  from\n  ");
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, "select   ação from");

    let prefix = "select   '🍉';\r\n";
    let sql = format!("{prefix}select ação,id from t");
    let (ctx, mut ed) = setup(&sql);
    let selection = [sql.chars().count(), prefix.chars().count()];
    ed.restore_selection(selection);
    ed.request_indent();
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, format!("{prefix}select ação, id\r\n  from t"));
    assert_eq!(
        ed.selection_indices(),
        [ed.text.chars().count(), selection[1]]
    );
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, sql);
    assert_eq!(ed.selection_indices(), selection);
}

fn remap(ctx: &Context, map: &[(Action, &str)]) {
    let mut bindings = shortcuts::Bindings::default();
    for &(action, key) in map {
        let chords = (!key.is_empty())
            .then(|| key.parse().unwrap())
            .into_iter()
            .collect();
        bindings.set(action, chords);
        assert_eq!(bindings.hint(action), key);
    }
    shortcuts::install(ctx, bindings);
}

#[test]
fn imported_plsql_keyconfig_controls_real_edits_navigation_and_undo() {
    let source = b"[KeyConfig]\r\nEdit / Undo=16474\r\nEdit / Redo=24666\r\n\
        Editor: Delete Line=16473\r\nEdit / Selection / Uppercase=24614\r\n\
        Editor: Start of Document=16417\r\nEditor: End of Document=16418\r\n\
        Editor: Set Bookmark=16459\r\nEditor: Goto Bookmark=16465";
    let (ctx, mut ed) = setup("select 1;\nselect 2;");
    let profile = shortcuts::profile::read(source, shortcuts::Bindings::factory()).unwrap();
    assert_eq!(profile.recognized, 8);
    shortcuts::install(&ctx, profile.keys);
    let shift = CTRL | Modifiers::SHIFT;
    frame(&ctx, &mut ed, vec![key(Key::K, CTRL)]);
    assert_eq!(ed.tools.bookmarks, [0].into());
    frame(&ctx, &mut ed, vec![key(Key::PageDown, CTRL)]);
    assert_eq!(ed.cursor(), (2, 10));
    frame(&ctx, &mut ed, vec![key(Key::Q, CTRL)]);
    assert_eq!(ed.cursor(), (1, 1));
    frame(&ctx, &mut ed, vec![key(Key::ArrowUp, shift)]);
    assert_eq!(ed.text, "SELECT 1;\nselect 2;");
    frame(&ctx, &mut ed, vec![key(Key::Y, CTRL)]);
    assert_eq!(ed.text, "select 2;");
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, "SELECT 1;\nselect 2;");
    frame(&ctx, &mut ed, vec![key(Key::Z, shift)]);
    assert_eq!(ed.text, "select 2;");
}

#[test]
fn alt_shortcuts_consume_their_text_echo_but_keep_other_input() {
    let (ctx, mut ed) = setup("selecT");
    remap(
        &ctx,
        &[(Action::Uppercase, "Alt+U"), (Action::EndDocument, "Alt+E")],
    );
    frame(
        &ctx,
        &mut ed,
        vec![
            key(Key::AltLeft, Modifiers::ALT),
            key(Key::U, Modifiers::ALT),
            Event::Text("u".into()),
        ],
    );
    assert_eq!(ed.text, "SELECT");
    frame(
        &ctx,
        &mut ed,
        vec![
            key(Key::E, Modifiers::ALT),
            Event::Text("e".into()),
            Event::Text(" 1;".into()),
        ],
    );
    assert_eq!(ed.text, "SELECT 1;");
}

#[test]
fn macos_navigation_respects_the_configured_shortcuts() {
    let (ctx, mut ed) = setup("select alpha\nselect omega");
    ctx.set_os(egui::os::OperatingSystem::Mac);
    remap(&ctx, &[(Action::Find, "Ctrl+F8")]);

    let control = Modifiers::CTRL;
    let command = Modifiers::MAC_CMD | Modifiers::COMMAND;
    for modifier in [control, command] {
        frame(&ctx, &mut ed, vec![key(Key::End, modifier)]);
        assert_eq!(ed.cursor(), (2, 13));
        frame(&ctx, &mut ed, vec![key(Key::ArrowLeft, modifier)]);
        assert_eq!(ed.cursor(), (2, 8));
        frame(&ctx, &mut ed, vec![key(Key::ArrowRight, modifier)]);
        assert_eq!(ed.cursor(), (2, 13));
        frame(&ctx, &mut ed, vec![key(Key::Home, modifier)]);
        assert_eq!(ed.cursor(), (1, 1));
        frame(&ctx, &mut ed, vec![key(Key::F, modifier)]);
        assert_eq!(ed.cursor(), (1, 1));
        assert!(ed.tools.panel.is_none());
    }
}

#[test]
fn redirected_native_shortcuts_keep_undo_history_and_disarm_egui_aliases() {
    let original = "select preço, água";
    let (ctx, mut ed) = setup(original);
    remap(
        &ctx,
        &[
            (Action::Undo, "Ctrl+F7"),
            (Action::Redo, "Ctrl+F8"),
            (Action::SelectAll, "Ctrl+F9"),
            (Action::CloseTab, ""),
            (Action::Replace, ""),
            (Action::FindNext, ""),
            (Action::Lowercase, ""),
            (Action::DeletePreviousWord, "Ctrl+F10"),
            (Action::DeleteNextWord, "Ctrl+F12"),
        ],
    );
    let at = CCursorRange::one(CCursor::new(7));
    ed.move_to(&ctx, at, None);
    for k in [
        Key::A,
        Key::H,
        Key::U,
        Key::K,
        Key::W,
        Key::Backspace,
        Key::Delete,
    ] {
        frame(&ctx, &mut ed, vec![key(k, CTRL)]);
        assert_eq!(ed.text, original, "{k:?}");
        assert_eq!(ed.selection_indices(), [7; 2]);
    }
    frame(&ctx, &mut ed, vec![key(Key::F12, CTRL)]);
    let changed = ed.text.clone();
    assert_ne!(changed, original);
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, changed);
    frame(&ctx, &mut ed, vec![key(Key::F7, CTRL)]);
    assert_eq!(ed.text, original);
    frame(&ctx, &mut ed, vec![key(Key::Y, CTRL)]);
    assert_eq!(ed.text, original);
    frame(&ctx, &mut ed, vec![key(Key::F8, CTRL)]);
    assert_eq!(ed.text, changed);
    frame(&ctx, &mut ed, vec![key(Key::F9, CTRL)]);
    assert_eq!(ed.selection.slice_str(&ed.text), changed.as_str());
}

#[test]
fn custom_search_and_completion_only_act_on_the_focused_document() {
    let (ctx, mut ed) = setup("select 1;\nselect 2;");
    remap(
        &ctx,
        &[
            (Action::Complete, "Ctrl+F7"),
            (Action::Find, "Ctrl+F8"),
            (Action::Indent, "Ctrl+I"),
            (Action::Outdent, "Ctrl+U"),
        ],
    );
    frame(
        &ctx,
        &mut ed,
        vec![key(Key::F, CTRL), key(Key::Space, CTRL)],
    );
    assert!(ed.tools.panel.is_none() && ed.completion.is_none());
    frame(&ctx, &mut ed, vec![key(Key::F7, CTRL)]);
    assert!(ed.completion.is_some());
    frame(&ctx, &mut ed, vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(ed.completion.is_none());
    frame(&ctx, &mut ed, vec![key(Key::Tab, Modifiers::NONE)]);
    assert_eq!(ed.text, "select 1;\nselect 2;");
    frame(&ctx, &mut ed, vec![key(Key::I, CTRL)]);
    assert_eq!(ed.text, "\tselect 1;\nselect 2;");
    frame(&ctx, &mut ed, vec![key(Key::U, CTRL)]);
    assert_eq!(ed.text, "select 1;\nselect 2;");
    frame(&ctx, &mut ed, vec![key(Key::F8, CTRL)]);
    assert!(ed.tools_focused(&ctx));
    frame(&ctx, &mut ed, vec![key(Key::D, CTRL)]);
    assert_eq!(ed.text, "select 1;\nselect 2;");
    frame(&ctx, &mut ed, vec![key(Key::Escape, Modifiers::NONE)]);
    ctx.memory_mut(|m| m.surrender_focus(ed.id));
    frame(&ctx, &mut ed, vec![key(Key::F8, CTRL)]);
    assert!(ed.tools.panel.is_none());
    assert!(!ed.has_focus(&ctx));
}

#[test]
fn clicking_gutter_toggles_the_same_bookmark_as_keyboard_without_editing_sql() {
    let (ctx, mut ed) = setup("select 1;\nselect 2;");
    let pos = frame(&ctx, &mut ed, vec![])
        .into_iter()
        .find_map(|shape| match shape.shape {
            Shape::Text(t) if t.galley.text() == "2" => {
                Some(egui::pos2(6., t.pos.y + t.galley.size().y / 2.))
            }
            _ => None,
        })
        .unwrap();
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut ed,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert_eq!(ed.tools.bookmarks, [1].into());
    frame(&ctx, &mut ed, vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(ed.cursor(), (2, 1));
    frame(&ctx, &mut ed, vec![key(Key::F2, CTRL)]);
    assert!(ed.tools.bookmarks.is_empty());
    assert_eq!(ed.text, "select 1;\nselect 2;");
}

#[test]
fn bookmarks_follow_insertions_moves_undo_and_tab_cache_eviction() {
    let (ctx, mut ed) = setup("α\r\nβ\r\nγ");
    let mark = |ed: &mut SqlEditor, index| {
        ed.move_to(&ctx, CCursorRange::one(CCursor::new(index)), None);
        frame(&ctx, ed, vec![key(Key::F2, CTRL)]);
    };
    mark(&mut ed, 0);
    mark(&mut ed, 6);
    frame(&ctx, &mut ed, vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(ed.cursor(), (1, 1));
    frame(&ctx, &mut ed, vec![key(Key::F2, Modifiers::SHIFT)]);
    assert_eq!(ed.cursor(), (3, 1));
    frame(&ctx, &mut ed, vec![key(Key::ArrowUp, Modifiers::ALT)]);
    assert_eq!(ed.text, "α\r\nγ\r\nβ");
    assert_eq!(ed.tools.bookmarks, [0, 1].into());
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, "α\r\nβ\r\nγ");
    assert_eq!(ed.tools.bookmarks, [0, 2].into());
    ed.move_to(&ctx, CCursorRange::one(CCursor::new(0)), None);
    frame(&ctx, &mut ed, vec![Event::Paste("á\r\n".into())]);
    assert_eq!(ed.tools.bookmarks, [1, 3].into());
    ed.evict_view_cache();
    frame(&ctx, &mut ed, vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(ed.cursor(), (4, 1));
    mark(&mut ed, 9);
    assert_eq!(ed.tools.bookmarks, [1].into());
}

#[test]
fn select_statement_matches_execution_for_oracle_blocks_and_postgres_strings() {
    for (engine, script) in [
        (
            database::Engine::Oracle,
            "SELECT '🍉' FROM dual;\nBEGIN\n  dbms_output.put_line(q'[ação; oi]');\n  NULL;\nEND;\n/\nSELECT 3 FROM dual;",
        ),
        (
            database::Engine::PostgreSql,
            "SELECT '🍉';\n  SELECT $$ação; oi$$, 2;\nSELECT 3;",
        ),
    ] {
        let (ctx, mut ed) = setup(script);
        ed.set_engine(engine);
        let caret = script[..script.find("oi").unwrap()].chars().count();
        ed.move_to(&ctx, CCursorRange::one(CCursor::new(caret)), None);
        let expected = ed.current_sql();
        assert!(expected.contains("ação; oi") && !expected.contains("SELECT 3"));
        frame(&ctx, &mut ed, vec![key(Key::A, CTRL | Modifiers::SHIFT)]);
        assert_eq!(ed.selection.slice_str(&ed.text), expected);
        assert_eq!(ed.text, script);
    }
}

#[test]
fn new_line_and_case_commands_are_single_undoable_edits() {
    let (ctx, mut ed) = setup("ação\r\nMaçã");
    frame(&ctx, &mut ed, vec![key(Key::L, CTRL | Modifiers::SHIFT)]);
    assert_eq!(ed.selection.slice_str(&ed.text), "ação\r\n");
    frame(&ctx, &mut ed, vec![key(Key::U, CTRL | Modifiers::SHIFT)]);
    assert_eq!(ed.text, "AÇÃO\r\nMaçã");
    frame(&ctx, &mut ed, vec![key(Key::D, CTRL | Modifiers::SHIFT)]);
    assert_eq!(ed.text, "Maçã");
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, "AÇÃO\r\nMaçã");
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, "ação\r\nMaçã");
}

#[test]
fn restored_selection_survives_an_unfocused_frame_and_edits_the_expected_text() {
    let ctx = crate::test_context();
    let mut editor = SqlEditor::new("select '🍉';\nselect ação");
    let start = editor.text.chars().count() - 4;
    editor.restore_selection([usize::MAX, start]);
    assert_eq!(editor.selection_indices(), [start + 4, start]);
    assert_eq!(editor.current_sql(), "ação");
    frame(&ctx, &mut editor, vec![]);
    assert!(!editor.has_focus(&ctx));
    let state = TextEditState::load(&ctx, editor.id).unwrap();
    assert_eq!(state.cursor.char_range(), Some(editor.selection));
    frame(&ctx, &mut editor, vec![]);
    editor.request_focus();
    frame(&ctx, &mut editor, vec![]);
    assert_eq!(editor.cursor(), (2, 8));
    assert_eq!(editor.selection_indices(), [start + 4, start]);
    frame(&ctx, &mut editor, vec![Event::Paste("1".into())]);
    assert_eq!(editor.text, "select '🍉';\nselect 1");
    assert_eq!(editor.selection_indices(), [start + 1; 2]);
}

#[test]
fn restored_caret_scrolls_into_view_on_first_display() {
    let ctx = crate::test_context();
    let mut editor = SqlEditor::new(format!("{}select 2;", "select 1;\n".repeat(30)));
    editor.restore_selection([usize::MAX; 2]);
    editor.request_focus();
    frame(&ctx, &mut editor, vec![]);
    let shapes = frame(&ctx, &mut editor, vec![]);
    assert_eq!(editor.cursor(), (31, 10));
    assert_eq!(editor.current_sql(), "select 2;");
    assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text() == "31" && s.clip_rect.contains(t.pos))));
}

#[test]
fn compiler_error_reveals_marked_line_and_clears_after_edit() {
    let ctx = crate::test_context();
    let sql = format!(
        "CREATE OR REPLACE PROCEDURE p AS\nBEGIN\n{}{}  ação inválida; -- {}\nEND;",
        "  null;\n".repeat(38),
        " ".repeat(100),
        "fim ".repeat(50),
    );
    let mut editor = SqlEditor::new(&sql);
    editor.set_engine(database::Engine::Oracle);
    editor.set_compiler_diagnostics(vec![
        crate::CompilerDiagnostic {
            line: 0,
            column: 0,
            message: "Falha de compilação".into(),
        },
        crate::CompilerDiagnostic {
            line: 41,
            column: 108,
            message: "PLS-00201: identificador inválido".into(),
        },
    ]);
    frame(&ctx, &mut editor, vec![]);
    let shapes = frame(&ctx, &mut editor, vec![]);
    assert_eq!(editor.cursor(), (41, 108));
    assert_eq!(editor.current_sql(), sql);
    assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text() == "Erro 2 de 2")));
    assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text().contains("Linha 41, coluna 108") && s.clip_rect.contains(t.pos))));
    assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Circle(c)
        if c.radius == 3. && s.clip_rect.contains(c.center))));
    let text = shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == sql => Some(t),
            _ => None,
        })
        .unwrap();
    let start = sql[..sql.find("inválida;").unwrap()].chars().count();
    let cursor = |at| {
        text.galley
            .pos_from_cursor(CCursor::new(at))
            .translate(text.pos.to_vec2())
    };
    let left = cursor(start);
    let right = cursor(start + "inválida".chars().count());
    assert_eq!(editor.selection_indices(), [start; 2]);
    assert!(
        shapes.iter().any(|s| matches!(&s.shape, Shape::Path(p)
            if p.points.len() == 3
            && (p.points[1].x - left.center().x).abs() < 1.
            && (p.points[2].x - right.center().x).abs() < 1.
            && (p.points[1].y - (left.bottom() - 2.)).abs() < 1.
            && p.points.iter().all(|point| s.clip_rect.contains(*point))
        )),
        "O traço deve cobrir o identificador visível entre {left:?} e {right:?}"
    );
    frame(&ctx, &mut editor, vec![Event::Text("X".into())]);
    assert!(editor.text.contains("  ação Xinválida;"));
    assert!(editor.diagnostics.is_empty());
}

#[test]
fn find_navigates_and_reveals_matches_offscreen() {
    let sql = format!("select 'área';\n{}select 'ÁREA';", "select 2;\n".repeat(30));
    let (ctx, mut ed) = setup(&sql);
    frame(&ctx, &mut ed, vec![key(Key::F, CTRL)]);
    frame(&ctx, &mut ed, vec![Event::Text("área".into())]);
    assert_eq!(ed.current_sql(), "área");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    let shapes = frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.current_sql(), "ÁREA");
    assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text()=="32" && s.clip_rect.contains(t.pos))));
    frame(&ctx, &mut ed, vec![key(Key::F3, Modifiers::SHIFT)]);
    assert_eq!(ed.current_sql(), "área");
    frame(&ctx, &mut ed, vec![key(Key::Escape, Modifiers::NONE)]);
    assert!(ed.tools.panel.is_none());
    assert!(ctx.memory(|m| m.has_focus(ed.id)));
    frame(&ctx, &mut ed, vec![key(Key::K, CTRL)]);
    assert_eq!(ed.current_sql(), "ÁREA");
    assert_eq!(ed.text, sql);
}

#[test]
fn replacement_fields_keep_focus_and_each_action_is_undoable() {
    let original = "select valor, valor, valor";
    let (ctx, mut ed) = setup(original);
    frame(&ctx, &mut ed, vec![key(Key::H, CTRL)]);
    frame(&ctx, &mut ed, vec![Event::Text("valor".into())]);
    frame(&ctx, &mut ed, vec![key(Key::Tab, Modifiers::NONE)]);
    frame(&ctx, &mut ed, vec![Event::Text("preço".into())]);
    assert_eq!(ed.text, original);
    assert_eq!(ed.tools.search.replacement, "preço");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(ed.text, "select preço, valor, valor");
    assert_eq!(ed.current_sql(), "valor");
    let shapes = frame(&ctx, &mut ed, vec![]);
    let pos = shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Substituir tudo" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .unwrap();
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut ed,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: egui::PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert_eq!(ed.text, "select preço, preço, preço");
    assert!(
        ctx.memory(|m| m.has_focus(ed.id)),
        "focus {:?}",
        ctx.memory(|m| m.focused())
    );
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, "select preço, valor, valor");
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, original);
    frame(&ctx, &mut ed, vec![key(Key::Y, CTRL)]);
    assert_eq!(ed.text, "select preço, valor, valor");
}

#[test]
fn go_to_unicode_column_jump_select_and_toggle_comments() {
    let (ctx, mut ed) = setup("select 1;\nç (a + (b))");
    frame(&ctx, &mut ed, vec![key(Key::L, CTRL)]);
    frame(&ctx, &mut ed, vec![Event::Text("2:3".into())]);
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(ed.cursor(), (2, 3));
    let shift = CTRL | Modifiers::SHIFT;
    frame(&ctx, &mut ed, vec![key(Key::OpenBracket, shift)]);
    assert_eq!(ed.cursor(), (2, 12));
    frame(&ctx, &mut ed, vec![key(Key::OpenBracket, shift)]);
    assert_eq!(ed.cursor(), (2, 3));
    frame(&ctx, &mut ed, vec![key(Key::CloseBracket, shift)]);
    assert_eq!(ed.current_sql(), "a + (b)");
    frame(&ctx, &mut ed, vec![key(Key::Slash, shift)]);
    assert_eq!(ed.current_sql(), "/* a + (b) */");
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.current_sql(), "a + (b)");
}

#[test]
fn commands_follow_pending_input_and_scoped_replacements_stay_local() {
    let (ctx, mut ed) = setup("");
    frame(
        &ctx,
        &mut ed,
        vec![
            Event::Paste("  select 1".into()),
            key(Key::Enter, Modifiers::NONE),
        ],
    );
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, "  select 1\n  ");
    frame(&ctx, &mut ed, vec![Event::Paste("select 1".into())]);
    ed.move_to(
        &ctx,
        CCursorRange::two(CCursor::new(0), CCursor::new(10)),
        None,
    );
    frame(&ctx, &mut ed, vec![key(Key::H, CTRL)]);
    frame(&ctx, &mut ed, vec![Event::Text("1".into())]);
    ed.tools.search.scope = ed.tools.original.clone();
    ed.tools.search.refresh(&ed.text, 0);
    ed.tools.search.replacement = "11".into();
    ed.tools.pending = Some(Command::Replace(true));
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, "  select 11\n  select 1");
    frame(&ctx, &mut ed, vec![key(Key::H, CTRL)]);
    assert_eq!(ed.tools.search.hits.len(), 2);
    assert_eq!(ed.tools.search.scope, Some(0..11));
    ed.tools.search.replacement.clear();
    ed.tools.pending = Some(Command::Replace(true));
    frame(&ctx, &mut ed, vec![]);
    assert_eq!(ed.text, "  select \n  select 1");
}

#[test]
fn auto_pairs_insert_skip_and_erase_as_one_undoable_edit() {
    for (left, right) in [('(', ')'), ('[', ']'), ('{', '}'), ('\'', '\''), ('"', '"')] {
        let (ctx, mut ed) = setup("á;");
        ed.restore_selection([1; 2]);
        ed.auto_pairs = true;
        let typed = || vec![Event::Text(left.to_string())];
        frame(&ctx, &mut ed, typed());
        assert_eq!(ed.text, format!("á{left}{right};"));
        assert_eq!(ed.selection_indices(), [2; 2]);
        frame(&ctx, &mut ed, vec![key(Key::Backspace, Modifiers::NONE)]);
        assert_eq!(ed.text, "á;");
        assert_eq!(ed.selection_indices(), [1; 2]);
        frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
        assert_eq!(ed.text, format!("á{left}{right};"));
        frame(&ctx, &mut ed, vec![Event::Text("ação".into())]);
        frame(&ctx, &mut ed, vec![Event::Text(right.to_string())]);
        assert_eq!(ed.text, format!("á{left}ação{right};"));
        assert_eq!(ed.selection_indices(), [7; 2]);
    }
}

#[test]
fn auto_pairs_wrap_reversed_selection_and_leave_pastes_and_search_alone() {
    let (ctx, mut ed) = setup("select maçã");
    ed.auto_pairs = true;
    ed.restore_selection([11, 7]);
    frame(&ctx, &mut ed, vec![Event::Text("(".into())]);
    assert_eq!(ed.text, "select (maçã)");
    assert_eq!(ed.selection_indices(), [12, 8]);
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, "select maçã");
    assert_eq!(ed.selection_indices(), [11, 7]);
    frame(&ctx, &mut ed, vec![Event::Paste("(".into())]);
    assert_eq!(ed.text, "select (");
    ed.open_search();
    frame(&ctx, &mut ed, vec![]);
    frame(&ctx, &mut ed, vec![Event::Text("(".into())]);
    assert_eq!(ed.text, "select (");
    assert_eq!(ed.tools.search.query, "(");
}

#[test]
fn auto_pairs_understand_protected_text_sql_escapes_and_routine_bodies() {
    for (engine, before, after, expected) in [
        (database::Engine::PostgreSql, "-- nota", "", "("),
        (database::Engine::PostgreSql, "/* nota", " */", "("),
        (database::Engine::PostgreSql, "select 'texto", "'", "("),
        (database::Engine::PostgreSql, "select 'texto", "", "("),
        (database::Engine::PostgreSql, "select $$texto", "$$", "("),
        (database::Engine::PostgreSql, "select \"nome", "\"", "("),
        (
            database::Engine::PostgreSql,
            "DO $$BEGIN PERFORM f",
            "; END;$$;",
            "()",
        ),
        (
            database::Engine::Oracle,
            "select q'[texto",
            "]' from dual",
            "(",
        ),
        (database::Engine::Oracle, "BEGIN p", "; END;", "()"),
    ] {
        let (ctx, mut ed) = setup(&format!("{before}{after}"));
        ed.set_engine(engine);
        ed.auto_pairs = true;
        ed.restore_selection([before.len(); 2]);
        frame(&ctx, &mut ed, vec![Event::Text("(".into())]);
        assert_eq!(ed.text, format!("{before}{expected}{after}"));
    }
    for sql in ["'D''Ávila'", "q'[valor]'", "f(g(1))", "\"campo\""] {
        let (ctx, mut ed) = setup("");
        ed.auto_pairs = true;
        ed.set_engine(database::Engine::Oracle);
        for ch in sql.chars() {
            frame(&ctx, &mut ed, vec![Event::Text(ch.to_string())]);
        }
        assert_eq!(ed.text, sql);
        assert_eq!(ed.selection_indices(), [sql.chars().count(); 2]);
    }
}

#[test]
fn auto_pairs_and_indentation_work_together() {
    let (ctx, mut ed) = setup("SELECT id FROM t WHERE");
    ed.restore_selection([usize::MAX; 2]);
    ed.auto_pairs = true;
    ed.auto_indent = true;
    frame(&ctx, &mut ed, vec![Event::Text("(".into())]);
    assert_eq!(ed.text, "SELECT id\n  FROM t\n WHERE ()");
    frame(
        &ctx,
        &mut ed,
        vec![Event::Text("ativo".into()), Event::Text(")".into())],
    );
    assert_eq!(ed.text, "SELECT id\n  FROM t\n WHERE (ativo)");
}

#[test]
fn auto_indent_follows_nested_blocks_across_enter_and_semicolons() {
    use database::Engine::*;
    for (engine, header) in [(Oracle, ""), (PostgreSql, "DO $proc$\n"), (PostgreSql, "")] {
        let (ctx, mut ed) = setup(header);
        ed.set_engine(engine);
        ed.restore_selection([usize::MAX; 2]);
        ed.auto_indent = true;
        let mut expected = header.to_string();
        for (line, level, next) in [
            ("DECLARE", 0, 1),
            ("n INTEGER;", 1, 1),
            ("BEGIN", 0, 1),
            ("FOR i IN 1 .. 10 LOOP", 1, 2),
            ("IF i > 5 THEN", 2, 3),
            ("EXIT;", 3, 3),
            ("ELSIF i = 2 THEN", 2, 3),
            ("CONTINUE;", 3, 3),
            ("ELSE", 2, 3),
            ("n := i;", 3, 3),
            ("END IF;", 2, 2),
            ("END LOOP;", 1, 1),
            ("EXCEPTION", 0, 1),
            ("WHEN OTHERS THEN", 1, 2),
            ("RAISE;", 2, 2),
            ("END;", 0, 0),
        ] {
            frame(&ctx, &mut ed, vec![Event::Text(line.into())]);
            frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
            expected.push_str(&"    ".repeat(level));
            expected.push_str(line);
            expected.push('\n');
            let current = format!("{expected}{}", "    ".repeat(next));
            assert_eq!(ed.text, current, "{engine:?} {header} {line}");
            assert_eq!(ed.selection_indices(), [current.chars().count(); 2]);
        }
    }
}

#[test]
fn auto_indent_opens_space_between_branches_keeps_suffix_and_undo() {
    let original = "BEGIN\r\n    IF condição THEN END IF;\r\nEND;\r\n/\r\nSELECT   1 FROM dual;";
    let (ctx, mut ed) = setup(original);
    ed.set_engine(database::Engine::Oracle);
    ed.auto_indent = true;
    let caret = "BEGIN\r\n    IF condição THEN".chars().count();
    ed.restore_selection([caret; 2]);
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        ed.text,
        "BEGIN\r\n    IF condição THEN\r\n        \r\n    END IF;\r\nEND;\r\n/\r\nSELECT   1 FROM dual;"
    );
    assert_eq!(ed.selection_indices(), [caret + 10; 2]);
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    assert_eq!(ed.text, original);
    assert_eq!(ed.selection_indices(), [caret; 2]);
}

#[test]
fn auto_indent_enters_case_handlers_and_unfinished_routine_bodies() {
    use database::Engine::*;
    for (engine, before, expected) in [
        (
            Oracle,
            "BEGIN WHILE n>0 LOOP",
            "BEGIN\n    WHILE n > 0 LOOP\n        ",
        ),
        (
            Oracle,
            "BEGIN LOOP -- comentário",
            "BEGIN\n    LOOP -- comentário\n        ",
        ),
        (
            Oracle,
            "BEGIN CASE n WHEN 1 THEN",
            "BEGIN\n    CASE n\n        WHEN 1 THEN\n            ",
        ),
        (
            PostgreSql,
            "DO $$\nBEGIN FOREACH x IN ARRAY itens LOOP",
            "DO $$\nBEGIN\n    FOREACH x IN ARRAY itens LOOP\n        ",
        ),
        (PostgreSql, "SELECT CASE", "SELECT CASE\n    "),
        (PostgreSql, "SELECT 'IF a THEN", "SELECT 'IF a THEN\n"),
        (
            PostgreSql,
            "DO $$\nBEGIN PERFORM 'LOOP",
            "DO $$\nBEGIN PERFORM 'LOOP\n",
        ),
        (PostgreSql, "BEGIN;", "BEGIN;\n"),
        (
            PostgreSql,
            "SELECT  1;\nSELECT 'LOOP';",
            "SELECT  1;\nSELECT 'LOOP';\n",
        ),
    ] {
        let (ctx, mut ed) = setup(before);
        ed.set_engine(engine);
        ed.restore_selection([usize::MAX; 2]);
        ed.auto_indent = true;
        frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(ed.text, expected, "{before}");
    }
}

#[test]
fn auto_indent_while_typing_branches_does_not_consume_neighboring_queries() {
    let previous = "SELECT   a,b FROM t;\n";
    for engine in [database::Engine::PostgreSql, database::Engine::Oracle] {
        let (ctx, mut ed) = setup(previous);
        ed.set_engine(engine);
        ed.auto_indent = true;
        ed.restore_selection([usize::MAX; 2]);
        for c in "IF x=1 THEN LOOP EXIT; END LOOP; ELSE NULL; END IF;".chars() {
            frame(&ctx, &mut ed, vec![Event::Text(c.to_string())]);
        }
        let expected = format!(
            "{previous}IF x = 1 THEN\n    LOOP\n        EXIT;\n    END LOOP;\nELSE\n    NULL;\nEND IF;"
        );
        assert_eq!(ed.text, expected, "{engine:?}");
        assert_eq!(ed.selection_indices(), [expected.chars().count(); 2]);
        frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(ed.text, format!("{expected}\n"));
    }
}

#[test]
fn auto_indent_case_closer_belongs_to_the_case_not_the_last_when() {
    let sql = "BEGIN CASE x WHEN 1 THEN END CASE; END;";
    let (ctx, mut ed) = setup(sql);
    ed.set_engine(database::Engine::Oracle);
    ed.auto_indent = true;
    ed.restore_selection(["BEGIN CASE x WHEN 1 THEN".len(); 2]);
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    assert_eq!(
        ed.text,
        "BEGIN\n    CASE x\n        WHEN 1 THEN\n            \n    END CASE; END;"
    );
}

#[test]
fn auto_indent_builds_predicate_on_the_connectors_line_as_you_type() {
    for (word, key_end, line_before) in [
        ("and", false, false),
        ("and", true, false),
        ("AND", true, true),
        ("or", true, false),
    ] {
        let before =
            "select   * from anterior\n\nselect *\nfrom tbusuar a\nwhere a.bb_email = 'ada'";
        let after = "\n\n\nselect  * from pg_tokens a";
        let (ctx, mut ed) = setup(&format!("{before}{after}"));
        ed.auto_indent = true;
        ed.auto_pairs = true;
        ed.restore_selection([before.len(); 2]);
        let enter = || key(Key::Enter, Modifiers::NONE);
        let space = || Event::Text(" ".into());
        frame(
            &ctx,
            &mut ed,
            vec![if line_before { enter() } else { space() }],
        );
        for ch in word.chars() {
            frame(&ctx, &mut ed, vec![Event::Text(ch.to_string())]);
        }
        frame(&ctx, &mut ed, vec![if key_end { enter() } else { space() }]);
        let expected = format!(
            "select   * from anterior\n\nselect *\n  from tbusuar a\n where a.bb_email = 'ada'\n{word:>6} "
        );
        assert_eq!(
            ed.text,
            format!("{expected}{after}"),
            "{word} enter={key_end}"
        );
        assert_eq!(ed.selection_indices(), [expected.len(); 2]);
        for ch in "a.id_asaas = 'a';".chars() {
            frame(&ctx, &mut ed, vec![Event::Text(ch.to_string())]);
            assert!(ed.text.starts_with(&expected), "{}", ed.text);
        }
        assert_eq!(ed.text, format!("{expected}a.id_asaas = 'a';{after}"));
    }
}

#[test]
fn confirming_and_keeps_the_rest_of_the_query_unchanged() {
    for engine in [database::Engine::PostgreSql, database::Engine::Oracle] {
        let prefix = "select id from t where x=1 AND";
        let suffix = "a.id=2\r\norder   by id;";
        let (ctx, mut ed) = setup(&format!("{prefix}  {suffix}"));
        ed.set_engine(engine);
        ed.auto_indent = true;
        ed.restore_selection([prefix.len(); 2]);
        frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
        let expected = "select id\r\n  from t\r\n where x = 1\r\n   AND ";
        assert_eq!(ed.text, format!("{expected}{suffix}"));
        assert_eq!(ed.selection_indices(), [expected.len(); 2]);
        frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
        assert_eq!(ed.text, format!("{prefix}  {suffix}"));
    }
}

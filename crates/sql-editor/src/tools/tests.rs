use super::*;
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

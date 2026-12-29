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

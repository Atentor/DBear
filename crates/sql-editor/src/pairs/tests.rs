use super::*;
use Engine::{Oracle, PostgreSql};
use egui::{Context as UiContext, Modifiers, RawInput, Rect, vec2};

fn frame(ctx: &UiContext, editor: &mut SqlEditor, events: Vec<Event>) {
    ctx.run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(460., 190.))),
            events,
            ..Default::default()
        },
        |ui| editor.show(ui),
    )
    .drop_without_applying_deltas();
}

fn setup(engine: Engine, sql: &str) -> (UiContext, SqlEditor) {
    let ctx = crate::test_context();
    let mut ed = SqlEditor::new(sql);
    ed.set_engine(engine);
    ed.auto_pairs = true;
    ed.request_focus();
    frame(&ctx, &mut ed, vec![]);
    (ctx, ed)
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn complete_sql_is_identical_in_one_frame_or_separate_keystrokes() {
    for (engine, sql) in [
        (PostgreSql, r"f(E'água\'s', E'\\', a[1])"),
        (PostgreSql, r#"f('D''Ávila', "A""B", g(1))"#),
        (Oracle, "f(N'Á', q'<ação>', nq'[D'Ávila]')"),
        (Engine::SqlServer, "f([id], N'ação', @n)"),
        (Oracle, "p(q'!a(b)!', q'{\"nome\"}', q'(x)')"),
        (Engine::MySql, "f(`id`, 'a;ç', @n)"),
    ] {
        for grouped in [false, true] {
            let (ctx, mut ed) = setup(engine, "");
            let events = sql.chars().map(|ch| Event::Text(ch.to_string()));
            if grouped {
                frame(&ctx, &mut ed, events.collect());
            } else {
                for event in events {
                    frame(&ctx, &mut ed, vec![event]);
                }
            }
            assert_eq!(ed.text, sql, "grouped = {grouped}");
            assert_eq!(ed.selection_indices(), [sql.chars().count(); 2]);
        }
    }
}

#[test]
fn opening_repairs_an_orphan_but_preserves_the_enclosing_pair() {
    for (before, typed, after) in [
        ("select f|);", "(", "select f(|);"),
        ("select f(g|);", "(", "select f(g(|));"),
        ("select f(')' /* ) */|);", ")", "select f(')' /* ) */)|;"),
        ("select f('á'|);", ")", "select f('á')|;"),
        ("select a[|]", "[", "select a[[|]]"),
        ("select |)", ")", "select )|)"),
        (
            "DO $$BEGIN PERFORM f(|); END;$$",
            ")",
            "DO $$BEGIN PERFORM f()|; END;$$",
        ),
    ] {
        let (ctx, mut ed) = setup(PostgreSql, &before.replace('|', ""));
        ed.restore_selection([before.split('|').next().unwrap().chars().count(); 2]);
        frame(&ctx, &mut ed, vec![Event::Text(typed.into())]);
        assert_eq!(ed.text, after.replace('|', ""), "{before}");
        assert_eq!(
            ed.selection_indices(),
            [after.split('|').next().unwrap().chars().count(); 2]
        );
    }
}

#[test]
fn escaped_quotes_and_unfinished_comments_stay_protected_at_eof() {
    for (engine, before, suffix, typed) in [
        (PostgreSql, r"select E'x\", "'", "'"),
        (PostgreSql, "select E'x'\n  'a\\", "'", "'"),
        (PostgreSql, "select E'x'\n  'a\\'", "", "("),
        (PostgreSql, "select 'a''", "", "("),
        (PostgreSql, "/* outer /* inner */", "", "("),
        (Oracle, "select :\"p", "\" from dual", "("),
        (Oracle, "select q'[a", ")'", ")"),
        (Oracle, "select q'[a", "'", "'"),
    ] {
        let (ctx, mut ed) = setup(engine, &format!("{before}{suffix}"));
        ed.restore_selection([before.chars().count(); 2]);
        frame(&ctx, &mut ed, vec![Event::Text(typed.into())]);
        assert_eq!(ed.text, format!("{before}{typed}{suffix}"));
    }
}

#[test]
fn oracle_angles_pair_only_inside_an_alternative_quote() {
    let (ctx, mut ed) = setup(Oracle, "select nq");
    ed.restore_selection([usize::MAX; 2]);
    frame(&ctx, &mut ed, vec![Event::Text("'<".into())]);
    assert_eq!(ed.text, "select nq'<>'");
    assert_eq!(ed.selection_indices(), [11; 2]);
    frame(&ctx, &mut ed, vec![key(Key::Backspace)]);
    assert_eq!(ed.text, "select nq''");
    frame(&ctx, &mut ed, vec![key(Key::Backspace)]);
    assert_eq!(ed.text, "select nq");
    frame(&ctx, &mut ed, vec![Event::Text(" <".into())]);
    assert_eq!(ed.text, "select nq <");
}

#[test]
fn backspace_does_not_remove_data_or_operators_as_empty_pairs() {
    for (engine, before, suffix) in [
        (PostgreSql, r"select E'a\'", "'"),
        (PostgreSql, "select 'x''", "'"),
        (PostgreSql, "-- (", ")"),
        (Oracle, "select :\"p(", "\""),
        (Oracle, "select a <", "> b"),
        (Oracle, "select q'[(", ")]' from dual"),
    ] {
        let (ctx, mut ed) = setup(engine, &format!("{before}{suffix}"));
        ed.restore_selection([before.chars().count(); 2]);
        frame(&ctx, &mut ed, vec![key(Key::Backspace)]);
        assert_eq!(ed.text, format!("{}{suffix}", &before[..before.len() - 1]));
    }
}

#[test]
fn wrapping_checks_both_selection_boundaries() {
    for (engine, selected, suffix) in [
        (PostgreSql, "x + 'á", "b'"),
        (PostgreSql, "x; -- ab", "c"),
        (Oracle, "x + q'[abc", "]'"),
        (Oracle, "x + :\"abc", "\""),
    ] {
        let (ctx, mut ed) = setup(engine, &format!("select {selected}{suffix}"));
        ed.restore_selection([7 + selected.chars().count(), 7]);
        frame(&ctx, &mut ed, vec![Event::Text("(".into())]);
        assert_eq!(ed.text, format!("select ({suffix}"));
    }
}

#[test]
fn mixed_input_and_excessive_rescans_are_left_to_textedit() {
    for other in [
        key(Key::PageDown),
        key(Key::Enter),
        key(Key::Tab),
        Event::Text("\n".into()),
        Event::Paste("xy".into()),
    ] {
        assert!(input(PostgreSql, &[Event::Text("(".into()), other]).is_none());
    }
    let sql = "x".repeat(crate::indent::AUTO_BYTES - 1);
    let mut text = Cow::Borrowed(sql.as_str());
    assert!(!type_pairs(
        PostgreSql,
        &mut text,
        sql.len(),
        &"(".repeat(64)
    ));
}

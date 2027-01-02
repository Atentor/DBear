use super::*;
use database::Engine::{self, Oracle, PostgreSql};

fn editor_at(engine: Engine, marked: &str, indent: bool) -> (Context, SqlEditor) {
    let (before, after) = marked.split_once('|').unwrap();
    let (ctx, mut editor) = setup(&format!("{before}{after}"));
    editor.set_engine(engine);
    editor.auto_pairs = true;
    editor.auto_indent = indent;
    editor.restore_selection([before.chars().count(); 2]);
    (ctx, editor)
}

fn expect_caret(editor: &SqlEditor, marked: &str) {
    let (before, after) = marked.split_once('|').unwrap();
    assert_eq!(editor.text, format!("{before}{after}"));
    assert_eq!(editor.selection_indices(), [before.chars().count(); 2]);
}

fn type_text(ctx: &Context, editor: &mut SqlEditor, text: &str) {
    for c in text.chars() {
        frame(ctx, editor, vec![Event::Text(c.to_string())]);
    }
}

#[test]
fn mssql_templates_leave_transaction_and_try_headers_available() {
    for keyword in ["BEGIN", "DECLARE", "FOR", "LOOP", "CASE"] {
        let (ctx, mut ed) = editor_at(Engine::SqlServer, &format!("{keyword}|"), true);
        type_text(&ctx, &mut ed, " ");
        expect_caret(&ed, &format!("{keyword} |"));
    }
    for keyword in ["IF", "WHILE"] {
        let (ctx, mut ed) = editor_at(Engine::SqlServer, &format!("{keyword}|"), true);
        type_text(&ctx, &mut ed, " ");
        expect_caret(&ed, &format!("{keyword} | BEGIN\n    \nEND;"));
        type_text(&ctx, &mut ed, "@x < 10");
        frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
        assert!(ed.text.contains("BEGIN\n    \nEND;"), "{}", ed.text);
    }
}

#[test]
fn mysql_while_template_uses_do_and_transaction_begin_stays_literal() {
    for prefix in ["BEGIN", "DECLARE", "FOR", "FOREACH"] {
        let (ctx, mut ed) = editor_at(Engine::MySql, &format!("{prefix}|"), false);
        type_text(&ctx, &mut ed, " ");
        expect_caret(&ed, &format!("{prefix} |"));
    }
    let (ctx, mut ed) = editor_at(Engine::MySql, "while|", true);
    type_text(&ctx, &mut ed, " ");
    expect_caret(&ed, "while | do\n    \nend while;");
    type_text(&ctx, &mut ed, "i < 5");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(&ed, "while i < 5 do\n    |\nend while;");
}

#[test]
fn if_places_the_caret_in_the_condition_then_enters_the_body() {
    for indent in [false, true] {
        let pad = if indent { "    " } else { "" };
        let (ctx, mut ed) = editor_at(Oracle, "|", indent);
        type_text(&ctx, &mut ed, "IF ");
        expect_caret(&ed, &format!("IF | THEN\n{pad}\nEND IF;"));
        type_text(&ctx, &mut ed, "ação = 1");
        frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
        expect_caret(&ed, &format!("IF ação = 1 THEN\n{pad}|\nEND IF;"));
        type_text(&ctx, &mut ed, "x");
        expect_caret(&ed, &format!("IF ação = 1 THEN\n{pad}x|\nEND IF;"));
    }
}

#[test]
fn enter_expands_if_in_one_undoable_edit() {
    let (ctx, mut ed) = editor_at(PostgreSql, "IF|", true);
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(&ed, "IF | THEN\n    \nEND IF;");
    frame(&ctx, &mut ed, vec![key(Key::Z, CTRL)]);
    expect_caret(&ed, "IF|");
}

#[test]
fn while_keeps_lowercase_and_loop_starts_in_its_body() {
    let (ctx, mut ed) = editor_at(Oracle, "while|", true);
    type_text(&ctx, &mut ed, " ");
    expect_caret(&ed, "while | loop\n    \nend loop;");
    type_text(&ctx, &mut ed, "n < 5");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(&ed, "while n < 5 loop\n    |\nend loop;");

    let (ctx, mut ed) = editor_at(Oracle, "LOOP|", true);
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(&ed, "LOOP\n    |\nEND LOOP;");
}

#[test]
fn nested_blocks_keep_the_outer_body_and_closing_delimiters() {
    for (engine, start, end) in [
        (Oracle, "BEGIN\n    ", "\nEND;\n/"),
        (PostgreSql, "DO $$\nBEGIN\n    ", "\nEND;\n$$;"),
    ] {
        let (ctx, mut ed) = editor_at(engine, &format!("{start}LOOP|{end}"), true);
        frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
        expect_caret(&ed, &format!("{start}LOOP\n        |\n    END LOOP;{end}"));
        type_text(&ctx, &mut ed, "IF ");
        expect_caret(
            &ed,
            &format!(
                "{start}LOOP\n        IF | THEN\n            \n        END IF;\n    END LOOP;{end}"
            ),
        );
    }
}

#[test]
fn only_standalone_block_openers_expand_in_sql_code() {
    for (engine, prefix) in [
        (PostgreSql, "CREATE TABLE IF"),
        (PostgreSql, "SELECT * FROM t FOR"),
        (Oracle, "END IF"),
        (Oracle, "END LOOP"),
        (Oracle, "-- IF"),
        (Oracle, "/*\nIF"),
        (Oracle, "SELECT q'[texto\nIF"),
        (PostgreSql, "SELECT 'texto\nIF"),
        (PostgreSql, "SELECT \"texto\nIF"),
        (PostgreSql, "SELECT $msg$\nIF"),
        (PostgreSql, "DO $$\nBEGIN\n    /*\nIF"),
    ] {
        let (ctx, mut ed) = editor_at(engine, &format!("{prefix}|"), false);
        type_text(&ctx, &mut ed, " ");
        expect_caret(&ed, &format!("{prefix} |"));
    }
}

#[test]
fn paste_and_disabled_pairing_do_not_create_blocks() {
    let (ctx, mut ed) = editor_at(Oracle, "|", false);
    frame(&ctx, &mut ed, vec![Event::Paste("IF ".into())]);
    expect_caret(&ed, "IF |");

    let (ctx, mut ed) = editor_at(Oracle, "|", true);
    ed.auto_pairs = false;
    type_text(&ctx, &mut ed, "IF ");
    expect_caret(&ed, "IF |");
}

#[test]
fn for_loop_fields_case_and_manual_then() {
    let (ctx, mut ed) = editor_at(Oracle, "FOR|", true);
    type_text(&ctx, &mut ed, " ");
    expect_caret(&ed, "FOR | IN  LOOP\n    \nEND LOOP;");
    type_text(&ctx, &mut ed, "i");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(&ed, "FOR i IN | LOOP\n    \nEND LOOP;");
    type_text(&ctx, &mut ed, "1..5");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(&ed, "FOR i IN 1 .. 5 LOOP\n    |\nEND LOOP;");

    let (ctx, mut ed) = editor_at(PostgreSql, "DO $$\r\nBEGIN\r\n    |\r\nEND;\r\n$$;", true);
    type_text(&ctx, &mut ed, "CASE ");
    expect_caret(
        &ed,
        "DO $$\r\nBEGIN\r\n    CASE\r\n        WHEN | THEN\r\n            \r\n    END CASE;\r\nEND;\r\n$$;",
    );
    type_text(&ctx, &mut ed, "n=2 THEN");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(
        &ed,
        "DO $$\r\nBEGIN\r\n    CASE\r\n        WHEN n = 2 THEN\r\n            |\r\n    END CASE;\r\nEND;\r\n$$;",
    );
}

#[test]
fn begin_and_declare_are_procedural_and_existing_endings_are_kept() {
    let (ctx, mut ed) = editor_at(Oracle, "CREATE OR REPLACE PROCEDURE p IS\nBEGIN|", true);
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    expect_caret(&ed, "CREATE OR REPLACE PROCEDURE p IS\nBEGIN\n    |\nEND;");
    let (ctx, mut ed) = editor_at(PostgreSql, "DO $$\nDECLARE|\n$$;", true);
    type_text(&ctx, &mut ed, " ");
    expect_caret(&ed, "DO $$\nDECLARE\n    |\nBEGIN\n    \nEND;\n$$;");
    let (ctx, mut ed) = editor_at(PostgreSql, "BEGIN|", true);
    type_text(&ctx, &mut ed, " TRANSACTION;");
    expect_caret(&ed, "BEGIN TRANSACTION;|");
    let (ctx, mut ed) = editor_at(Oracle, "LOOP|\nEND LOOP;", false);
    type_text(&ctx, &mut ed, " ");
    expect_caret(&ed, "LOOP |\nEND LOOP;");
}

fn tab(ctx: &Context, ed: &mut SqlEditor) {
    frame(ctx, ed, vec![key(Key::Tab, Modifiers::NONE)]);
}

#[test]
fn tab_visits_generated_fields_with_grouped_events_and_unicode() {
    let (ctx, mut ed) = editor_at(
        PostgreSql,
        "DO $do$\r\nBEGIN\r\n    |\r\nEND;\r\n$do$;",
        true,
    );
    frame(&ctx, &mut ed, vec![Event::Text("foreach Ação".into())]);
    tab(&ctx, &mut ed);
    expect_caret(
        &ed,
        "DO $do$\r\nBEGIN\r\n    foreach Ação in array | loop\r\n        \r\n    end loop;\r\nEND;\r\n$do$;",
    );
    type_text(&ctx, &mut ed, "valores");
    tab(&ctx, &mut ed);
    expect_caret(
        &ed,
        "DO $do$\r\nBEGIN\r\n    foreach Ação in array valores loop\r\n        |\r\n    end loop;\r\nEND;\r\n$do$;",
    );
    assert!(ed.block_fields.is_none());

    let (ctx, mut ed) = editor_at(Oracle, "|", false);
    frame(
        &ctx,
        &mut ed,
        vec![
            Event::Text("I".into()),
            Event::Text("F ".into()),
            Event::Text("É".into()),
        ],
    );
    expect_caret(&ed, "IF É| THEN\n\nEND IF;");
    type_text(&ctx, &mut ed, " = 1 then");
    tab(&ctx, &mut ed);
    expect_caret(&ed, "IF É = 1 then\n|\nEND IF;");
}

#[test]
fn tab_stops_at_the_body_after_declarations_and_case_conditions() {
    for engine in [Oracle, PostgreSql] {
        let (prefix, suffix) = if engine == Oracle {
            ("", "")
        } else {
            ("DO $$\n", "\n$$;")
        };
        let (ctx, mut ed) = editor_at(engine, &format!("{prefix}DECLARE|{suffix}"), true);
        tab(&ctx, &mut ed);
        type_text(&ctx, &mut ed, "ação int;");
        tab(&ctx, &mut ed);
        expect_caret(
            &ed,
            &format!("{prefix}DECLARE\n    ação int;\nBEGIN\n    |\nEND;{suffix}"),
        );
        type_text(&ctx, &mut ed, "CASE ");
        type_text(&ctx, &mut ed, "ação=1");
        tab(&ctx, &mut ed);
        expect_caret(
            &ed,
            &format!(
                "{prefix}DECLARE\n    ação int;\nBEGIN\n    CASE\n        WHEN ação = 1 THEN\n            |\n    END CASE;\nEND;{suffix}"
            ),
        );
    }
}

#[test]
fn automatic_suggestions_do_not_steal_tab_from_a_template() {
    let (ctx, mut ed) = editor_at(Oracle, "IF|", true);
    tab(&ctx, &mut ed);
    type_text(&ctx, &mut ed, "sel");
    assert!(ed.completion.as_ref().is_some_and(|list| !list.manual));
    tab(&ctx, &mut ed);
    expect_caret(&ed, "IF sel THEN\n    |\nEND IF;");

    let (ctx, mut ed) = editor_at(Oracle, "IF|", true);
    tab(&ctx, &mut ed);
    type_text(&ctx, &mut ed, "sel");
    frame(&ctx, &mut ed, vec![key(Key::Space, CTRL)]);
    let list = ed.completion.as_ref().unwrap();
    assert!(list.manual);
    let item = list.items[list.selected].insert.clone();
    tab(&ctx, &mut ed);
    expect_caret(&ed, &format!("IF {item}| THEN\n    \nEND IF;"));
}

#[test]
fn a_handwritten_header_and_cancelled_or_undone_fields_keep_normal_tab() {
    let (ctx, mut ed) = editor_at(Oracle, "IF x| THEN\n    \nEND IF;", false);
    tab(&ctx, &mut ed);
    assert_eq!(ed.selection_indices()[0], ed.selection_indices()[1]);
    expect_caret(&ed, "IF x\t| THEN\n    \nEND IF;");
    for cancel in [key(Key::Escape, Modifiers::NONE), key(Key::Z, CTRL)] {
        let (ctx, mut ed) = editor_at(Oracle, "IF|", true);
        tab(&ctx, &mut ed);
        assert!(ed.in_generated_field());
        frame(&ctx, &mut ed, vec![cancel]);
        assert!(ed.block_fields.is_none());
    }
}

#[test]
fn expression_contexts_and_declaration_sections_cannot_start_statement_blocks() {
    for (engine, marked) in [
        (Oracle, "SELECT CASE WHEN x THEN CASE|"),
        (Oracle, "SELECT CASE WHEN x THEN 1 ELSE IF|"),
        (
            Oracle,
            "CREATE OR REPLACE PACKAGE pkg AS\nBEGIN|\nEND pkg;\n/",
        ),
        (
            Oracle,
            "CREATE OR REPLACE PACKAGE BODY pkg AS\n    x NUMBER;\n    IF|",
        ),
        (Oracle, "CREATE PROCEDURE p IS\n    CURSOR c IS\n    BEGIN|"),
        (Oracle, "CREATE VIEW v AS\nBEGIN|"),
        (Oracle, "DECLARE\n    a NUMBER;\n    FOR|"),
        (Oracle, "FOREACH|"),
        (
            PostgreSql,
            "CREATE FUNCTION f() RETURNS int LANGUAGE SQL AS $$\nIF|\n$$;",
        ),
        (
            PostgreSql,
            "CREATE PROCEDURE p() AS $x$\nBEGIN|\n$x$ LANGUAGE \"sql\";",
        ),
        (
            PostgreSql,
            "CREATE PROCEDURE p() LANGUAGE SQL BEGIN ATOMIC\nIF|",
        ),
        (PostgreSql, "DO LANGUAGE plpython3u $p$\nIF|\n$p$;"),
    ] {
        let (ctx, mut ed) = editor_at(engine, marked, false);
        type_text(&ctx, &mut ed, " ");
        expect_caret(&ed, &marked.replace('|', " |"));
    }
}

#[test]
fn procedure_bodies_triggers_and_labels_follow_the_enclosing_scope() {
    for (engine, before, word, after, template) in [
        (
            Oracle,
            "CREATE OR REPLACE PACKAGE BODY pkg AS\n    PROCEDURE p IS\n        v NUMBER;\n    ",
            "BEGIN",
            "\nEND pkg;\n/",
            "BEGIN\n        |\n    END;",
        ),
        (
            Oracle,
            "CREATE TRIGGER trg AFTER INSERT ON t\n",
            "BEGIN",
            "\n/",
            "BEGIN\n    |\nEND;",
        ),
        (
            Oracle,
            "BEGIN\n    <<externo>>\n    ",
            "LOOP",
            "\nEND;\n/",
            "LOOP\n        |\n    END LOOP;",
        ),
        (
            PostgreSql,
            "CREATE PROCEDURE p() LANGUAGE plpgsql AS $p$\nBEGIN\n    <<externo>>\n    ",
            "WHILE",
            "\nEND;\n$p$;",
            "WHILE | LOOP\n        \n    END LOOP;",
        ),
    ] {
        let (ctx, mut ed) = editor_at(engine, &format!("{before}{word}|{after}"), true);
        type_text(&ctx, &mut ed, " ");
        expect_caret(&ed, &format!("{before}{template}{after}"));
    }
}

#[test]
fn editing_before_existing_bodies_does_not_duplicate_their_endings() {
    for (engine, marked) in [
        (Oracle, "BEGIN\nIF|\n  NULL;\nEND IF;\nEND;\n/"),
        (
            PostgreSql,
            "DO $$\nBEGIN\nLOOP|\n  PERFORM f();\nEND LOOP;\nEND;\n$$;",
        ),
        (
            Oracle,
            "CREATE PACKAGE BODY pkg AS\n    PROCEDURE p IS\n    BEGIN|\n        IF x THEN NULL; END IF;\n    END p;\nEND pkg;\n/",
        ),
        (
            Oracle,
            "BEGIN\n    IF|\n        do_work();\n    END /*keep*/ IF;\nEND;\n/",
        ),
        (
            Oracle,
            "DECLARE|\n    v NUMBER;\n    PROCEDURE sub IS BEGIN NULL; END sub;\nBEGIN NULL; END;",
        ),
        (
            PostgreSql,
            "DO $b$\nBEGIN\n    LOOP|\n        PERFORM f();\n    END LOOP;\nEND;\n$b$;",
        ),
        (
            PostgreSql,
            "IF|\n    -- note\n    a > 1 THEN\n    PERFORM f();\nEND IF;",
        ),
    ] {
        let (ctx, mut ed) = editor_at(engine, marked, true);
        type_text(&ctx, &mut ed, " ");
        assert!(!ed.in_generated_field());
        assert_eq!(
            ed.text.to_ascii_uppercase().matches("END").count(),
            marked.to_ascii_uppercase().matches("END").count(),
            "{}",
            ed.text
        );
    }
}

#[test]
fn a_less_indented_outer_if_still_gets_an_inner_if() {
    let (ctx, mut ed) = editor_at(
        Oracle,
        "BEGIN\n    IF ok THEN\n        IF|\n    END IF;\nEND;",
        true,
    );
    tab(&ctx, &mut ed);
    expect_caret(
        &ed,
        "BEGIN\n    IF ok THEN\n        IF | THEN\n            \n        END IF;\n    END IF;\nEND;",
    );
}

#[test]
fn enter_allows_multiple_declarations_before_tab_enters_begin() {
    let (ctx, mut ed) = editor_at(Oracle, "DECLARE|", true);
    tab(&ctx, &mut ed);
    type_text(&ctx, &mut ed, "x int;");
    frame(&ctx, &mut ed, vec![key(Key::Enter, Modifiers::NONE)]);
    type_text(&ctx, &mut ed, "y int;");
    tab(&ctx, &mut ed);
    expect_caret(&ed, "DECLARE\n    x int;\n    y int;\nBEGIN\n    |\nEND;");
}

#[test]
fn typing_generated_words_explicitly_never_inserts_a_second_copy() {
    for (word, value, expected) in [
        ("FOR", "índice in ", "FOR índice in | LOOP\n\nEND LOOP;"),
        ("FOR", "i IN 1..4", "FOR i IN 1..4 LOOP\n|\nEND LOOP;"),
        (
            "FOR",
            "r in (select 'IN' as s) loop",
            "FOR r in (select 'IN' as s) loop\n|\nEND LOOP;",
        ),
        ("foreach", "n IN", "foreach n IN array | loop\n\nend loop;"),
        (
            "FOREACH",
            "n in array ",
            "FOREACH n in array | LOOP\n\nEND LOOP;",
        ),
        (
            "FOREACH",
            "n IN ARRAY vals",
            "FOREACH n IN ARRAY vals LOOP\n|\nEND LOOP;",
        ),
        (
            "IF",
            "ok then /* THEN */",
            "IF ok then /* THEN */\n|\nEND IF;",
        ),
        ("if", "msg = 'then'", "if msg = 'then' then\n|\nend if;"),
        (
            "WHILE",
            "ok /* loop */",
            "WHILE ok /* loop */ LOOP\n|\nEND LOOP;",
        ),
    ] {
        let (ctx, mut ed) = editor_at(PostgreSql, &format!("{word}|"), false);
        tab(&ctx, &mut ed);
        frame(&ctx, &mut ed, vec![Event::Text(value.into())]);
        tab(&ctx, &mut ed);
        expect_caret(&ed, expected);
    }
}

#[test]
fn changes_inside_the_field_keep_tab_but_edits_outside_disable_it() {
    let (ctx, mut ed) = editor_at(Oracle, "\u{2003}IF|", false);
    tab(&ctx, &mut ed);
    type_text(&ctx, &mut ed, "v=3");
    frame(&ctx, &mut ed, vec![key(Key::ArrowLeft, Modifiers::SHIFT)]);
    assert!(ed.in_generated_field());
    type_text(&ctx, &mut ed, "5");
    tab(&ctx, &mut ed);
    expect_caret(&ed, "\u{2003}IF v=5 THEN\n\u{2003}|\n\u{2003}END IF;");

    let (ctx, mut ed) = editor_at(Oracle, "IF|", true);
    tab(&ctx, &mut ed);
    type_text(&ctx, &mut ed, "ok");
    frame(&ctx, &mut ed, vec![key(Key::ArrowRight, Modifiers::NONE)]);
    assert!(ed.block_fields.is_none());

    let (ctx, mut ed) = editor_at(Oracle, "BEGIN\n    DECLARE|\nEND;", true);
    tab(&ctx, &mut ed);
    type_text(&ctx, &mut ed, "v int;");
    tab(&ctx, &mut ed);
    expect_caret(
        &ed,
        "BEGIN\n    DECLARE\n        v int;\n    BEGIN\n        |\n    END;\nEND;",
    );
}

#[test]
fn grouped_events_paste_and_oversized_edits_keep_user_text() {
    let (ctx, mut ed) = editor_at(Oracle, "|", false);
    frame(
        &ctx,
        &mut ed,
        vec![Event::Paste("IF".into()), Event::Text(" ".into())],
    );
    expect_caret(&ed, "IF |");
    let (ctx, mut ed) = editor_at(Oracle, "IF|", false);
    frame(
        &ctx,
        &mut ed,
        vec![Event::Text(" ".into()), key(Key::Tab, Modifiers::NONE)],
    );
    frame(&ctx, &mut ed, vec![]);
    expect_caret(&ed, "IF  THEN\n|\nEND IF;");
    for engine in [Oracle, PostgreSql] {
        let tail = format!("\n-- {}\nEND IF;", "á".repeat(9000));
        let (ctx, mut ed) = editor_at(engine, &format!("IF|{tail}"), true);
        type_text(&ctx, &mut ed, " ");
        expect_caret(&ed, &format!("IF |{tail}"));
    }
}

#[test]
#[ignore = "local editor frame timings with pairs and block navigation"]
fn completion_frame_cost() {
    use std::time::Instant;
    for engine in [Oracle, PostgreSql] {
        let (begin, end) = if engine == Oracle {
            ("BEGIN", "END;\n/")
        } else {
            ("DO $$\nBEGIN", "END;\n$$;")
        };
        let marked = format!("{begin}\n{}    | \n{end}", "    v := v + 1;\n".repeat(900));
        let mut times = Vec::new();
        for _ in 0..12 {
            let (ctx, mut ed) = editor_at(engine, &marked, true);
            for event in [
                Event::Text("IF ".into()),
                Event::Text("f(".into()),
                Event::Text("v)".into()),
                key(Key::Tab, Modifiers::NONE),
            ] {
                let start = Instant::now();
                frame(&ctx, &mut ed, vec![event]);
                times.push(start.elapsed());
            }
            assert!(ed.text.contains("IF f(v) THEN\n        \n    END IF;"));
        }
        times.sort();
        eprintln!(
            "{engine:?} {} bytes, {} frames, median {:?}, max {:?}",
            marked.len(),
            times.len(),
            times[times.len() / 2],
            times.last().unwrap()
        );
    }
}

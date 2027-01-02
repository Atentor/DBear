use super::{SqlEditor, completion::Completion};
use database::{Catalog, Column, DbObject, ObjectKind, Schema};
use egui::{Context, Event, Key, Modifiers, PointerButton, RawInput, Rect, Shape, vec2};

pub(super) fn table(name: &str, columns: &[&str]) -> DbObject {
    DbObject {
        name: name.into(),
        oid: 1,
        kind: ObjectKind::Table,
        routine_name: None,
        return_type: None,
        routine_args: None,
        is_domain: false,
        ordered_set: false,
        columns: columns
            .iter()
            .map(|field| Column {
                name: (*field).into(),
                data_type: "text".into(),
                nullable: true,
                primary_key: false,
                details: Default::default(),
            })
            .collect(),
        table_options: None,
        size: None,
        sections: Default::default(),
    }
}

pub(super) fn catalog() -> Catalog {
    let mut view = table("resumo", &["total"]);
    view.kind = ObjectKind::View;
    let mut index = table("tb_index", &[]);
    index.kind = ObjectKind::Index;
    Catalog {
        schemas: vec![
            Schema {
                name: "public".into(),
                objects: vec![
                    table("tbvideos", &["id", "titulo", "Área", "order"]),
                    table("tbautores", &["id", "nome"]),
                    view,
                    index,
                ],
            },
            Schema {
                name: "Loja 1".into(),
                objects: vec![table("tbvideos", &["outra"]), table("A\"B", &["Nº"])],
            },
        ],
        ..Default::default()
    }
}

#[test]
fn mssql_unclosed_identifier_never_eats_the_following_query() {
    let mut catalog = catalog();
    catalog.engine = database::Engine::SqlServer;
    catalog.default_schema = "public".into();
    for tail in [" WHERE col = \"text\"", " -- closing escape ]]"] {
        let prefix = "SELECT * FROM [tbv";
        let sql = format!("{prefix}{tail}");
        let suggestions = Completion::suggest(&sql, prefix.len(), Some(&catalog), true).unwrap();
        assert_eq!(&sql[suggestions.replace], "[tbv");
    }
}

#[test]
fn mssql_completion_handles_brackets_native_variables_and_routines() {
    let mut catalog = catalog();
    catalog.engine = database::Engine::SqlServer;
    catalog.default_schema = "dbo".into();
    let mut procedure = table("Listar", &[]);
    procedure.kind = ObjectKind::Procedure;
    procedure.routine_name = Some(procedure.name.clone());
    catalog.schemas[0].name = "dbo".into();
    catalog.schemas[0].objects.push(procedure);
    catalog.schemas[1]
        .objects
        .push(table("A]B", &["order", "Preço"]));
    let suggestions = |sql: &str| {
        let cursor = sql.find('|').unwrap();
        Completion::suggest(&sql.replace('|', ""), cursor, Some(&catalog), true)
            .unwrap()
            .items
            .into_iter()
            .map(|i| i.insert)
            .collect::<Vec<_>>()
    };
    assert!(suggestions("SELECT * FROM [Loja 1].[A]]B|]").contains(&"[A]]B] a".into()));
    assert!(suggestions("SELECT p.| FROM [Loja 1].[A]]B] p").contains(&"[order]".into()));
    assert!(suggestions("SELECT p.| FROM [DBO].TbVideos p").contains(&"titulo".into()));
    assert!(suggestions("EXEC List|").contains(&"dbo.Listar".into()));
    assert!(suggestions("SELECT STRING_AG|").contains(&"STRING_AGG".into()));
    assert!(suggestions("SELECT @@VER|").contains(&"@@VERSION".into()));
    let columns = suggestions("SELECT * FROM dbo.tbvideos a\nSELECT a.| FROM dbo.tbautores a");
    assert!(columns.contains(&"nome".into()));
    assert!(!columns.contains(&"titulo".into()));
    let prefix = "WITH tbvideos AS (SELECT 1 AS n) SELECT a.";
    let sql = format!("{prefix} FROM TBVIDEOS a");
    assert!(Completion::suggest(&sql, prefix.len(), Some(&catalog), true).is_none());
    let vars = suggestions("DECLARE @origem int;\nGO\nDECLARE @outro int; SELECT @o|");
    assert!(vars.contains(&"@outro".into()));
    assert!(!vars.contains(&"@origem".into()));
}

#[test]
fn mysql_completion_uses_the_current_database_and_backticks() {
    let mut catalog = catalog();
    catalog.engine = database::Engine::MySql;
    catalog.default_schema = "public".into();
    catalog.schemas[1]
        .objects
        .push(table("My`Order", &["MixedCase", "key", "order"]));
    let suggestions = |sql: &str| {
        let cursor = sql.find('|').unwrap();
        Completion::suggest(&sql.replace('|', ""), cursor, Some(&catalog), true)
            .unwrap()
            .items
            .into_iter()
            .map(|i| i.insert)
            .collect::<Vec<_>>()
    };
    let columns = suggestions("SELECT p.| FROM `Loja 1`.`My``Order` p");
    assert!(columns.contains(&"MixedCase".into()));
    assert!(columns.contains(&"`key`".into()));
    assert!(columns.contains(&"`order`".into()));
    assert!(suggestions("SELECT * FROM `Loja 1`.`My|").contains(&"`My``Order` a".into()));
    assert!(suggestions("SELECT JSON_EX|").contains(&"JSON_EXTRACT".into()));
    assert!(suggestions("SELECT * FROM tbvideos a WHERE a.|").contains(&"titulo".into()));
}

#[test]
fn same_table_name_and_oid_complete_only_from_the_supplied_workspace() {
    for (owner, peer) in [("compras", "vendas"), ("vendas", "compras")] {
        let cat = Catalog {
            default_schema: owner.into(),
            schemas: vec![Schema {
                name: owner.into(),
                objects: vec![table("items", &[owner])],
            }],
            ..Default::default()
        };
        let sql = "select a. from items a";
        for manual in [true, false] {
            let result = Completion::suggest(sql, "select a.".len(), Some(&cat), manual).unwrap();
            assert!(result.items.iter().any(|entry| entry.insert == owner));
            assert!(!result.items.iter().any(|entry| entry.insert == peer));
        }
    }
}

#[test]
fn automatic_suggestions_keep_top_ranked_matches_and_manual_can_reach_every_table() {
    let limit = super::completion::AUTOMATIC_LIMIT;
    let mut cat = catalog();
    cat.schemas = vec![
        Schema {
            name: "other".into(),
            objects: (0..500)
                .map(|n| table(&format!("orders_{n}"), &[]))
                .collect(),
        },
        Schema {
            name: "public".into(),
            objects: (0..500)
                .map(|n| table(&format!("my_orders_{n}"), &[]))
                .chain((0..500).map(|n| table(&format!("orders_{n}"), &[])))
                .collect(),
        },
    ];
    let suggest =
        |sql: &str, manual| Completion::suggest(sql, sql.len(), Some(&cat), manual).unwrap();
    for sql in [
        "select * from ",
        "select * from ord",
        "select * from other.",
    ] {
        let auto = suggest(sql, false);
        let manual = suggest(sql, true);
        assert!(auto.limited && !manual.limited);
        assert_eq!(auto.items.len(), limit);
        assert!(manual.items.len() >= 500);
        for (a, b) in auto.items.iter().zip(manual.items) {
            assert_eq!(a.insert, b.insert);
            assert_eq!(a.detail, b.detail);
        }
    }
    let narrowed = suggest("select * from orders_499", false);
    assert_eq!(narrowed.items[0].insert, "orders_499 a");
    assert!(!narrowed.limited);
}

#[test]
#[ignore = "reproducible CPU benchmark for large catalogs"]
fn large_catalog() {
    let mut cat = catalog();
    cat.schemas.truncate(1);
    cat.schemas[0].objects = (0..50_000)
        .map(|n| table(&format!("orders_{n}"), &[]))
        .collect();
    for (prefix, expected) in [("", 50_001), ("orders_404", 111), ("dummy", 0)] {
        let sql = format!("select * from {prefix}");
        let mut samples = Vec::new();
        for _ in 0..20 {
            let t = std::time::Instant::now();
            let list = Completion::suggest(&sql, sql.len(), Some(&cat), true);
            assert_eq!(list.as_ref().map_or(0, |c| c.items.len()), expected);
            drop(list);
            samples.push(t.elapsed().as_secs_f64() * 1000.);
        }
        samples.sort_by(f64::total_cmp);
        println!(
            "50k tables, {expected} matches, p50 {:.3} ms p95 {:.3} ms",
            samples[10], samples[19]
        );
    }
}

// The marker is the caret, not necessarily at the end of the statement.
fn options(marked: &str, manual: bool) -> Vec<String> {
    let cursor = marked.find('|').unwrap();
    let sql = marked.replacen('|', "", 1);
    let Some(list) = Completion::suggest(&sql, cursor, Some(&catalog()), manual) else {
        return Vec::new();
    };
    list.items.into_iter().map(|i| i.insert).collect()
}

fn first(marked: &str) -> String {
    options(marked, false)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{marked}"))
}

#[test]
fn sequences_join_and_comma_sources_without_rewriting_aliases() {
    assert_eq!(first("select * from tb|"), "tbvideos a");
    assert_eq!(first("select * from tbvideos a, tbau|"), "tbautores b");
    assert_eq!(
        first("select * from tbvideos a,tbautores b LEFT JOIN public.res|"),
        "resumo c"
    );
    assert_eq!(
        first("select * from tbvideos AS A JOIN tbvideos c ON a.id = c.id, tb|"),
        "tbvideos b"
    );
    assert_eq!(
        first("select * from tb| j join tbautores a on a.id=j.id"),
        "tbvideos"
    );
    assert_eq!(first("SELECT * FROM tb| AS \"Autor\""), "tbvideos");
    assert_eq!(first("select * from tb|, tbautores a"), "tbvideos b");
    assert_eq!(first("select * from tbvideos a join tbautores as |"), "b");
    assert_eq!(options("select * from tbvideos |", true)[0], "a");
    assert!(options("select * from tbvideos a|", false).is_empty());
    assert!(options("select * from tbvideos as a|", false).is_empty());
    let full = ('a'..='z')
        .map(|c| format!("tbvideos {c}"))
        .collect::<Vec<_>>()
        .join(", ");
    assert_eq!(first(&format!("select * from {full}, tb|")), "tbvideos aa");
}

#[test]
fn columns_respect_qualified_names_aliases_and_unicode() {
    assert_eq!(
        options("select a.| from tbvideos a join tbautores b on true", false),
        ["id", "titulo", "\"Área\"", "\"order\""]
    );
    assert_eq!(first("select b.no| from public.tbautores as b"), "nome");
    assert_eq!(first("select count(a.ti|) from tbvideos a"), "titulo");
    assert_eq!(first("select * from tbvideos a where ti|"), "a.titulo");
    assert_eq!(first("select * from tbvideos a order by a.ár|"), "\"Área\"");
    assert_eq!(
        first("select \"T\".| from \"Loja 1\".tbvideos \"T\""),
        "outra"
    );
    assert_eq!(first("select * from \"Loja 1\".\"A|"), "\"A\"\"B\" a");
    assert_eq!(first("select * from loja|"), "\"Loja 1\".");
    assert_eq!(
        options("select * from tb|", false),
        ["tbvideos a", "tbautores a", "\"Loja 1\".tbvideos a"]
    );
    assert_eq!(first("select * from public.tb|"), "tbvideos a");
    assert_eq!(first("select id| from tbvideos a, tbautores b"), "a.id");
    assert_eq!(first("update tbvideos a set ti|"), "titulo");
    assert_eq!(first("insert into tb|"), "tbvideos");
    assert_eq!(first("alter table tb|"), "tbvideos");
}

#[test]
fn aliases_are_local_to_the_statement_and_query_block() {
    assert_eq!(
        first("select * from tbvideos a\n \nselect * from tb|"),
        "tbvideos a"
    );
    assert!(options("select * from tbvideos a\n\nselect a.|", false).is_empty());
    assert_eq!(
        first("select ';' from x a; select * from /* x a; */ tb|"),
        "tbvideos a"
    );
    assert_eq!(
        first("select * from (select * from x a) z join tb|"),
        "tbvideos a"
    );
    assert_eq!(
        first("select * from x a where exists (select * from tb|)"),
        "tbvideos a"
    );
    assert_eq!(
        first("select * from x a union all select * from tb|"),
        "tbvideos a"
    );
    assert_eq!(
        first("select * from (select * from x) a join tb|"),
        "tbvideos b"
    );
    for sql in [
        "select 'from tb|'",
        "select E'a\\'tb|'",
        "-- select * from tb|",
        "select $$from tb|$$",
        "/* x /* nested */ tb| */",
        "select 1.2|",
    ] {
        assert!(options(sql, true).is_empty(), "{sql}");
    }
    let sql = "select '🍉' from tbvideos as x";
    let cursor = sql.find("tbv").unwrap() + 2;
    let list = Completion::suggest(sql, cursor, Some(&catalog()), true).unwrap();
    assert_eq!(&sql[list.replace], "tbvideos");
    assert_eq!(list.items[0].insert, "tbvideos");
    let sql = "select a.id from tbvideos a";
    let cursor = sql.find("id").unwrap();
    let list = Completion::suggest(sql, cursor, Some(&catalog()), true).unwrap();
    assert_eq!(&sql[list.replace], "id");
    let sql = "select * from \"tb where ativo; select 2";
    let cursor = sql.find(" where").unwrap();
    let list = Completion::suggest(sql, cursor, Some(&catalog()), true).unwrap();
    assert_eq!(&sql[list.replace], "\"tb");
}

#[test]
fn keyword_and_function_suggestions_follow_the_available_catalog() {
    for (sql, expected) in [
        ("sel", "select"),
        ("SEL", "SELECT"),
        ("SELECT cou", "count"),
    ] {
        let list = Completion::suggest(sql, sql.len(), None, false).unwrap();
        assert_eq!(list.items[0].insert, expected);
    }
    assert!(Completion::suggest("from tb", 7, None, false).is_none());
    let mut cat = catalog();
    for (kind, name) in [
        (ObjectKind::Function, "ler_dados"),
        (ObjectKind::Procedure, "ler_fila"),
    ] {
        let mut obj = table(&format!("{name}()"), &[]);
        obj.kind = kind;
        obj.routine_name = Some(name.into());
        cat.schemas[0].objects.push(obj);
    }
    for (sql, expected) in [
        ("select ler_", "ler_dados"),
        ("CALL public.ler_", "ler_fila"),
    ] {
        let list = Completion::suggest(sql, sql.len(), Some(&cat), false).unwrap();
        assert_eq!(list.items.len(), 1);
        assert_eq!(list.items[0].insert, expected);
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        pressed: true,
        physical_key: None,
        repeat: false,
    }
}

fn frame(
    ctx: &Context,
    editor: &mut SqlEditor,
    events: Vec<Event>,
) -> Vec<egui::epaint::ClippedShape> {
    let input = RawInput {
        events,
        screen_rect: Some(Rect::from_min_size(Default::default(), vec2(620., 280.))),
        ..Default::default()
    };
    let catalog = catalog();
    let mut out = ctx.run_ui(input, |ui| {
        editor.show_with_catalog(ui, Some(&catalog));
    });
    out.textures_delta.clear();
    std::mem::take(&mut out.shapes)
}

#[test]
fn indexed_completion_preserves_offsets_and_dialect_boundaries() {
    let ctx = super::test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    frame(&ctx, &mut editor, vec![]);
    let prefix = "select '🐻;';\ncreate function f() returns int language sql begin atomic\nselect case when true then 1 end;\n";
    let sql = format!("{prefix}select * from tb");
    frame(&ctx, &mut editor, vec![Event::Text(sql.clone())]);
    let start = editor.brackets.completion_start(editor.engine, sql.len());
    assert_eq!(&sql[..start], "select '🐻;';");
    assert_eq!(
        editor.completion.as_ref().unwrap().replace,
        sql.len() - 2..sql.len()
    );
    frame(&ctx, &mut editor, vec![key(Key::Tab, Modifiers::NONE)]);
    assert_eq!(editor.text, format!("{prefix}select * from tbvideos a"));
    assert_eq!(
        editor
            .brackets
            .completion_start(database::Engine::Oracle, sql.len()),
        0
    );
}

#[test]
fn popup_selection_dismissal_shortcuts_and_undo_in_the_real_editor() {
    let ctx = super::test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    let mut step = |event: Option<Event>| {
        frame(&ctx, &mut editor, event.into_iter().collect());
        (
            editor.text.clone(),
            editor
                .completion
                .as_ref()
                .map(|l| l.items[l.selected].insert.clone()),
        )
    };
    step(None);
    let sql = "select 'á' from tb";
    assert_eq!(
        step(Some(Event::Text(sql.into()))).1.as_deref(),
        Some("tbvideos a")
    );
    assert_eq!(
        step(Some(key(Key::Escape, Modifiers::NONE))),
        (sql.into(), None)
    );
    assert_eq!(
        step(Some(key(Key::Space, Modifiers::CTRL))).1.as_deref(),
        Some("tbvideos a")
    );
    assert_eq!(
        step(Some(key(Key::ArrowDown, Modifiers::NONE)))
            .1
            .as_deref(),
        Some("tbautores a")
    );
    assert_eq!(
        step(Some(key(Key::Tab, Modifiers::NONE))),
        ("select 'á' from tbautores a".into(), None)
    );
    assert_eq!(
        step(Some(key(Key::Z, Modifiers::COMMAND))),
        (sql.into(), None)
    );
    step(Some(key(Key::Space, Modifiers::COMMAND)));
    step(Some(key(Key::Enter, Modifiers::NONE)));
    step(Some(Event::Text(", tbau".into())));
    step(Some(key(Key::Tab, Modifiers::NONE)));
    step(Some(Event::Text(", res".into())));
    step(Some(key(Key::Enter, Modifiers::NONE)));
    assert_eq!(
        editor.current_sql(),
        "select 'á' from tbvideos a, tbautores b, resumo c"
    );
    assert_eq!(editor.cursor(), (1, editor.text.chars().count() + 1));
}

#[test]
fn chained_suggestions_and_scrolling_reveal_the_keyboard_selection() {
    let ctx = super::test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    frame(&ctx, &mut editor, vec![]);
    frame(&ctx, &mut editor, vec![key(Key::Space, Modifiers::CTRL)]);
    let shapes = frame(&ctx, &mut editor, vec![key(Key::ArrowUp, Modifiers::NONE)]);
    let list = editor.completion.as_ref().unwrap();
    assert_eq!(list.selected, list.items.len() - 1);
    assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text() == list.items[list.selected].insert && s.clip_rect.contains(t.pos + t.galley.size()*0.5))));
    frame(&ctx, &mut editor, vec![key(Key::Escape, Modifiers::NONE)]);
    let prefix = format!("select '{}' from pub", "x".repeat(90));
    frame(&ctx, &mut editor, vec![Event::Text(prefix)]);
    frame(&ctx, &mut editor, vec![]);
    frame(&ctx, &mut editor, vec![key(Key::Tab, Modifiers::NONE)]);
    frame(&ctx, &mut editor, vec![]);
    assert!(editor.text.ends_with("from public."));
    assert_eq!(
        editor.completion.as_ref().unwrap().items[0].insert,
        "tbvideos a"
    );
    frame(&ctx, &mut editor, vec![key(Key::Enter, Modifiers::NONE)]);
    frame(&ctx, &mut editor, vec![Event::Text(" where a".into())]);
    frame(&ctx, &mut editor, vec![key(Key::Tab, Modifiers::NONE)]);
    frame(&ctx, &mut editor, vec![key(Key::Tab, Modifiers::NONE)]);
    assert!(
        editor.text.ends_with("from public.tbvideos a where a.id"),
        "{}",
        editor.text
    );
}

#[test]
fn popup_click_keeps_typing_in_the_same_tab() {
    let ctx = super::test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    frame(&ctx, &mut editor, vec![]);
    frame(
        &ctx,
        &mut editor,
        vec![Event::Text("select * from tb".into())],
    );
    let pos = frame(&ctx, &mut editor, vec![])
        .into_iter()
        .find_map(|c| match c.shape {
            Shape::Text(t) if t.galley.text() == "tbautores a" => {
                Some(t.pos + t.galley.size() * 0.5)
            }
            _ => None,
        })
        .unwrap();
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut editor,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    pressed,
                    button: PointerButton::Primary,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert_eq!(editor.text, "select * from tbautores a");
    frame(&ctx, &mut editor, vec![Event::Text(" where a.".into())]);
    assert_eq!(editor.text, "select * from tbautores a where a.");
    assert_eq!(editor.completion.as_ref().unwrap().items.len(), 2);
}

pub(super) fn oracle_catalog() -> Catalog {
    let mut pkg = table("PKG_VENDAS", &[]);
    pkg.kind = ObjectKind::Package;
    pkg.sections.insert(
        "Procedimentos".into(),
        vec!["CALCULAR".into(), "InserirVenda".into()],
    );
    let mut seq = table("SEQ_PEDIDOS", &[]);
    seq.kind = ObjectKind::Sequence;
    Catalog {
        engine: database::Engine::Oracle,
        default_schema: "LOJA".into(),
        schemas: vec![
            Schema {
                name: "RH".into(),
                objects: vec![table("PEDIDOS", &["OUTRO"]), table("Caixa", &["Nº"])],
            },
            Schema {
                name: "LOJA".into(),
                objects: vec![
                    table("PEDIDOS", &["ID", "PREÇO#", "ORDER", "Cod", "REF#"]),
                    pkg,
                    seq,
                ],
            },
        ],
        ..Default::default()
    }
}

fn oracle_options(marked: &str) -> Vec<String> {
    let cursor = marked.find('|').unwrap();
    let sql = marked.replacen('|', "", 1);
    Completion::suggest(&sql, cursor, Some(&oracle_catalog()), true)
        .map(|list| list.items.into_iter().map(|i| i.insert).collect())
        .unwrap_or_default()
}

#[test]
fn oracle_defaults_and_quotes_resolve_by_owner_and_alias() {
    assert_eq!(
        oracle_options("select * from pe|"),
        ["PEDIDOS a", "RH.PEDIDOS a"]
    );
    assert_eq!(
        oracle_options("select * from pedidos A join rh.pe|"),
        ["PEDIDOS b"]
    );
    assert_eq!(
        oracle_options("select p.| from pedidos P"),
        ["ID", "\"PREÇO#\"", "\"ORDER\"", "\"Cod\"", "REF#"]
    );
    assert_eq!(
        oracle_options("select rh.pedidos.| from rh.pedidos"),
        ["OUTRO"]
    );
    assert_eq!(
        oracle_options(r#"select "a".| from RH."Caixa" "a""#),
        ["\"Nº\""]
    );
    assert!(oracle_options(r#"select A.| from RH."Caixa" "a""#).is_empty());
    assert_eq!(
        oracle_options("select p.| from rh.pedidos p minus select p.id from pedidos p"),
        ["OUTRO"]
    );
    assert_eq!(
        oracle_options("merge into pedidos p using rh.pedidos r on (p.id = r.|)"),
        ["OUTRO"]
    );
    assert_eq!(
        oracle_options("select t.| into registro from rh.pedidos t"),
        ["OUTRO"]
    );
    assert!(oracle_options("select :bi|nd from dual").is_empty());
    assert!(oracle_options("select q'[a'; sel|]' from dual").is_empty());
}

#[test]
fn legacy_oracle_completion_avoids_modern_pagination_and_json() {
    let mut catalog = oracle_catalog();
    catalog.oracle_legacy = true;
    let suggestions = |sql: &str| {
        Completion::suggest(sql, sql.len(), Some(&catalog), true)
            .unwrap()
            .items
            .into_iter()
            .map(|item| item.insert)
            .collect::<Vec<_>>()
    };
    let words = suggestions("SELECT ");
    assert!(words.iter().any(|s| s == "ROWNUM"));
    for word in [
        "JSON_OBJECT",
        "JSON",
        "IDENTITY",
        "LATERAL",
        "OFFSET",
        "VECTOR",
    ] {
        assert!(!words.iter().any(|s| s == word), "{word}");
    }
    let after_table = suggestions("SELECT * FROM pedidos ");
    assert!(
        !after_table
            .iter()
            .any(|s| matches!(s.as_str(), "OFFSET" | "FETCH"))
    );
}

#[test]
fn oracle_packages_sequences_and_dialect_keywords() {
    assert_eq!(
        oracle_options("BEGIN pkg_vendas.|; END;"),
        ["CALCULAR", "\"InserirVenda\""]
    );
    assert_eq!(oracle_options("CALL loja.pkg_vendas.cal|"), ["CALCULAR"]);
    assert_eq!(
        oracle_options("SELECT seq_pedidos.| FROM dual"),
        ["NEXTVAL", "CURRVAL"]
    );
    assert_eq!(
        oracle_options("SELECT loja.seq_pedidos.cu| FROM dual"),
        ["CURRVAL"]
    );
    let words = oracle_options("SELECT |");
    for word in [
        "SYSDATE",
        "SYSTIMESTAMP",
        "VARCHAR2",
        "NUMBER",
        "DBMS_OUTPUT",
        "NVL",
        "LISTAGG",
    ] {
        assert!(words.iter().any(|s| s == word), "{word}");
    }
    for word in ["ILIKE", "LIMIT", "VACUUM", "STRING_AGG", "NOW"] {
        assert!(!words.iter().any(|s| s == word), "{word}");
    }
}

#[test]
fn oracle_accepts_package_then_member_without_losing_focus() {
    let ctx = super::test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    let cat = oracle_catalog();
    let mut step = |events| {
        let input = RawInput {
            events,
            ..Default::default()
        };
        let mut frame = ctx.run_ui(input, |ui| {
            editor.show_with_catalog(ui, Some(&cat));
        });
        frame.textures_delta.clear();
    };
    step(vec![]);
    step(vec![Event::Text("BEGIN pkg_".into())]);
    step(vec![key(Key::Tab, Modifiers::NONE)]);
    step(vec![key(Key::Tab, Modifiers::NONE)]);
    assert_eq!(editor.text, "BEGIN PKG_VENDAS.CALCULAR");
    assert_eq!(editor.engine, database::Engine::Oracle);
    editor.set_engine(database::Engine::PostgreSql);
    assert!(editor.completion.is_none() && editor.highlighted.is_none());
}

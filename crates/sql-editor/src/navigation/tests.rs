use super::*;
use crate::{
    SqlEditor,
    completion_tests::{catalog, oracle_catalog, table},
};
use egui::{Event, Modifiers, PointerButton, RawInput, Shape, text::CCursor, vec2};

fn target<'a>(catalog: &'a Catalog, marked: &str) -> Option<ObjectLink<'a>> {
    let byte = marked.find('|').unwrap();
    let sql = marked.replacen('|', "", 1);
    link_at(catalog, &sql, byte).map(|(_, link)| link)
}

#[test]
fn mssql_navigation_resolves_bracketed_columns_and_exec() {
    let mut cat = catalog();
    cat.engine = Engine::SqlServer;
    cat.schemas[0].name = "dbo".into();
    let mut proc = table("Read]Rows", &[]);
    proc.kind = Kind::Procedure;
    cat.schemas[0].objects.push(proc);
    assert!(
        matches!(target(&cat, "SELECT a.[or|der] FROM [dbo].[tbvideos] a"),
        Some(ObjectLink::Column("dbo", _, c)) if c.name == "order")
    );
    assert!(matches!(target(&cat, "EXEC dbo.[Read]]|Rows]"),
        Some(ObjectLink::Object("dbo", obj)) if obj.name == "Read]Rows"));
    assert!(target(&cat, "SELECT N'|tbvideos'").is_none());
    assert!(
        target(
            &cat,
            "WITH tbvideos AS (SELECT 1 AS id) SELECT * FROM |TBVIDEOS"
        )
        .is_none()
    );
    assert!(
        target(
            &cat,
            "WITH tbvideos AS (SELECT * FROM |TBVIDEOS) SELECT * FROM TBVIDEOS"
        )
        .is_none()
    );
    assert!(target(&cat, "SELECT a.|id FROM [db].[dbo].[tbvideos] a").is_none());
}

#[test]
fn sources_respect_owner_case_quoting_and_query_block() {
    let mut cat = catalog();
    for sql in [
        "select *\n  from |tbvideos a",
        "select 'ação' from TBVIDEO|S a",
        "update |tbvideos set titulo = 'a'",
        "insert into public.|tbvideos(id) values (1)",
        "create table if not exists |tbvideos(id int)",
        "delete from |tbvideos where id = 1",
        "select * from (select * from |tbvideos) a",
        "with tbvideos as (select * from |tbvideos) select * from tbvideos",
        "with tbvideos as (select 1) select * from public.|tbvideos",
        "select public.|tbvideos.id from public.tbvideos",
        "select a.id from |tbvideos a join tbautores b on a.id = b.id",
        "select |a.id from tbvideos a",
    ] {
        assert!(
            matches!(target(&cat, sql), Some(ObjectLink::Object("public", o)) if o.name == "tbvideos"),
            "{sql}"
        );
    }
    for (sql, expected) in [
        (r#"select * from "Loja 1".|tbvideos"#, "tbvideos"),
        (r#"select * from "Loja 1" /* loja */ . "A""|B""#, "A\"B"),
    ] {
        assert!(
            matches!(target(&cat, sql), Some(ObjectLink::Object("Loja 1", o)) if o.name == expected),
            "{sql}"
        );
    }
    assert!(matches!(
        target(&cat, "select * from |public.tbvideos"),
        Some(ObjectLink::Schema("public"))
    ));
    assert!(
        matches!(target(&cat, "select * from tbvideos a join |resumo b on true"), Some(ObjectLink::Object(_, o)) if o.kind == Kind::View)
    );
    assert!(
        matches!(target(&cat, "select a.|id from tbvideos a join tbautores b on true"), Some(ObjectLink::Column(_, o, c)) if o.name == "tbvideos" && c.name == "id")
    );
    cat.default_schema = "outro".into();
    assert!(
        matches!(target(&cat, "select public.tbvideos.|id from public.tbvideos"), Some(ObjectLink::Column("public", _, c)) if c.name == "id")
    );
    assert!(target(&cat, "select * from |tbvideos").is_none());
}

#[test]
fn non_references_and_ambiguous_columns_have_no_link() {
    let cat = catalog();
    for sql in [
        "select * from |desconhecida",
        "select * from outro.|tbvideos",
        "select * from |tb_index",
        r#"select * from "TB|VIDEOS""#,
        "select * from | tbvideos",
        "select * from public|.tbvideos",
        "select * from tbvideos|;",
        "select * from tbvideos |a",
        "select * from tbvideos as |tbautores",
        "select |tbvideos from tbautores",
        "select |id from tbvideos a join tbautores b on true",
        "select 'from |tbvideos'",
        "select $$ from |tbvideos $$",
        "-- from |tbvideos",
        "/* from |tbvideos */",
        "with tbvideos as (select 1) select * from |tbvideos",
        "with tbvideos as (select 1) select * from (select * from |tbvideos) x",
        "with tbvideos as (select 1) select 2 union all select * from |tbvideos",
        "with recursive tbvideos as (select 1 union all select * from |tbvideos) select 1",
        "with tbvideos(id) as materialized (select 1) select |id from tbvideos",
    ] {
        assert!(target(&cat, sql).is_none(), "{sql}");
    }
}

#[test]
fn functions_use_the_raw_name_and_never_guess_an_overload() {
    let mut cat = catalog();
    let mut routine = table("exibir(integer)", &[]);
    routine.kind = Kind::Function;
    routine.routine_name = Some("exibir".into());
    cat.schemas[0].objects.push(routine.clone());
    let sql = "select public.|exibir(1)";
    assert!(
        matches!(target(&cat, sql), Some(ObjectLink::Object("public", o)) if o.name == "exibir(integer)")
    );
    routine.name = "exibir(text)".into();
    cat.schemas[0].objects.push(routine);
    assert!(target(&cat, sql).is_none());
    assert!(
        matches!(target(&cat, "alter index |tb_index rename to idx"), Some(ObjectLink::Object(_, o)) if o.kind == Kind::Index)
    );
}

#[test]
fn oracle_uses_current_schema_and_preserves_quoted_identifiers() {
    let cat = oracle_catalog();
    assert!(matches!(
        target(&cat, "select * from |pedidos"),
        Some(ObjectLink::Object("LOJA", _))
    ));
    assert!(
        matches!(target(&cat, r#"select c."|Nº" from rh."Caixa" c"#), Some(ObjectLink::Column("RH", o, c)) if o.name == "Caixa" && c.name == "Nº")
    );
    assert!(
        matches!(target(&cat, "select loja.|seq_pedidos.nextval from dual"), Some(ObjectLink::Object(_, o)) if o.kind == Kind::Sequence)
    );
    assert!(
        matches!(target(&cat, "begin |pkg_vendas.calcular(); end;"), Some(ObjectLink::Object(_, o)) if o.kind == Kind::Package)
    );
    assert!(target(&cat, "select * from |caixa").is_none());
    assert!(target(&cat, "select q'[from |pedidos]' from dual").is_none());
}

#[test]
fn ctrl_hover_and_click_follow_the_visible_glyphs_after_scrolling() {
    let ctx = crate::test_context();
    let cat = catalog();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    let screen = Rect::from_min_size(Default::default(), vec2(400., 160.));
    let sql = format!(
        "{}select '{}' from tbvideos a",
        "select 1;\n".repeat(15),
        "á".repeat(80)
    );
    let frame = |editor: &mut SqlEditor, events| {
        let mut clicked = false;
        let mut output = ctx.run_ui(
            RawInput {
                screen_rect: Some(screen),
                // Keep the plain click outside egui's double-click interval.
                predicted_dt: 0.2,
                events,
                ..Default::default()
            },
            |ui| {
                clicked |= editor.show_with_catalog(ui, Some(&cat)).is_some();
            },
        );
        output.textures_delta.clear();
        (output, clicked)
    };
    frame(&mut editor, vec![]);
    frame(&mut editor, vec![Event::Paste(sql.clone())]);
    frame(&mut editor, vec![]);
    let (out, _) = frame(&mut editor, vec![]);
    let text = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text().contains("tbvideos") => Some(t),
            _ => None,
        })
        .unwrap();
    let start = sql[..sql.find("tbvideos").unwrap()].chars().count();
    let painted = text.galley.text();
    let local_start = painted[..painted.find("tbvideos").unwrap()].chars().count();
    let at = |i| {
        text.pos
            + text
                .galley
                .pos_from_cursor(CCursor::new(i))
                .center()
                .to_vec2()
    };
    let left = at(local_start);
    let right = at(local_start + "tbvideos".len());
    let pos = right - vec2(1., 0.);
    assert!(screen.contains(left) && screen.contains(right));
    let caret = editor.cursor();
    let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
    let (hover, _) = frame(&mut editor, vec![Event::PointerMoved(pos)]);
    assert_eq!(hover.platform_output.cursor_icon, CursorIcon::Text);
    let (hover, _) = frame(&mut editor, vec![Event::ModifiersChanged(ctrl)]);
    assert_eq!(hover.platform_output.cursor_icon, CursorIcon::PointingHand);
    assert!(hover.shapes.iter().any(
        |s| matches!(&s.shape, Shape::LineSegment { points: [a, b], .. }
        if a.x == left.x && b.x == right.x && a.y > pos.y)
    ));
    let button = |pressed, modifiers| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    assert!(!frame(&mut editor, vec![button(true, ctrl)]).1);
    frame(&mut editor, vec![Event::ModifiersChanged(Modifiers::NONE)]);
    let space_pos = right + vec2(1., 0.);
    assert!(
        frame(
            &mut editor,
            vec![
                button(false, Modifiers::NONE),
                Event::PointerMoved(space_pos)
            ],
        )
        .1
    );
    assert_eq!(editor.cursor(), caret);
    let (space, _) = frame(&mut editor, vec![Event::PointerMoved(space_pos)]);
    assert_eq!(space.platform_output.cursor_icon, CursorIcon::Text);
    assert!(!frame(&mut editor, vec![button(true, ctrl)]).1);
    assert!(
        frame(
            &mut editor,
            vec![
                button(false, ctrl),
                Event::ModifiersChanged(Modifiers::NONE)
            ],
        )
        .1
    );
    assert_eq!(editor.cursor(), caret);
    frame(
        &mut editor,
        vec![
            Event::ModifiersChanged(Modifiers::NONE),
            Event::PointerMoved(pos),
        ],
    );
    assert!(!frame(&mut editor, vec![button(true, Modifiers::NONE)]).1);
    assert!(
        !frame(
            &mut editor,
            vec![
                button(false, Modifiers::NONE),
                Event::ModifiersChanged(ctrl),
            ],
        )
        .1
    );
    assert!(editor.selection.is_empty());
    assert_eq!(editor.selection.primary.index.0, start + "tbvideos".len());
    assert_eq!(editor.text, sql);
}

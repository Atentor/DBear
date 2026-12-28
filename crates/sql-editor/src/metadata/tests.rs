use super::*;
use crate::{
    ObjectLink,
    completion_tests::{catalog, oracle_catalog},
    test_context,
};
use egui::{
    Context, Event, Key, Modifiers, PointerButton, RawInput, Rect, Shape, text::CCursor, vec2,
};

fn frame<'a>(
    ctx: &Context,
    editor: &mut SqlEditor,
    catalog: &'a Catalog,
    events: Vec<Event>,
) -> (Vec<egui::epaint::ClippedShape>, Option<ObjectLink<'a>>) {
    let mut link = None;
    let mut output = ctx.run_ui(
        RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(960., 240.))),
            ..Default::default()
        },
        |ui| {
            link = editor
                .show_with_catalog(ui, Some(catalog))
                .or_else(|| link.take());
        },
    );
    output.textures_delta.clear();
    (std::mem::take(&mut output.shapes), link)
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        modifiers,
        pressed: true,
        repeat: false,
    }
}

#[test]
fn completion_requests_names_then_only_its_relation_and_resumes_once() {
    let ctx = test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    let mut cat = Catalog {
        partial: Some(Default::default()),
        ..Default::default()
    };
    frame(&ctx, &mut editor, &cat, vec![]);
    assert_eq!(editor.take_catalog_request(), None);
    frame(&ctx, &mut editor, &cat, vec![Event::Text("sel".into())]);
    assert_eq!(editor.take_catalog_request(), None);
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![Event::Text("ect * from tbvideos t where t.".into())],
    );
    assert_eq!(editor.take_catalog_request(), Some(CatalogRequest::Objects));
    assert_eq!(editor.take_catalog_request(), None);
    cat = catalog();
    cat.partial = Some([CatalogScope::Names].into());
    let columns = std::mem::take(&mut cat.schemas[0].objects[0].columns);
    editor.catalog_updated();
    frame(&ctx, &mut editor, &cat, vec![]);
    assert_eq!(
        editor.take_catalog_request(),
        Some(CatalogRequest::Columns {
            schema: Some("public".into()),
            name: "tbvideos".into(),
        })
    );
    editor.catalog_updated();
    frame(&ctx, &mut editor, &cat, vec![]);
    assert_eq!(editor.take_catalog_request(), None);
    cat.schemas[0].objects[0].columns = columns;
    cat.partial.as_mut().unwrap().insert(CatalogScope::Object(
        "public".into(),
        ObjectKind::Table,
        1,
        "tbvideos".into(),
    ));
    editor.catalog_updated();
    frame(&ctx, &mut editor, &cat, vec![]);
    assert_eq!(editor.completion.as_ref().unwrap().items[0].insert, "id");
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert_eq!(editor.text, "select * from tbvideos t where t.id");
    assert_eq!(editor.take_catalog_request(), None);
}

#[test]
fn oracle_legacy_package_request_is_cancelled_on_escape() {
    let ctx = test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    let mut cat = oracle_catalog();
    cat.oracle_legacy = true;
    cat.partial = Some([CatalogScope::Names].into());
    frame(&ctx, &mut editor, &cat, vec![]);
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![Event::Paste("BEGIN PKG_VENDAS.".into())],
    );
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![key(Key::Space, Modifiers::CTRL)],
    );
    assert_eq!(
        editor.take_catalog_request(),
        Some(CatalogRequest::Columns {
            schema: Some("LOJA".into()),
            name: "PKG_VENDAS".into(),
        })
    );
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![key(Key::Escape, Modifiers::NONE)],
    );
    cat.partial = None;
    editor.catalog_updated();
    frame(&ctx, &mut editor, &cat, vec![]);
    assert!(editor.completion.is_none());
}

#[test]
fn ctrl_click_waits_for_the_column_before_following_the_link() {
    let ctx = test_context();
    let mut editor = SqlEditor::new("select t.titulo from tbvideos t");
    editor.request_focus();
    let mut cat = catalog();
    cat.partial = Some([CatalogScope::Names].into());
    let columns = std::mem::take(&mut cat.schemas[0].objects[0].columns);
    let (shapes, _) = frame(&ctx, &mut editor, &cat, vec![]);
    let pos = shapes
        .iter()
        .find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == editor.text => Some(
                t.pos
                    + t.galley
                        .pos_from_cursor(CCursor::new(11))
                        .center()
                        .to_vec2(),
            ),
            _ => None,
        })
        .unwrap();
    let modifiers = Modifiers::CTRL | Modifiers::COMMAND;
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![Event::PointerMoved(pos), Event::ModifiersChanged(modifiers)],
    );
    assert_eq!(editor.take_catalog_request(), None);
    for pressed in [true, false] {
        let (_, link) = frame(
            &ctx,
            &mut editor,
            &cat,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            }],
        );
        assert!(link.is_none());
    }
    assert_eq!(
        editor.take_catalog_request(),
        Some(CatalogRequest::Columns {
            schema: Some("public".into()),
            name: "tbvideos".into(),
        })
    );
    cat.schemas[0].objects[0].columns = columns;
    cat.partial = None;
    editor.catalog_updated();
    let (_, link) = frame(
        &ctx,
        &mut editor,
        &cat,
        vec![Event::ModifiersChanged(Modifiers::NONE)],
    );
    assert!(matches!(link, Some(ObjectLink::Column("public", _, col)) if col.name == "titulo"));
    assert!(frame(&ctx, &mut editor, &cat, vec![]).1.is_none());
}

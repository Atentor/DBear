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

fn ctrl_click<'a>(
    ctx: &Context,
    editor: &mut SqlEditor,
    catalog: &'a Catalog,
    identifier: &str,
) -> Option<ObjectLink<'a>> {
    let at = editor.text.find(identifier).unwrap();
    let column = editor.text[..at].chars().count() + 1;
    let (shapes, _) = frame(ctx, editor, catalog, vec![]);
    let pos = shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            Shape::Text(t) if t.galley.text() == editor.text => Some(
                t.pos
                    + t.galley
                        .pos_from_cursor(CCursor::new(column))
                        .center()
                        .to_vec2(),
            ),
            _ => None,
        })
        .unwrap();
    let modifiers = Modifiers::CTRL | Modifiers::COMMAND;
    frame(ctx, editor, catalog, vec![Event::PointerMoved(pos)]);
    frame(
        ctx,
        editor,
        catalog,
        vec![Event::ModifiersChanged(modifiers)],
    );
    assert_eq!(editor.take_catalog_request(), None);
    let button = |pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers,
    };
    assert!(frame(ctx, editor, catalog, vec![button(true)]).1.is_none());
    frame(ctx, editor, catalog, vec![button(false)]).1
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
    assert!(ctrl_click(&ctx, &mut editor, &cat, "titulo").is_none());
    assert_eq!(
        editor.take_catalog_request(),
        Some(CatalogRequest::Navigate(CatalogScope::Object(
            "public".into(),
            ObjectKind::Table,
            1,
            "tbvideos".into(),
        )))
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

#[test]
fn ctrl_click_opens_a_cached_table_without_waiting_for_all_catalog_names() {
    let ctx = test_context();
    let mut editor = SqlEditor::new("select * from tbvideos");
    editor.request_focus();
    let mut cat = catalog();
    cat.partial = Some(
        [CatalogScope::Object(
            "public".into(),
            ObjectKind::Table,
            1,
            "tbvideos".into(),
        )]
        .into(),
    );
    let link = ctrl_click(&ctx, &mut editor, &cat, "tbvideos");
    assert!(matches!(link, Some(ObjectLink::Object("public", obj)) if obj.name == "tbvideos"));
    assert_eq!(editor.take_catalog_request(), None);
}

#[test]
fn ctrl_click_checks_partial_routine_names_for_overloads() {
    let ctx = test_context();
    let mut editor = SqlEditor::new("select testar(1)");
    editor.request_focus();
    let mut cat = catalog();
    let mut routine = crate::completion_tests::table("testar(integer)", &[]);
    routine.kind = ObjectKind::Function;
    routine.routine_name = Some("testar".into());
    cat.schemas[0].objects.push(routine.clone());
    cat.partial = Some(Default::default());
    assert!(ctrl_click(&ctx, &mut editor, &cat, "testar").is_none());
    let scope = CatalogScope::Lookup {
        schema: Some("public".into()),
        name: "testar".into(),
    };
    assert_eq!(
        editor.take_catalog_request(),
        Some(CatalogRequest::Navigate(scope.clone()))
    );
    routine.name = "testar(text)".into();
    cat.schemas[0].objects.push(routine);
    cat.partial.as_mut().unwrap().insert(scope);
    editor.catalog_updated();
    assert!(frame(&ctx, &mut editor, &cat, vec![]).1.is_none());
    assert_eq!(editor.take_catalog_request(), None);
}

#[test]
fn ctrl_click_requests_only_its_object_then_its_inspector_details() {
    let ctx = test_context();
    let mut editor = SqlEditor::new("select * from public.tbvideos");
    editor.request_focus();
    let mut cat = catalog();
    let object = cat.schemas[0].objects.remove(0);
    cat.partial = Some(Default::default());
    assert!(ctrl_click(&ctx, &mut editor, &cat, "tbvideos").is_none());
    let lookup = CatalogScope::Lookup {
        schema: Some("public".into()),
        name: "tbvideos".into(),
    };
    assert_eq!(
        editor.take_catalog_request(),
        Some(CatalogRequest::Navigate(lookup.clone()))
    );

    cat.schemas[0].objects.push(object);
    cat.partial.as_mut().unwrap().insert(lookup);
    editor.catalog_updated();
    assert!(frame(&ctx, &mut editor, &cat, vec![]).1.is_none());
    let details = CatalogScope::Object("public".into(), ObjectKind::Table, 1, "tbvideos".into());
    assert_eq!(
        editor.take_catalog_request(),
        Some(CatalogRequest::Navigate(details.clone()))
    );

    cat.partial.as_mut().unwrap().insert(details);
    editor.catalog_updated();
    let (_, link) = frame(&ctx, &mut editor, &cat, vec![]);
    assert!(matches!(link, Some(ObjectLink::Object("public", obj)) if obj.name == "tbvideos"));
    assert!(frame(&ctx, &mut editor, &cat, vec![]).1.is_none());
}

#[test]
fn failed_or_abandoned_navigation_cannot_open_a_later_catalog_answer() {
    for abandon in ["failed", "tab", "caret", "edit"] {
        let ctx = test_context();
        let mut editor = SqlEditor::new("select * from public.tbvideos");
        editor.request_focus();
        let complete = catalog();
        let cat = Catalog {
            partial: Some(Default::default()),
            ..Default::default()
        };
        assert!(ctrl_click(&ctx, &mut editor, &cat, "tbvideos").is_none());
        let Some(CatalogRequest::Navigate(scope)) = editor.take_catalog_request() else {
            panic!("lookup request")
        };
        let events = match abandon {
            "failed" => {
                editor.catalog_request_failed(&scope);
                vec![]
            }
            "tab" => {
                editor.deactivate_view();
                editor.request_focus();
                vec![]
            }
            "caret" => vec![key(Key::ArrowRight, Modifiers::NONE)],
            "edit" => vec![Event::Paste("-- alteração\n".into())],
            _ => unreachable!(),
        };
        editor.catalog_updated();
        assert!(
            frame(&ctx, &mut editor, &complete, events).1.is_none(),
            "{abandon}"
        );
        assert!(
            frame(&ctx, &mut editor, &complete, vec![]).1.is_none(),
            "{abandon}"
        );
    }
}

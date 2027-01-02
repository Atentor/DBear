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
fn completion_follows_connection_until_objects_arrive() {
    let ctx = test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    let draw = |editor: &mut SqlEditor, cat: Option<&Catalog>, events: Vec<Event>| {
        let output = ctx.run_ui(
            RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                editor.show_with_catalog(ui, cat);
            },
        );
        let labels = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>();
        output.drop_without_applying_deltas();
        labels
    };
    draw(&mut editor, None, vec![]);
    draw(&mut editor, None, vec![Event::Text("sel".into())]);
    assert!(!editor.demand.completing());
    draw(&mut editor, None, vec![Event::Text("ect * from t".into())]);
    let offline = |editor: &mut SqlEditor| {
        draw(editor, None, vec![])
            .into_iter()
            .find(|s| s.starts_with("Desconectado."))
            .unwrap()
    };
    assert_eq!(
        offline(&mut editor),
        "Desconectado. Pressione F5 para reconectar."
    );
    let mut keys = shortcuts::Bindings::default();
    keys.set(shortcuts::Action::Refresh, vec!["Ctrl+F5".parse().unwrap()]);
    shortcuts::install(&ctx, keys.clone());
    assert_eq!(
        offline(&mut editor),
        "Desconectado. Pressione Ctrl+F5 para reconectar."
    );
    keys.set(
        shortcuts::Action::ExecuteScript,
        vec!["Ctrl+F5".parse().unwrap()],
    );
    shortcuts::install(&ctx, keys.clone());
    assert_eq!(
        offline(&mut editor),
        "Desconectado. Clique em Atualizar para reconectar."
    );
    keys.set(shortcuts::Action::Refresh, vec![]);
    shortcuts::install(&ctx, keys);
    assert_eq!(
        offline(&mut editor),
        "Desconectado. Clique em Atualizar para reconectar."
    );
    editor.connecting = true;
    assert!(draw(&mut editor, None, vec![]).contains(&"Conectando…".to_owned()));
    assert_eq!(editor.take_catalog_request(), None);
    editor.connecting = false;
    let partial = Catalog {
        partial: Some(Default::default()),
        ..Default::default()
    };
    assert!(draw(&mut editor, Some(&partial), vec![]).contains(&"Carregando catálogo…".to_owned()));
    assert_eq!(editor.take_catalog_request(), Some(CatalogRequest::Objects));
    editor.catalog_updated();
    draw(&mut editor, Some(&catalog()), vec![]);
    assert!(!editor.demand.completing());
    assert!(
        editor.completion.as_ref().unwrap().items[0]
            .insert
            .starts_with("tbvideos")
    );
}

#[test]
fn manual_completion_offline_can_be_cancelled_before_connection() {
    let ctx = test_context();
    let mut editor = SqlEditor::new("select * from t a");
    editor.restore_selection(["select * from t".len(); 2]);
    editor.request_focus();
    for events in [vec![], vec![key(Key::Space, Modifiers::CTRL)], vec![]] {
        ctx.run_ui(
            RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                editor.show(ui);
            },
        )
        .drop_without_applying_deltas();
    }
    assert_eq!(editor.demand.before_connection, Some(true));
    ctx.run_ui(
        RawInput {
            events: vec![key(Key::Escape, Modifiers::NONE)],
            ..Default::default()
        },
        |ui| editor.show(ui),
    )
    .drop_without_applying_deltas();
    frame(&ctx, &mut editor, &catalog(), vec![]);
    assert!(!editor.demand.completing() && editor.completion.is_none());
}

#[test]
fn editing_from_before_alias_shows_loading_then_preserves_alias() {
    let ctx = test_context();
    let mut editor = SqlEditor::default();
    let prefix = "select count(a.*), b.nome from logs a join users b on a.id = b.id\nwhere a.ativo = true and a.validade >= now()\ngroup by 2\n\nselect *\nfrom ";
    let suffix = " a\nwhere a.id = 1;";
    editor.text = format!("{prefix}{suffix}").into();
    editor.restore_selection([prefix.len(); 2]);
    editor.request_focus();
    let mut cat = Catalog {
        partial: Some(Default::default()),
        ..Default::default()
    };
    frame(&ctx, &mut editor, &cat, vec![]);
    frame(&ctx, &mut editor, &cat, vec![Event::Text("t".into())]);
    assert_eq!(editor.take_catalog_request(), Some(CatalogRequest::Objects));
    let loading = |editor: &mut SqlEditor, cat: &Catalog| {
        frame(&ctx, editor, cat, vec![]).0.iter().any(
            |s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Carregando catálogo…"),
        )
    };
    assert!(loading(&mut editor, &cat));
    cat = catalog();
    editor.catalog_replaced();
    assert!(!loading(&mut editor, &cat));
    assert_eq!(
        editor.completion.as_ref().unwrap().items[0].insert,
        "tbvideos"
    );
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![key(Key::Tab, Modifiers::NONE)],
    );
    assert_eq!(editor.text, format!("{prefix}tbvideos{suffix}"));
}

#[test]
fn pending_completion_reports_failure_and_escape_prevents_late_popup() {
    let ctx = test_context();
    let mut editor = SqlEditor::default();
    editor.request_focus();
    let cat = Catalog {
        partial: Some(Default::default()),
        ..Default::default()
    };
    frame(&ctx, &mut editor, &cat, vec![]);
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![Event::Text("select * from t".into())],
    );
    assert_eq!(editor.take_catalog_request(), Some(CatalogRequest::Objects));
    editor.catalog_failed = true;
    let shapes = frame(&ctx, &mut editor, &cat, vec![]).0;
    assert!(shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
        if t.galley.text().starts_with("Catálogo indisponível"))));
    frame(
        &ctx,
        &mut editor,
        &cat,
        vec![key(Key::Escape, Modifiers::NONE)],
    );
    editor.catalog_failed = false;
    editor.catalog_updated();
    frame(&ctx, &mut editor, &catalog(), vec![]);
    assert!(!editor.demand.completing() && editor.completion.is_none());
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

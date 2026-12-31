use super::*;
use egui::{Modifiers, RawInput, Rect, Shape};
use settings::Settings;

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        pressed: true,
        repeat: false,
        physical_key: None,
    }
}

fn render(app: &mut App, events: Vec<Event>) -> egui::FullOutput {
    let ctx = app.ctx.clone();
    let mut input = RawInput {
        screen_rect: Some(Rect::from_min_size(Default::default(), vec2(800., 550.))),
        events,
        ..Default::default()
    };
    app.raw_input_hook(&ctx, &mut input);
    ctx.run_ui(input, |ui| {
        app.run_logic(&ctx);
        app.draw_ui(ui);
    })
}

fn frame(app: &mut App, events: Vec<Event>) {
    render(app, events).drop_without_applying_deltas();
}

fn click(app: &mut App, label: &str) {
    frame(app, vec![]);
    let output = render(app, vec![]);
    let mut visible = Vec::new();
    let mut pos = None;
    for shape in &output.shapes {
        if let Shape::Text(t) = &shape.shape {
            let center = t.pos + t.galley.size() * 0.5;
            if shape.clip_rect.contains(center) {
                visible.push(t.galley.text());
                if t.galley.text() == label {
                    pos = Some(center);
                }
            }
        }
    }
    let pos = pos.unwrap_or_else(|| panic!("missing {label:?} in {visible:?}"));
    output.drop_without_applying_deltas();
    let mut events = vec![Event::PointerMoved(pos)];
    events.extend([true, false].map(|pressed| Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    }));
    frame(app, events);
}

#[test]
fn preferences_record_cancel_then_save_and_reload_with_real_key_events() {
    static SAVED: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(vec![]);
    let ctx = Context::default();
    let mut app = App::new(&ctx, Ok(Settings::default()));
    app.new_tab(None, "select 1".into(), None);
    app.settings_writer = Some(|settings| {
        *SAVED.lock().unwrap() = serde_json::to_vec(settings)?;
        Ok(())
    });
    for save in [false, true] {
        click(&mut app, "Preferências");
        click(&mut app, "Atalhos");
        assert!(matches!(app.dialog, Some(Dialog::Keymap(_))));
        click(&mut app, "Nova consulta");
        click(&mut app, "Alterar");
        frame(
            &mut app,
            vec![key(Key::A, Modifiers::NONE), Event::Text("a".into())],
        );
        frame(&mut app, vec![key(Key::Escape, Modifiers::NONE)]);
        click(&mut app, "Alterar");
        frame(&mut app, vec![key(Key::F8, Modifiers::CTRL)]);
        click(&mut app, "Aplicar");
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tab().unwrap().editor.text, "select 1");
        assert_eq!(bindings(&ctx).hint(Action::NewQuery), "Ctrl+N");
        click(&mut app, if save { "Salvar" } else { "Cancelar" });
        assert!(app.dialog.is_none());
        if !save {
            assert!(SAVED.lock().unwrap().is_empty());
            assert_eq!(bindings(&ctx).hint(Action::NewQuery), "Ctrl+N");
        }
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while app.writing_preferences() {
        app.poll_preferences();
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let mut reopened = App::new(
        &Context::default(),
        Ok(serde_json::from_slice(&SAVED.lock().unwrap()).unwrap()),
    );
    assert_eq!(bindings(&reopened.ctx).hint(Action::NewQuery), "Ctrl+F8");
    frame(&mut reopened, vec![key(Key::N, Modifiers::CTRL)]);
    assert!(reopened.tabs.is_empty());
    frame(&mut reopened, vec![key(Key::F8, Modifiers::CTRL)]);
    assert_eq!(reopened.tabs.len(), 1);
}

#[test]
fn changing_profiles_and_transferring_a_binding_are_reversible() {
    let ctx = Context::default();
    let mut app = App::new(&ctx, Ok(Settings::default()));
    app.new_tab(None, String::new(), None);
    frame(
        &mut app,
        vec![key(Key::K, Modifiers::CTRL | Modifiers::ALT)],
    );
    click(&mut app, "Usar perfil");
    click(&mut app, "pgAdmin 4");
    click(&mut app, "Aplicar");
    let Some(Dialog::Keymap(draft)) = &app.dialog else {
        panic!()
    };
    assert_eq!(draft.keys.hint(Action::ExecuteSelectionOrScript), "F5");
    click(&mut app, "Nova consulta");
    click(&mut app, "Adicionar atalho");
    frame(&mut app, vec![key(Key::S, Modifiers::CTRL)]);
    click(&mut app, "Transferir e aplicar");
    let Some(Dialog::Keymap(draft)) = &app.dialog else {
        panic!()
    };
    assert!(draft.keys.keys(Action::Save).is_empty());
    assert!(!app.writing_preferences());
    click(&mut app, "Restaurar padrão");
    click(&mut app, "Aplicar");
    let Some(Dialog::Keymap(draft)) = &app.dialog else {
        panic!()
    };
    assert_eq!(draft.keys, Bindings::default());
    click(&mut app, "Cancelar");
    assert_eq!(*bindings(&ctx), Bindings::default());
}

#[test]
fn plsql_profile_import_export_keeps_only_shortcuts_and_reports_transfers() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("test.ini");
    let exported = tmp.path().join("dbear.json");
    std::fs::write(&file, "[Oracle]\nUser=SecretName\n[KeyConfig]\nFile / New / SQL Window=113\nSession / Execute=16397\nSQL Window: Execute current statement=16503\nEdit / Next Tab Page=16456\nFile / Exit=32883\n").unwrap();
    let preview = read_profile(&file, Bindings::factory()).unwrap();
    assert_eq!(preview.recognized, 4);
    assert_eq!(preview.transfers.len(), 2);
    assert_eq!(preview.skipped.len(), 1);
    assert_eq!(preview.keys.hint(Action::GridEdit), "F2");
    assert_eq!(preview.keys.hint(Action::ExplorerRename), "F2");
    assert_eq!(preview.keys.hint(Action::Execute), "Ctrl+Enter / Ctrl+F8");
    save_profile(&exported, &preview.keys).unwrap();
    assert!(
        !std::fs::read_to_string(&exported)
            .unwrap()
            .contains("SecretName")
    );
    assert_eq!(
        read_profile(&exported, Bindings::factory()).unwrap().keys,
        preview.keys
    );
}

#[test]
fn selection_and_script_shortcuts_retain_the_production_review() {
    let source = "select 1; select 2;";
    for (selected, expected, all) in [([0, 8], "select 1", false), ([3, 3], source, true)] {
        let ctx = Context::default();
        let mut app = App::new(
            &ctx,
            Ok(Settings {
                profiles: vec![database::Profile {
                    production: true,
                    ..Default::default()
                }],
                shortcuts: Preview::preset("pgAdmin 4").keys.to_map(true),
                ..Default::default()
            }),
        );
        app.new_tab(None, source.into(), Some(0));
        app.tab_mut().unwrap().editor.restore_selection(selected);
        frame(&mut app, vec![]);
        frame(&mut app, vec![key(Key::F5, Modifiers::NONE)]);
        assert!(
            matches!(&app.dialog, Some(Dialog::ConfirmWrite{sql,script,connection:0,..})
            if sql == expected && *script == all)
        );
        frame(&mut app, vec![key(Key::N, Modifiers::CTRL)]);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tab().unwrap().editor.text, source);
    }
}

#[test]
fn imported_transaction_keys_confirm_the_originating_connection() {
    use crate::model::{Transaction, TxRequest};
    let ctx = Context::default();
    let mut app = App::new(
        &ctx,
        Ok(Settings {
            profiles: vec![database::Profile::default(), database::Profile::default()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting =
        Some(crate::provider::Session::with_catalog(Default::default()));
    app.poll();
    app.connections[0]
        .live
        .as_mut()
        .unwrap()
        .activity
        .transaction = Transaction::Open;
    app.new_tab(None, String::new(), Some(0));
    app.selected = Some(1);
    let preview = profile::read(
        b"[KeyConfig]\nSession / Commit=121\nSession / Rollback=8313",
        Bindings::factory(),
    )
    .unwrap();
    shortcuts::install(&ctx, preview.keys);
    for (modifiers, expected) in [
        (Modifiers::NONE, TxRequest::Commit),
        (Modifiers::SHIFT, TxRequest::Rollback),
    ] {
        frame(&mut app, vec![]);
        frame(&mut app, vec![key(Key::F10, modifiers)]);
        assert!(matches!(app.dialog.take(),Some(Dialog::ConfirmTransaction(0,r)) if r==expected));
    }
}

#[test]
fn imported_f2_respects_the_grid_and_history_stays_in_its_tab() {
    use crate::model::Output;
    let ctx = Context::default();
    let mut app = App::new(&ctx, Ok(Settings::default()));
    app.new_tab(None, "select 42".into(), None);
    app.tab_mut().unwrap().output = Output::Finished(database::QueryResult {
        sets: vec![database::ResultSet {
            columns: vec!["resposta".into()],
            rows: vec![vec![Some("teste-de-foco".into())]],
            ..Default::default()
        }],
        ..Default::default()
    });
    let imported = profile::read(
        b"[KeyConfig]\nFile / New / SQL Window=113\nEdit / Recall Statement=16453",
        Bindings::factory(),
    )
    .unwrap();
    shortcuts::install(&ctx, imported.keys);
    click(&mut app, "teste-de-foco");
    assert!(app.tab().unwrap().grid.has_focus(&ctx));
    frame(&mut app, vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(app.tabs.len(), 1);
    // F2 on a read-only cell opens the viewer, which owns all keys.
    frame(&mut app, vec![]);
    assert!(ctx.memory(|m| m.top_modal_layer().is_some()));
    frame(&mut app, vec![key(Key::Escape, Modifiers::NONE)]);
    frame(&mut app, vec![]);
    app.tab_mut().unwrap().editor.request_focus();
    frame(&mut app, vec![]);
    assert!(app.tab().unwrap().editor.has_focus(&ctx));
    frame(&mut app, vec![key(Key::E, Modifiers::CTRL)]);
    let history = render(&mut app, vec![]);
    assert!(history.shapes.iter().any(
        |s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == "Histórico desta conexão")
    ));
    history.drop_without_applying_deltas();
    frame(&mut app, vec![key(Key::Escape, Modifiers::NONE)]);
    frame(&mut app, vec![key(Key::F2, Modifiers::NONE)]);
    assert_eq!(app.tabs.len(), 2);
}

#[test]
fn profile_search_includes_unaccented_commands_and_current_bindings() {
    let ctx = Context::default();
    let mut app = App::new(&ctx, Ok(Settings::default()));
    app.open_shortcuts();
    for (term, action) in [
        ("proxima ocorrencia", Action::FindNext),
        ("Ctrl + Shift + [", Action::JumpPair),
    ] {
        let Some(Dialog::Keymap(draft)) = &mut app.dialog else {
            panic!()
        };
        draft.query = term.into();
        click(&mut app, action.label());
        assert!(
            matches!(&app.dialog,Some(Dialog::Keymap(d)) if matches!(&d.page,Page::Edit(e) if e.command==action))
        );
        click(&mut app, "Voltar");
    }
}

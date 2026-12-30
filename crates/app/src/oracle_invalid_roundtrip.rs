use super::*;
use database::{Command, Engine, TlsMode};
use std::time::Duration;

fn visible_text(app: &mut App) -> Vec<(String, egui::Pos2)> {
    app.poll();
    let mut output = app.ctx.clone().run_ui(
        RawInput {
            screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1366., 768.))),
            ..Default::default()
        },
        |ui| app.shell(ui),
    );
    output.textures_delta.clear();
    output
        .shapes
        .iter()
        .filter_map(|s| {
            let Shape::Text(t) = &s.shape else {
                return None;
            };
            let rect = t.galley.rect.translate(t.pos.to_vec2());
            s.clip_rect
                .contains_rect(rect)
                .then(|| (t.galley.text().to_owned(), rect.center()))
        })
        .collect()
}

fn wait_for<T>(
    app: &mut App,
    description: &str,
    check: impl Fn(&[(String, egui::Pos2)]) -> Option<T>,
) -> T {
    let start = Instant::now();
    loop {
        let labels = visible_text(app);
        if let Some(result) = check(&labels) {
            return result;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{description}: {labels:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn locate(app: &mut App, label: &str) -> egui::Pos2 {
    wait_for(app, label, |labels| {
        labels
            .iter()
            .find(|(text, _)| text == label)
            .map(|(_, pos)| *pos)
    })
}

fn check_row(app: &mut App, object: &str, status: &str) {
    wait_for(app, object, |labels| {
        let (_, pos) = labels.iter().find(|(text, _)| text == object)?;
        labels
            .iter()
            .any(|(text, other)| text == status && (pos.y - other.y).abs() < 2.)
            .then_some(())
    });
}

#[test]
#[ignore = "Oracle de teste em loopback com ORACLE_*"]
fn oracle_invalid_objects_desktop_roundtrip() {
    let var = |key| std::env::var(key).unwrap();
    assert_eq!(var("ORACLE_HOST"), "127.0.0.1");
    assert_eq!(var("ORACLE_USER"), "DBEAR");
    let client = std::env::var("DBEAR_TEST_OCI").ok();
    let profile = Profile {
        engine: Engine::Oracle,
        name: "Homologação".into(),
        host: var("ORACLE_HOST"),
        port: var("ORACLE_PORT").parse().unwrap(),
        user: var("ORACLE_USER"),
        database: var("ORACLE_SERVICE"),
        oracle_legacy: client.is_some(),
        oracle_client_dir: client.unwrap_or_default(),
        tls: TlsMode::Disable,
        ..Default::default()
    };
    let setup = Session::connect(profile.clone(), var("ORACLE_PASSWORD"), || {});
    let response = || {
        let start = Instant::now();
        loop {
            if let Some(event) = setup.try_recv() {
                return event;
            }
            assert!(start.elapsed() < Duration::from_secs(30));
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    assert!(matches!(response(), database::Event::Connected(_)));
    let pid = std::process::id();
    let name = format!("DBEAR_INVALID_UI_{pid}");
    let fixable = format!("DBEAR_FIXABLE_UI_{pid}");
    let dependency = format!("DBEAR_DEP_UI_{pid}");
    let execute = |sql| {
        setup.send(Command::Execute(sql)).unwrap();
        response()
    };
    for sql in [
        format!(
            "CREATE PROCEDURE {name} IS\n  subtotal NUMBER;\nBEGIN\n  subtotal := LENGTH('café') + DBEAR_UNDECLARED_CALL() * 2;\nEND;"
        ),
        format!("CREATE PROCEDURE {fixable} IS\nBEGIN\n  {dependency};\nEND;"),
    ] {
        let created = execute(sql);
        assert!(
            matches!(
                created,
                database::Event::Finished(_) | database::Event::Error(_)
            ),
            "{created:?}"
        );
    }

    let ctx = egui::Context::default();
    let mut app = App::new(
        &ctx,
        Ok(settings::Settings {
            profiles: vec![profile.clone()],
            ..Default::default()
        }),
    );
    app.connections[0].connecting = Some(Session::connect(profile, var("ORACLE_PASSWORD"), || {}));
    app.selected = Some(0);
    let click = |app: &mut App, pos| {
        let mut events = vec![Event::PointerMoved(pos)];
        events.extend([true, false].map(|pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
            pressed,
        }));
        frame(app, events);
    };
    let start = Instant::now();
    while app.connections[0].live.is_none() {
        app.poll();
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(10));
    }
    let button = locate(&mut app, &char::from(theme::Icon::FileWarning).to_string());
    click(&mut app, button);
    assert!(app.tab().unwrap().invalid_objects.is_some());
    locate(&mut app, &fixable);
    assert!(matches!(
        execute(format!("CREATE PROCEDURE {dependency} IS BEGIN NULL; END;")),
        database::Event::Finished(_)
    ));
    let compile = locate(&mut app, "Recompilar todos");
    click(&mut app, compile);
    check_row(&mut app, &fixable, "Válido");
    check_row(&mut app, &name, "Com erro");
    wait_for(&mut app, "Resultado final da recompilação", |labels| {
        labels
            .iter()
            .any(|(text, _)| text.starts_with("Válidos "))
            .then_some(())
    });
    let row = locate(&mut app, &name);
    frame(&mut app, vec![Event::PointerMoved(row)]);
    click(&mut app, row);
    click(&mut app, row);
    let start = Instant::now();
    while !app.tab().is_some_and(|tab| tab.oracle_editor.is_some()) {
        app.poll();
        if start.elapsed() >= Duration::from_secs(10) {
            let mut output = ctx.run_ui(RawInput::default(), |ui| app.shell(ui));
            output.textures_delta.clear();
            let labels = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text().chars().count() > 1 => Some(t.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            panic!("O duplo clique em {row:?} não abriu o editor: {labels:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    frame(&mut app, vec![]);
    let tab = app.tab().unwrap();
    assert_eq!(tab.connection, Some(0));
    assert!(tab.name.contains(&name));
    let (line, column) = tab.editor.cursor();
    let text = tab.editor.text.lines().nth(line - 1).unwrap();
    assert_eq!(
        text.chars().skip(column - 1).collect::<String>(),
        "DBEAR_UNDECLARED_CALL() * 2;"
    );
    assert!(tab.editor.current_sql().contains("CREATE"));
    let script_id = tab.id;
    app.open_invalid_objects(0);
    let message = wait_for(&mut app, "Mensagem de compilação da procedure", |labels| {
        labels.iter().find_map(|(label, pos)| {
            (label.contains(&name) && label.contains("PLS-00201")).then_some(*pos)
        })
    });
    frame(&mut app, vec![Event::PointerMoved(message)]);
    click(&mut app, message);
    click(&mut app, message);
    let expected_position = format!("Linha {line}, coluna {column}");
    wait_for(&mut app, "Diagnóstico no editor de script", |labels| {
        let has_error = labels.iter().any(|(label, _)| {
            label.contains("PLS-00201") && label.contains("DBEAR_UNDECLARED_CALL")
        });
        let has_position = labels.iter().any(|(label, _)| label == &expected_position);
        (has_error && has_position).then_some(())
    });
    assert_eq!(app.active, Some(script_id));
    let editor = &mut app.tab_mut().unwrap().editor;
    assert_eq!(editor.cursor(), (line, column));
    editor.text = editor
        .text
        .replace("DBEAR_UNDECLARED_CALL", "DBEAR_MISSING_B")
        .into();
    frame(&mut app, vec![]);
    let compile = locate(&mut app, "Recompilar");
    click(&mut app, compile);
    locate(&mut app, "Inválido · Recompilado com erros");
    wait_for(&mut app, "Diagnóstico da nova definição", |labels| {
        labels
            .iter()
            .any(|(label, _)| label.contains("PLS-00201") && label.contains("DBEAR_MISSING_B"))
            .then_some(())
    });
    let editor = &mut app.tab_mut().unwrap().editor;
    assert_eq!(editor.cursor(), (line, column));
    editor.text = editor.text.replace("DBEAR_MISSING_B()", "3").into();
    // With part of the text selected, Ctrl+Enter must still submit the whole object.
    editor.restore_selection([0, 6]);
    frame(&mut app, vec![]);
    let modifiers = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Default::default(), vec2(1366., 768.))),
        events: vec![
            Event::ModifiersChanged(modifiers),
            Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            },
        ],
        ..Default::default()
    };
    ctx.run_ui(input, |ui| {
        eframe::App::logic(&mut app, ui.ctx(), &mut eframe::Frame::_new_kittest());
        app.shell(ui);
    })
    .drop_without_applying_deltas();
    locate(&mut app, "Válido · Recompilado");
    assert!(!app.tab().unwrap().dirty());
    assert_eq!(app.active, Some(script_id));
    setup
        .send(Command::Execute(format!(
            "SELECT status FROM user_objects WHERE object_name='{name}'"
        )))
        .unwrap();
    let database::Event::Finished(result) = response() else {
        panic!("Consulta ao dicionário falhou")
    };
    assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("VALID"));
    let button = locate(&mut app, &char::from(theme::Icon::FileWarning).to_string());
    click(&mut app, button);
    check_row(&mut app, &fixable, "Válido");
    check_row(&mut app, &name, "Válido");
    let refresh = locate(&mut app, "Atualizar");
    click(&mut app, refresh);
    wait_for(
        &mut app,
        "A atualização deve remover os dois objetos válidos",
        |labels| {
            (!labels
                .iter()
                .any(|(label, _)| label == &fixable || label == &name))
            .then_some(())
        },
    );
    let start = Instant::now();
    let spec = loop {
        app.poll();
        let catalog = &app.connections[0].live.as_ref().unwrap().catalog;
        if let Some((owner, object)) = catalog.schemas.iter().find_map(|schema| {
            let object = schema
                .objects
                .iter()
                .find(|obj| obj.name == name && obj.kind == ObjectKind::Procedure)?;
            Some((&schema.name, object))
        }) && let Some(explorer::Action::Inspect { spec, .. }) =
            explorer::Target::Object(owner, object).open(catalog)
        {
            break spec;
        }
        app.request_scope(
            0,
            database::CatalogScope::Group("DBEAR".into(), ObjectKind::Procedure),
        );
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "Procedure fora do catálogo"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    app.object_action(
        &ctx,
        0,
        explorer::Action::Inspect {
            spec: spec.clone(),
            page: Some("Geral"),
        },
    );
    let inspector_id = app.active;
    assert_ne!(inspector_id, Some(script_id));
    locate(&mut app, "Propriedade");
    let button = locate(&mut app, "Script");
    click(&mut app, button);
    locate(&mut app, "Recompilar");
    assert_eq!(app.active, inspector_id);
    assert!(app.tab().unwrap().object_script_page());
    app.open_invalid_objects(0);
    app.object_action(&ctx, 0, explorer::Action::OpenScript(spec));
    locate(&mut app, "Recompilar");
    assert_eq!(app.active, inspector_id);
    assert!(
        app.tab()
            .unwrap()
            .editor
            .text
            .contains("LENGTH('café') + 3 * 2;")
    );
    let tab = app.tab_mut().unwrap();
    tab.editor.text = tab.editor.text.replace("3 * 2", "3 * 4").into();
    let compile = locate(&mut app, "Recompilar");
    click(&mut app, compile);
    wait_for(&mut app, "Recompilação na aba do objeto", |labels| {
        labels
            .iter()
            .any(|(text, _)| text.contains("Válido · Recompilado"))
            .then_some(())
    });
    assert_eq!(app.active, inspector_id);
    assert!(!app.tab().unwrap().dirty());
    for object in [name, fixable, dependency] {
        assert!(matches!(
            execute(format!("DROP PROCEDURE {object}")),
            database::Event::Finished(_)
        ));
    }
}

use super::*;
use crate::model::dialog_test::{click, frame, key};
use egui::{Key, Modifiers};
use settings::Settings;
use shortcuts::{Action, bindings};
use std::time::{Duration, Instant};

fn startup(settings: std::io::Result<Settings>) -> App {
    let mut app = App::new(&Context::default(), settings);
    if app.settings_writer.is_some() {
        app.settings_writer = Some(|_| Ok(()));
    }
    app.start_setup_if_needed();
    app
}

fn wait_for_save(app: &mut App) {
    let deadline = Instant::now() + Duration::from_secs(4);
    while app.writing_preferences() {
        app.poll_preferences();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn setup_skips_unreadable_settings_and_existing_profiles_but_help_is_always_available() {
    let failed = startup(Err(std::io::Error::other("invalid settings")));
    assert!(failed.dialog.is_none() && failed.notice.is_some());
    for n in [1, 2] {
        let mut app = startup(Ok(Settings {
            profiles: vec![database::Profile::default(); n],
            ..Default::default()
        }));
        assert!(app.dialog.is_none());
        click(&mut app, "Ajuda");
        click(&mut app, "Assistente de configuração");
        assert!(matches!(app.dialog, Some(Dialog::Setup(_))));
        click(&mut app, "Cancelar");
        assert!(app.dialog.is_none());
        assert_eq!(app.connections.len(), n);
        assert!(!app.writing_preferences());
    }
}

#[test]
fn cancelling_setup_preserves_preferences_and_allows_a_retry() {
    let mut app = startup(Ok(
        serde_json::from_str(r#"{"dark":false,"profiles":[]}"#).unwrap()
    ));
    assert!(matches!(app.dialog, Some(Dialog::Setup(_))));
    click(&mut app, "Escuro");
    click(&mut app, "Avançar");
    click(&mut app, "14 px");
    click(&mut app, "15 px");
    click(&mut app, "Avançar");
    click(&mut app, "Usar perfil");
    click(&mut app, "pgAdmin 4");
    click(&mut app, "Aplicar");
    click(&mut app, "Cancelar");
    assert!(app.dialog.is_none());
    assert!(!app.setup_completed && !app.dark && !app.writing_preferences());
    assert_eq!(app.ctx.theme(), egui::Theme::Light);
    assert_eq!(app.fonts, FontPreferences::default());
    assert_eq!(*bindings(&app.ctx), shortcuts::Bindings::default());
    app.start_setup_if_needed();
    assert!(matches!(app.dialog, Some(Dialog::Setup(_))));
}

#[test]
fn setup_finishes_without_connection_and_reloads_all_preferences() {
    static SAVED: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(vec![]);
    let mut app = startup(Ok(Settings::default()));
    app.settings_writer = Some(|settings| {
        *SAVED.lock().unwrap() = serde_json::to_vec(settings)?;
        Ok(())
    });
    click(&mut app, "Escuro");
    click(&mut app, "Avançar");
    click(&mut app, "Editor de scripts");
    click(&mut app, "14 px");
    click(&mut app, "16 px");
    click(&mut app, "Avançar");
    click(&mut app, "Nova consulta");
    click(&mut app, "Alterar");
    frame(&mut app, vec![key(Key::F8, Modifiers::CTRL)]);
    click(&mut app, "Aplicar");
    click(&mut app, "Voltar");
    click(&mut app, "Avançar");
    click(&mut app, "Avançar");
    click(&mut app, "Indentação automática do script");
    click(&mut app, "Autocompletar pares e blocos");
    click(&mut app, "Voltar");
    click(&mut app, "Avançar");
    click(&mut app, "Avançar");
    assert!(app.auto_indent && app.auto_pairs);
    assert!(SAVED.lock().unwrap().is_empty());
    assert_eq!(bindings(&app.ctx).hint(Action::NewQuery), "Ctrl+N");
    click(&mut app, "Agora não");
    click(&mut app, "Concluir");
    assert!(app.dialog.is_none() && app.connections.is_empty());
    wait_for_save(&mut app);
    let again = startup(Ok(serde_json::from_slice(&SAVED.lock().unwrap()).unwrap()));
    assert!(again.dialog.is_none() && again.setup_completed && again.dark);
    assert!(!again.auto_indent && !again.auto_pairs);
    assert_eq!(again.fonts.editor_style.size, Some(16));
    assert_eq!(bindings(&again.ctx).hint(Action::NewQuery), "Ctrl+F8");
}

#[test]
fn setup_connection_choice_opens_a_new_form_without_connecting() {
    let mut app = startup(Ok(Settings::default()));
    for _ in 0..4 {
        click(&mut app, "Avançar");
    }
    click(&mut app, "Sim, configurar uma conexão");
    click(&mut app, "Concluir");
    wait_for_save(&mut app);
    frame(&mut app, vec![]);
    assert!(app.setup_completed && app.connections.is_empty());
    assert!(
        matches!(&app.dialog,Some(Dialog::Login(login)) if login.existing.is_none() && login.pending.is_none())
    );
}

#[test]
fn setup_editor_reuses_saved_options_and_discards_cancelled_changes() {
    let mut app = startup(Ok(Settings {
        auto_pairs: true,
        auto_indent: false,
        ..Default::default()
    }));
    for cancel in [true, false] {
        for _ in 0..3 {
            click(&mut app, "Avançar");
        }
        click(&mut app, "Autocompletar pares e blocos");
        click(&mut app, "Indentação automática do script");
        if cancel {
            click(&mut app, "Cancelar");
            assert!(app.auto_pairs && !app.auto_indent && !app.writing_preferences());
            app.open_setup();
        } else {
            click(&mut app, "Avançar");
            click(&mut app, "Concluir");
            wait_for_save(&mut app);
            assert!(!app.auto_pairs && app.auto_indent);
        }
    }
}

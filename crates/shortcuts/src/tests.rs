use super::*;

#[test]
fn defaults_are_valid_round_trip_and_unambiguous_per_focus() {
    let keys = Bindings::default();
    for &a in Action::ALL {
        assert!(keys.conflicts(a, keys.keys(a)).is_empty(), "{a:?}");
        for key in keys.keys(a) {
            assert_eq!(key.validate(a), Ok(()), "{a:?}");
            assert_eq!(key.to_string().parse::<Chord>(), Ok(*key));
        }
    }
    assert!(keys.to_map(true).is_empty());
    assert_eq!(Bindings::from_map(&keys.to_map(false)).unwrap(), keys);
}

#[test]
fn transfers_only_colliding_combinations_and_remembers_cleared_bindings() {
    let mut keys = Bindings::default();
    keys.set(Action::NewQuery, vec!["F2".parse().unwrap()]);
    for a in [Action::ExplorerRename, Action::GridEdit, Action::NewQuery] {
        assert_eq!(keys.hint(a), "F2");
    }
    assert!(keys.keys(Action::NextBookmark).is_empty());
    keys.set(Action::Find, vec!["Ctrl+K".parse().unwrap()]);
    assert_eq!(keys.hint(Action::FindNext), "F3");
    assert_eq!(keys.hint(Action::GridFilter), "Ctrl+F");
    keys.set(Action::Execute, vec![]);
    assert_eq!(Bindings::from_map(&keys.to_map(true)).unwrap(), keys);
    let portable = profile::export(&keys).unwrap();
    assert_eq!(
        profile::read(&portable, Bindings::factory()).unwrap().keys,
        keys
    );
    assert_eq!(keys.tooltip(Action::Execute, "Executar"), "Executar");
}

#[test]
fn conflicts_invalid_keys_and_foreign_profiles_do_not_corrupt_a_draft() {
    let input =
        br#"{"dbear_shortcuts":1,"bindings":{"OpenFile":["Ctrl+N"],"NewQuery":["Ctrl+N"]}}"#;
    assert!(profile::read(input, Bindings::factory()).is_err());
    let mut keys = Bindings::default();
    for chord in [
        "A",
        "Shift+8",
        "Alt+F4",
        "Ctrl+C",
        "Ctrl+Alt+Delete",
        "Enter",
        "Delete",
        "Esc",
    ] {
        keys.set(Action::Execute, vec![chord.parse().unwrap()]);
        assert_eq!(&keys, Bindings::factory());
    }
    let preview = profile::read(
        b"[KeyConfig]\nFile / Save=16456\nFile / Open=16456\n",
        &keys,
    )
    .unwrap();
    assert_eq!(preview.skipped.len(), 1);
    assert_eq!(preview.transfers.len(), 1);
    assert_eq!(preview.keys.hint(Action::Save), "Ctrl+H");
    assert_eq!(preview.keys.hint(Action::OpenFile), "Ctrl+O");
    assert_eq!(&keys, Bindings::factory());
}

#[test]
fn modifiers_are_exact_and_alt_echo_never_eats_unrelated_input() {
    let ctx = Context::default();
    let keys = Bindings::default();
    assert!(keys.matches(
        Action::BlockComment,
        Key::Questionmark,
        Modifiers::CTRL | Modifiers::SHIFT
    ));
    assert!(!keys.matches(
        Action::Execute,
        Key::Enter,
        Modifiers::COMMAND | Modifiers::SHIFT
    ));
    let alt_x = Event::Key {
        key: Key::X,
        modifiers: Modifiers::ALT,
        pressed: true,
        repeat: false,
        physical_key: None,
    };
    let remaining = Event::Text("consulta".into());
    ctx.run_ui(
        egui::RawInput {
            events: vec![
                alt_x.clone(),
                Event::Text("x".into()),
                alt_x,
                remaining.clone(),
            ],
            ..Default::default()
        },
        |ui| {
            let ctx = ui.ctx();
            assert!(keys.consume(ctx, Action::ExecuteSelectionOrScript));
            assert_eq!(ctx.input(|i| i.events.clone()), vec![remaining.clone()]);
        },
    )
    .drop_without_applying_deltas();
}

use super::super::worker::Worker;
use super::*;
use database::{ObjectKind, Profile, debug as dbg};
use egui::{Context, Event, FullOutput, PointerButton, Pos2, RawInput, Rect, Shape, vec2};

fn fixture(engine: Engine) -> (Debugger, dbg::Inbox) {
    let mut d = Debugger::new(
        dbg::Target {
            oid: 704,
            name: "calcular".into(),
            schema: "loja".into(),
            kind: ObjectKind::Function,
        },
        &Profile {
            production: true,
            engine,
            ..Default::default()
        },
    );
    let (worker, commands) = Worker::fixture();
    d.worker = Some(worker);
    d.prepare(dbg::Routine {
        source: dbg::Source {
            title: "loja.calcular(integer)".into(),
            text: format!(
                "BEGIN\n{}  RETURN preço;\nEND;",
                "  preço := preço + 1;\n".repeat(125)
            ),
            oid: 704,
        },
        parameters: vec![dbg::Parameter {
            name: "preço".into(),
            mode: "IN".into(),
            data_type: "integer".into(),
            input: true,
            defaulted: false,
        }],
        invocation: Some(String::new()),
        can_attach: engine == Engine::PostgreSql,
        ..Default::default()
    });
    (d, commands)
}

fn render(ctx: &Context, d: &mut Debugger, width: f32, events: Vec<Event>) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 520.))),
        events,
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| d.show(ui));
    out.textures_delta.clear();
    out
}

fn position(frame: &FullOutput, label: &str) -> Pos2 {
    frame
        .shapes
        .iter()
        .rev()
        .find_map(|shape| {
            if let Shape::Text(t) = &shape.shape
                && t.galley.text() == label
            {
                let center = Rect::from_min_size(t.pos, t.galley.size()).center();
                return shape.clip_rect.contains(center).then_some(center);
            }
            None
        })
        .unwrap_or_else(|| panic!("Missing visible widget {label}"))
}

fn click(pos: Pos2) -> Vec<Event> {
    let button = |pressed| Event::PointerButton {
        pos,
        pressed,
        button: PointerButton::Primary,
        modifiers: Default::default(),
    };
    vec![Event::PointerMoved(pos), button(true), button(false)]
}

#[test]
fn gutter_is_clickable_and_pauses_scroll_to_real_source_lines() {
    for (width, engine) in [(430., Engine::PostgreSql), (1120., Engine::Oracle)] {
        let ctx = Context::default();
        theme::install(&ctx);
        theme::apply(&ctx, engine == Engine::Oracle);
        let (mut d, mut commands) = fixture(engine);
        render(&ctx, &mut d, width, vec![]);
        let frame = render(&ctx, &mut d, width, vec![]);
        position(&frame, "Depurar");
        let line = position(&frame, "2");
        render(&ctx, &mut d, width, click(line));
        assert!(d.breakpoints.contains(&d.point(2)));
        assert_eq!(d.cursor_line(), Some(2));
        d.receive(dbg::Event::Paused(dbg::Pause {
            source: d.source.clone(),
            line: 95,
            selected: 0,
            stack: vec![
                dbg::Frame {
                    oid: 704,
                    title: "calcular".into(),
                    line: 95,
                    level: 0,
                },
                dbg::Frame {
                    oid: 701,
                    title: "total".into(),
                    line: 6,
                    level: 1,
                },
            ],
            variables: vec![dbg::Variable {
                name: "subtotal".into(),
                data_type: "integer".into(),
                value: Some("150".into()),
            }],
        }));
        render(&ctx, &mut d, width, vec![]);
        let frame = render(&ctx, &mut d, width, vec![]);
        position(&frame, "95");
        position(&frame, "subtotal");
        position(&frame, "150");
        assert_eq!(d.cursor_line(), Some(95));
        if width < 850. {
            d.view.page = Page::Stack;
            render(&ctx, &mut d, width, vec![]);
        } else {
            position(&frame, "Pilha de chamadas");
        }
        let frame = render(&ctx, &mut d, width, vec![]);
        let row = position(&frame, "#1   ·   L6   total");
        render(&ctx, &mut d, width, click(row));
        assert!(matches!(commands.try_recv(), Ok(Command::SelectFrame(1))));
    }
}

#[test]
fn keyboard_commands_follow_the_current_pause_and_shift_f5_only_stops() {
    use egui::{Key, Modifiers};
    let ctx = Context::default();
    let (mut d, mut commands) = fixture(Engine::PostgreSql);
    let press = |d: &mut Debugger, key, modifiers| {
        let input = RawInput {
            events: vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let mut frame = ctx.run_ui(input, |_| {
            assert!(d.shortcut(&ctx));
        });
        frame.textures_delta.clear();
    };
    d.production = false;
    press(&mut d, Key::F5, Modifiers::NONE);
    assert!(matches!(commands.try_recv(), Ok(Command::Start(_))));
    let pause = dbg::Pause {
        source: d.source.clone(),
        line: 4,
        ..Default::default()
    };
    d.receive(dbg::Event::Paused(pause.clone()));
    press(&mut d, Key::F9, Modifiers::NONE);
    let Command::Breakpoint(point, true) = commands.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(point.line, 4);
    d.receive(dbg::Event::Breakpoint(point, true));
    press(&mut d, Key::F10, Modifiers::NONE);
    assert!(matches!(commands.try_recv(), Ok(Command::StepOver)));
    d.receive(dbg::Event::Paused(pause.clone()));
    press(&mut d, Key::F11, Modifiers::NONE);
    assert!(matches!(commands.try_recv(), Ok(Command::StepInto)));
    d.receive(dbg::Event::Paused(pause));
    press(&mut d, Key::F5, Modifiers::SHIFT);
    assert!(matches!(commands.try_recv(), Ok(Command::Stop)));
    assert!(commands.try_recv().is_err());
}

#[test]
fn remapped_debugger_key_does_not_override_a_focused_widget() {
    use egui::{Id, Key, Modifiers};
    let ctx = Context::default();
    let (mut d, mut commands) = fixture(Engine::PostgreSql);
    d.production = false;
    let mut keys = shortcuts::Bindings::default();
    keys.set(Action::DebugContinue, vec!["Ctrl+F8".parse().unwrap()]);
    shortcuts::install(&ctx, keys);
    let mut press = |key, modifiers, focused, expected| {
        ctx.run_ui(
            RawInput {
                events: vec![Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    repeat: false,
                    physical_key: None,
                }],
                ..Default::default()
            },
            |ui| {
                let other = Id::unique("explorer");
                if focused {
                    ui.memory_mut(|m| m.request_focus(other));
                } else {
                    ui.memory_mut(|m| m.surrender_focus(other));
                }
                assert_eq!(d.shortcut(&ctx), expected);
            },
        )
        .drop_without_applying_deltas();
    };
    press(Key::F5, Modifiers::NONE, false, false);
    press(Key::F8, Modifiers::CTRL, true, false);
    assert!(commands.try_recv().is_err());
    press(Key::F8, Modifiers::CTRL, false, true);
    assert!(matches!(commands.try_recv(), Ok(Command::Start(_))));
}

#[test]
fn argument_field_keeps_text_shortcuts_but_function_key_still_requires_launch_review() {
    use egui::{Key, Modifiers};
    let ctx = Context::default();
    theme::install(&ctx);
    let (mut d, mut commands) = fixture(Engine::PostgreSql);
    let mut keys = shortcuts::Bindings::default();
    keys.set(
        Action::DebugContinue,
        vec!["Ctrl+Delete".parse().unwrap(), "F5".parse().unwrap()],
    );
    shortcuts::install(&ctx, keys);
    render(&ctx, &mut d, 950., vec![]);
    let frame = render(&ctx, &mut d, 950., vec![]);
    let field = position(&frame, "Valor sem aspas SQL");
    render(&ctx, &mut d, 950., click(field));
    assert!(d.view.focused_input.is_some());
    let press = |d: &mut Debugger, key, modifiers, handled| {
        ctx.run_ui(
            RawInput {
                events: vec![Event::Key {
                    key,
                    modifiers,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                }],
                ..Default::default()
            },
            |ui| {
                assert_eq!(d.shortcut(&ctx), handled);
                d.show(ui);
            },
        )
        .drop_without_applying_deltas();
    };
    press(&mut d, Key::Delete, Modifiers::CTRL, false);
    assert!(!d.confirm);
    press(&mut d, Key::F5, Modifiers::NONE, true);
    assert!(d.confirm && commands.try_recv().is_err());
}

#[test]
fn launch_dialog_requires_an_explicit_click_and_preserves_null() {
    let ctx = Context::default();
    theme::install(&ctx);
    let (mut d, mut commands) = fixture(Engine::PostgreSql);
    render(&ctx, &mut d, 950., vec![]);
    let frame = render(&ctx, &mut d, 950., vec![]);
    render(&ctx, &mut d, 950., click(position(&frame, "NULL")));
    assert_eq!(d.arguments[0].mode, super::super::ArgumentMode::Null);
    render(&ctx, &mut d, 950., click(position(&frame, "Depurar")));
    assert!(d.confirm && commands.try_recv().is_err());
    let frame = render(&ctx, &mut d, 950., vec![]);
    position(&frame, "Depurar em produção?");
    render(&ctx, &mut d, 950., click(position(&frame, "Depurar")));
    assert!(!d.confirm);
    let Command::Start(launch) = commands.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(launch.arguments, vec![dbg::ArgumentValue::Null]);
    assert!(launch.rollback);
    assert!(commands.try_recv().is_err());
}

#[test]
fn optional_oracle_input_switches_from_default_to_expression() {
    let ctx = Context::default();
    theme::install(&ctx);
    let (mut d, mut commands) = fixture(Engine::Oracle);
    let mut routine = d.routine.clone().unwrap();
    routine.parameters[0].defaulted = true;
    routine.parameters[0].data_type = "DATE".into();
    d.prepare(routine);
    render(&ctx, &mut d, 1050., vec![]);
    let frame = render(&ctx, &mut d, 1050., vec![]);
    render(&ctx, &mut d, 1050., click(position(&frame, "Padrão")));
    let frame = render(&ctx, &mut d, 1050., vec![]);
    render(&ctx, &mut d, 1050., click(position(&frame, "Expressão")));
    let frame = render(&ctx, &mut d, 1050., vec![]);
    render(
        &ctx,
        &mut d,
        1050.,
        click(position(&frame, "Expressão SQL ou PL/SQL")),
    );
    let frame = render(&ctx, &mut d, 1050., vec![Event::Text("SYSDATE".into())]);
    render(&ctx, &mut d, 1050., click(position(&frame, "Depurar")));
    assert!(d.confirm);
    let frame = render(&ctx, &mut d, 1050., vec![]);
    render(&ctx, &mut d, 1050., click(position(&frame, "Depurar")));
    let Command::Start(launch) = commands.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(
        launch.arguments,
        vec![dbg::ArgumentValue::Expression("SYSDATE".into())]
    );
    assert!(launch.rollback && commands.try_recv().is_err());
}

#[test]
fn watches_messages_and_result_follow_the_paused_and_completed_call() {
    let ctx = Context::default();
    theme::install(&ctx);
    let (mut d, mut commands) = fixture(Engine::Oracle);
    render(&ctx, &mut d, 950., vec![]);
    d.view.page = Page::Watches;
    d.view.watch = "preço".into();
    render(&ctx, &mut d, 950., vec![]);
    let frame = render(&ctx, &mut d, 950., vec![]);
    render(&ctx, &mut d, 950., click(position(&frame, "Monitorar")));
    assert_eq!(d.watches, ["PREÇO"]);
    d.receive(dbg::Event::Paused(dbg::Pause {
        source: d.source.clone(),
        line: 2,
        variables: vec![dbg::Variable {
            name: "PREÇO".into(),
            data_type: "NUMBER".into(),
            value: Some("215".into()),
        }],
        ..Default::default()
    }));
    render(&ctx, &mut d, 950., vec![]);
    let frame = render(&ctx, &mut d, 950., vec![]);
    position(&frame, "PREÇO");
    position(&frame, "215");
    d.receive(dbg::Event::Message("Valor calculado".into()));
    d.view.page = Page::Messages;
    let frame = render(&ctx, &mut d, 950., vec![]);
    position(&frame, "Valor calculado");
    d.receive(dbg::Event::Finished(dbg::Output {
        summary: "Chamada concluída".into(),
        columns: vec!["total".into()],
        rows: vec![vec![Some("216".into())]],
    }));
    render(&ctx, &mut d, 950., vec![]);
    let frame = render(&ctx, &mut d, 950., vec![]);
    position(&frame, "Chamada concluída");
    position(&frame, "216");
    assert!(commands.try_recv().is_err());
}

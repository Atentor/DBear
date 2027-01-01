//! Translate the configured commands into TextEdit's native input. This keeps
//! egui's undo stack, Unicode word boundaries and the large-script fast path
//! for Select All. Only the focused SQL buffer sees the translated events.
use egui::{Event, Key, Modifiers, Ui};
use shortcuts::{Action, Bindings};

// TextEdit accepts command+Up/Down and Alt+Left/Right on all platforms.
// On macOS a synthetic Ctrl+Home/End or Ctrl+arrow hits its Emacs keymap.
const NATIVE: &[(Action, Key, Modifiers)] = &[
    (Action::Undo, Key::Z, Modifiers::COMMAND),
    (Action::Redo, Key::Y, Modifiers::COMMAND),
    (Action::SelectAll, Key::A, Modifiers::COMMAND),
    (Action::StartDocument, Key::ArrowUp, Modifiers::COMMAND),
    (Action::EndDocument, Key::ArrowDown, Modifiers::COMMAND),
    (Action::StartLine, Key::Home, Modifiers::NONE),
    (Action::EndLine, Key::End, Modifiers::NONE),
    (Action::DeleteNextWord, Key::Delete, Modifiers::ALT),
    (Action::DeletePreviousWord, Key::Backspace, Modifiers::ALT),
    (Action::WordLeft, Key::ArrowLeft, Modifiers::ALT),
    (Action::WordRight, Key::ArrowRight, Modifiers::ALT),
];

fn reserved(key: Key, m: Modifiers, mac: bool) -> bool {
    // Prevent unassigned native bindings from leaking through TextEdit.
    // In particular its Ctrl+H/K/U/W aliases can silently delete SQL.
    let ctrl = m.command || m.ctrl;
    match key {
        Key::A | Key::H | Key::K | Key::U | Key::W | Key::Y | Key::Z => ctrl,
        Key::B | Key::E | Key::F | Key::N | Key::P => mac && m.ctrl && !m.shift,
        Key::Delete | Key::Backspace => ctrl || m.alt,
        Key::Home | Key::End => !m.shift,
        Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown => {
            !m.shift && (ctrl || m.alt)
        }
        Key::Tab => true,
        _ => false,
    }
}

// egui-winit can emit both Alt+letter and its text. Suppress only the
// immediate echo of a handled key, preserving unrelated typing and paste.
pub(super) fn echo(alt: Option<(Key, Modifiers)>, event: &Event) -> bool {
    matches!((alt, event), (Some((key, modifiers)), Event::Text(s)) if shortcuts::alt_text(key, modifiers, s))
}

pub(crate) fn translate(ui: &Ui, keys: &Bindings) -> bool {
    let mac = ui.ctx().os().is_mac();
    let mut translated = false;
    let mut alt = None;
    ui.input_mut(|input| {
        input.events.retain_mut(|event| {
            if echo(alt.take(), event) {
                return false;
            }
            let Event::Key {
                key,
                modifiers,
                pressed: true,
                ..
            } = event
            else {
                return true;
            };
            if let Some(&(_, native, mods)) = NATIVE
                .iter()
                .find(|(action, _, _)| keys.matches(*action, *key, *modifiers))
            {
                alt = Some((*key, *modifiers));
                *key = native;
                *modifiers = mods;
                translated = true;
                true
            } else {
                !reserved(*key, *modifiers, mac)
            }
        });
    });
    translated
}

pub(crate) fn consume_translated(ui: &Ui) {
    let mac = ui.ctx().os().is_mac();
    ui.input_mut(|input| {
        input.events.retain(|event| {
            !matches!(event, Event::Key { key, modifiers, pressed: true, .. } if reserved(*key, *modifiers, mac))
        });
    });
}

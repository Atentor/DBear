use crate::{Action, Group};
use egui::{Key, Modifiers};
use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    key: Key,
    ctrl: bool,
    shift: bool,
    alt: bool,
}

impl Chord {
    pub fn new(key: Key, ctrl: bool, shift: bool, alt: bool) -> Self {
        // Winit may report '?' or '/' for the same modified keystroke.
        let key = match (key, shift) {
            (Key::Questionmark, true) => Key::Slash,
            (Key::OpenCurlyBracket, true) => Key::OpenBracket,
            (Key::CloseCurlyBracket, true) => Key::CloseBracket,
            (Key::Plus, true) => Key::Equals,
            _ => key,
        };
        Self {
            key,
            ctrl,
            shift,
            alt,
        }
    }

    pub fn from_event(key: Key, m: Modifiers) -> Self {
        Self::new(key, m.ctrl || m.command, m.shift, m.alt)
    }

    pub fn validate(self, action: Action) -> Result<(), &'static str> {
        use Key::*;
        let Self {
            key,
            ctrl,
            shift,
            alt,
        } = self;
        if key > F24 || matches!(key, Copy | Cut | Paste) {
            return Err("Tecla indisponível no DBear.");
        }
        if ctrl && !alt && !shift && matches!(key, C | X | V)
            || (ctrl || shift) && key == Insert
            || shift && key == Delete
        {
            return Err("Combinação reservada para a área de transferência.");
        }
        if alt && (matches!(key, F4 | Tab | Escape | Space) && !ctrl || ctrl && key == Delete)
            || ctrl && key == Escape
        {
            return Err("Combinação reservada pelo sistema.");
        }
        if !ctrl && !alt && !(F1..=F24).contains(&key) {
            let allowed = match action.group() {
                Group::Grid | Group::Explorer => {
                    matches!(key, Delete | Insert | Space) || (shift && key == Enter)
                }
                Group::Editor => {
                    matches!(key, Home | End | PageUp | PageDown | Tab | Insert | Delete)
                }
                Group::General | Group::Query | Group::Debug => false,
            };
            if !allowed && !(key == Escape && shift && action == Action::Cancel) {
                return Err(
                    "Use Ctrl, Alt ou uma tecla de função para preservar a digitação e a navegação.",
                );
            }
        }
        Ok(())
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        f.write_str(match self.key {
            Key::ArrowUp => "Up",
            Key::ArrowDown => "Down",
            Key::ArrowLeft => "Left",
            Key::ArrowRight => "Right",
            Key::Escape => "Esc",
            Key::Space => "Space",
            Key::Plus => "Plus",
            key => key.symbol_or_name(),
        })
    }
}

impl FromStr for Chord {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut name = text.trim();
        while name != "+"
            && let Some((prefix, rest)) = name.split_once('+')
        {
            match prefix.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" if !ctrl => ctrl = true,
                "shift" if !shift => shift = true,
                "alt" if !alt => alt = true,
                _ => return Err("Modificador desconhecido ou repetido.".into()),
            }
            name = rest.trim();
        }
        let key = Key::from_name(name)
            .or_else(|| {
                let compact = name.replace(' ', "");
                Key::ALL
                    .iter()
                    .copied()
                    .find(|k| k.name().eq_ignore_ascii_case(&compact))
            })
            .ok_or_else(|| "Tecla não reconhecida.".to_owned())?;
        Ok(Self::new(key, ctrl, shift, alt))
    }
}

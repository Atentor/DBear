//! Translate foreign keymaps into candidates. Importing never changes live
//! bindings. The preferences dialog reviews conflicts and validates the result.
mod dbeaver;
mod pgadmin;
mod plsql;
mod presets;
#[cfg(test)]
mod tests;

use crate::{Action, Chord};
use egui::Key;
pub use presets::{PRESETS, preset};
use std::{borrow::Cow, collections::HashSet};

#[derive(Debug, Default)]
pub struct Report {
    pub entries: Vec<(Action, Chord)>,
    pub skipped: Vec<String>,
}

impl Report {
    fn skip(&mut self, name: &str, reason: &str) {
        let label: String = name.chars().filter(|c| !c.is_control()).take(100).collect();
        self.skipped.push(format!("{label} — {reason}"));
    }

    fn record(&mut self, name: &str, action: Action, chord: Result<Chord, String>) {
        match chord {
            Ok(chord) => match chord.validate(action) {
                Ok(()) => self.entries.push((action, chord)),
                Err(reason) => self.skip(name, &format!("{chord} · {reason}")),
            },
            Err(reason) => self.skip(name, &reason),
        }
    }
}

const NO_MATCH: &str = "sem equivalente no DBear";
const NATIVE: &str = "atalho nativo do sistema";
const MAX_ROWS: usize = 8192;
const TOO_MANY: &str = "O arquivo contém mais de 8192 atalhos.";

pub fn parse(bytes: &[u8]) -> Result<Report, String> {
    if bytes.len() > crate::profile::FILE_LIMIT {
        return Err("O arquivo de atalhos ultrapassa 2 MiB.".into());
    }
    let source = decode(bytes)?;
    if source.contains('\0') {
        return Err("O arquivo contém dados binários.".into());
    }
    let mut report = Report::default();
    if source.trim_start().starts_with('{') {
        pgadmin::read(&source, &mut report)?;
    } else if source
        .lines()
        .any(|s| s.trim().eq_ignore_ascii_case("[KeyConfig]"))
    {
        plsql::read(&source, &mut report)?;
    } else {
        dbeaver::read(&source, &mut report)?;
    }
    if report.entries.is_empty() && report.skipped.is_empty() {
        return Err("Nenhum atalho encontrado no arquivo.".into());
    }
    // Eclipse may list the same command in several activation contexts.
    let mut seen = HashSet::new();
    report.entries.retain(|&pair| seen.insert(pair));
    Ok(report)
}

fn decode(bytes: &[u8]) -> Result<Cow<'_, str>, String> {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let (pairs, remainder) = bytes[2..].as_chunks::<2>();
        if !remainder.is_empty() {
            return Err("Arquivo UTF-16 incompleto.".into());
        }
        let read = if bytes[0] == 0xff {
            u16::from_le_bytes
        } else {
            u16::from_be_bytes
        };
        let utf16: Vec<_> = pairs.iter().copied().map(read).collect();
        return String::from_utf16(&utf16)
            .map(Cow::Owned)
            .map_err(|_| "Arquivo UTF-16 inválido.".into());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    // Older Windows exports can have ANSI text outside the ASCII key names.
    Ok(match std::str::from_utf8(bytes) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => Cow::Owned(bytes.iter().copied().map(char::from).collect()),
    })
}

// Windows virtual-key values in Delphi TShortCut and pgAdmin's key_code.
fn virtual_key(code: u16) -> Result<Key, String> {
    let key = match code {
        8 => Key::Backspace,
        9 => Key::Tab,
        13 => Key::Enter,
        27 => Key::Escape,
        32 => Key::Space,
        33 => Key::PageUp,
        34 => Key::PageDown,
        35 => Key::End,
        36 => Key::Home,
        37 => Key::ArrowLeft,
        38 => Key::ArrowUp,
        39 => Key::ArrowRight,
        40 => Key::ArrowDown,
        45 => Key::Insert,
        46 => Key::Delete,
        48..=57 | 65..=90 => Key::from_name(&char::from(code as u8).to_string()).unwrap(),
        112..=135 => Key::from_name(&format!("F{}", code - 111)).unwrap(),
        186 => Key::Semicolon,
        187 => Key::Equals,
        188 => Key::Comma,
        189 => Key::Minus,
        190 => Key::Period,
        191 => Key::Slash,
        192 => Key::Backtick,
        219 => Key::OpenBracket,
        220 => Key::Backslash,
        221 => Key::CloseBracket,
        222 => Key::Quote,
        _ => return Err(format!("tecla virtual {code} não suportada")),
    };
    Ok(key)
}

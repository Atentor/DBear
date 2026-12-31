use crate::{
    Action, Bindings, Chord, MAX_KEYS, Map,
    import::{self, Report},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Portable files carry all assignments, including unbound commands. Application
/// settings store only overrides so new defaults can ship in future releases.
#[derive(Serialize, Deserialize)]
struct File {
    dbear_shortcuts: u32,
    bindings: Map,
}

pub fn export(keys: &Bindings) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(&File {
        dbear_shortcuts: 1,
        bindings: keys.to_map(false),
    })
    .map_err(|e| e.to_string())
}

pub const FILE_LIMIT: usize = 2 * 1024 * 1024;

pub fn read(bytes: &[u8], current: &Bindings) -> Result<Preview, String> {
    if bytes.len() > FILE_LIMIT {
        return Err("O arquivo de atalhos ultrapassa 2 MiB.".into());
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{')
        && let Ok(json) = serde_json::from_slice::<serde_json::Value>(bytes)
        && json.get("dbear_shortcuts").is_some()
    {
        let file: File = serde_json::from_value(json).map_err(|_| "Perfil do DBear inválido.")?;
        if file.dbear_shortcuts != 1 || file.bindings.is_empty() {
            return Err("Perfil vazio ou versão incompatível com o DBear.".into());
        }
        let mut preview = Preview::replace(Bindings::from_map(&file.bindings)?);
        for name in file.bindings.keys() {
            if !Action::ALL.iter().any(|a| a.id() == name) {
                preview.skipped.push(format!(
                    "{} — comando desconhecido",
                    name.chars().take(80).collect::<String>()
                ));
            }
        }
        if preview.skipped.len() == file.bindings.len() {
            return Err("Nenhum comando reconhecido neste perfil.".into());
        }
        Ok(preview)
    } else {
        Ok(Preview::overlay(current, import::parse(bytes)?))
    }
}

pub struct Preview {
    pub keys: Bindings,
    pub transfers: Vec<String>,
    pub skipped: Vec<String>,
    pub recognized: usize,
}

impl Preview {
    pub fn replace(keys: Bindings) -> Self {
        Self {
            keys,
            transfers: Vec::new(),
            skipped: Vec::new(),
            recognized: Action::ALL.len(),
        }
    }

    pub fn preset(name: &str) -> Self {
        Self::overlay(Bindings::factory(), import::preset(name))
    }

    pub fn overlay(base: &Bindings, report: Report) -> Self {
        let mut skipped = report.skipped;
        let mut selected: BTreeMap<Action, Vec<Chord>> = BTreeMap::new();
        let mut recognized = 0;
        for (a, key) in report.entries {
            if let Err(error) = key.validate(a) {
                skipped.push(format!("{} · {key} — {error}", a.label()));
            } else if let Some((other, _)) = selected
                .iter()
                .find(|(b, keys)| **b != a && b.overlaps(a) && keys.contains(&key))
            {
                skipped.push(format!(
                    "{} · {key} — já atribuído no arquivo a {}",
                    a.label(),
                    other.label()
                ));
            } else {
                let keys = selected.entry(a).or_default();
                if keys.len() == MAX_KEYS {
                    skipped.push(format!(
                        "{} · {key} — limite de {MAX_KEYS} atalhos",
                        a.label()
                    ));
                } else if !keys.contains(&key) {
                    keys.push(key);
                    recognized += 1;
                }
            }
        }
        // Clear only commands with a valid replacement. This also lets two
        // commands exchange keys without generating a spurious conflict.
        let mut keys = base.clone();
        for &a in selected.keys() {
            keys.set(a, vec![]);
        }
        let mut transfers = vec![];
        for (a, chords) in selected {
            for other in keys.conflicts(a, &chords) {
                for key in keys.keys(other).iter().filter(|k| chords.contains(k)) {
                    transfers.push(format!("{key}  ·  {} → {}", other.label(), a.label()));
                }
            }
            keys.set(a, chords);
        }
        Self {
            keys,
            transfers,
            skipped,
            recognized,
        }
    }
}

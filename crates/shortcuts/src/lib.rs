//! The keymap belongs to a window, never to a process or database connection.
mod catalog;
mod chord;
pub mod import;
pub mod profile;
pub use catalog::{Action, Group};
pub use chord::Chord;

use egui::{Context, Event, Key, Modifiers};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

pub type Map = BTreeMap<String, Vec<String>>;
pub const MAX_KEYS: usize = 4;

/// On Windows a key with Alt may also be delivered as text. Never discard
/// an unrelated edit from the same input batch.
pub fn alt_text(key: Key, modifiers: Modifiers, text: &str) -> bool {
    modifiers.alt
        && !modifiers.ctrl
        && !modifiers.command
        && (Key::from_name(text) == Some(key) || key == Key::Space && text == " ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    keys: Vec<Chord>,
    hint: String,
}

impl Entry {
    fn new(keys: Vec<Chord>) -> Self {
        let hint = keys
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" / ");
        Self { keys, hint }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bindings(Vec<Entry>);

static DEFAULT: LazyLock<Arc<Bindings>> = LazyLock::new(|| {
    Arc::new(Bindings(
        Action::ALL
            .iter()
            .map(|action| {
                Entry::new(
                    action
                        .defaults()
                        .iter()
                        .map(|s| s.parse().expect("atalho padrão"))
                        .collect(),
                )
            })
            .collect(),
    ))
});

impl Default for Bindings {
    fn default() -> Self {
        Bindings::factory().clone()
    }
}

impl Bindings {
    pub fn factory() -> &'static Self {
        &DEFAULT
    }

    pub fn keys(&self, action: Action) -> &[Chord] {
        &self.0[action as usize].keys
    }

    pub fn hint(&self, action: Action) -> &str {
        &self.0[action as usize].hint
    }

    /// Query execution can override Refresh in imported shortcut profiles.
    pub fn query_refresh_hint(&self) -> &str {
        if self.keys(Action::Refresh).iter().any(|key| {
            Action::ALL
                .iter()
                .any(|a| a.query_execution() && self.keys(*a).contains(key))
        }) {
            ""
        } else {
            self.hint(Action::Refresh)
        }
    }

    pub fn tooltip(&self, action: Action, label: &str) -> String {
        match self.hint(action) {
            "" => label.to_owned(),
            hint => format!("{label}  ·  {hint}"),
        }
    }

    pub fn matches(&self, action: Action, key: Key, modifiers: Modifiers) -> bool {
        self.keys(action)
            .contains(&Chord::from_event(key, modifiers))
    }

    pub fn consume(&self, ctx: &Context, action: Action) -> bool {
        self.count(ctx, action) > 0
    }

    pub fn count(&self, ctx: &Context, action: Action) -> usize {
        ctx.input_mut(|input| {
            let mut count = 0;
            let mut consumed = None;
            input.events.retain(|e| {
                if let Some((key, modifiers)) = consumed.take()
                    && let Event::Text(text) = e
                    && alt_text(key, modifiers, text)
                {
                    return false;
                }
                if let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = e
                    && self.matches(action, *key, *modifiers)
                {
                    consumed = Some((*key, *modifiers));
                    count += 1;
                    return false;
                }
                true
            });
            count
        })
    }

    pub fn consume_group(&self, ctx: &Context, group: Group) -> Option<Action> {
        self.consume_matching(ctx, |a| a.group() == group)
    }

    pub fn consume_matching(
        &self,
        ctx: &Context,
        accept: impl Fn(Action) -> bool,
    ) -> Option<Action> {
        ctx.input_mut(|i| {
            let (index, action) = i.events.iter().enumerate().find_map(|(index, e)| {
                let Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = e
                else {
                    return None;
                };
                let chord = Chord::from_event(*key, *modifiers);
                Action::ALL
                    .iter()
                    .copied()
                    .find(|a| accept(*a) && self.keys(*a).contains(&chord))
                    .map(|a| (index, a))
            })?;
            let Event::Key {
                key,
                modifiers,
                repeat,
                ..
            } = i.events.remove(index)
            else {
                unreachable!()
            };
            if let Some(Event::Text(text)) = i.events.get(index)
                && alt_text(key, modifiers, text)
            {
                i.events.remove(index);
            }
            // Holding a function key must not rerun a completed query or
            // successively close other tabs. Navigation still auto-repeats.
            if repeat
                && (action.query_execution()
                    || matches!(action, Action::CloseTab | Action::CloseAll))
            {
                None
            } else {
                Some(action)
            }
        })
    }

    pub fn conflicts(&self, action: Action, keys: &[Chord]) -> Vec<Action> {
        Action::ALL
            .iter()
            .copied()
            .filter(|&other| {
                other != action
                    && action.overlaps(other)
                    && self.keys(other).iter().any(|k| keys.contains(k))
            })
            .collect()
    }

    /// Assign the full list in order of preference. Only exact, overlapping
    /// combinations move. Callers present conflicts before committing a draft.
    pub fn set(&mut self, action: Action, keys: Vec<Chord>) {
        if keys.len() > MAX_KEYS
            || keys
                .iter()
                .enumerate()
                .any(|(i, k)| k.validate(action).is_err() || keys[..i].contains(k))
        {
            return;
        }
        for other in self.conflicts(action, &keys) {
            let mut remaining = self.keys(other).to_vec();
            remaining.retain(|k| !keys.contains(k));
            self.0[other as usize] = Entry::new(remaining);
        }
        self.0[action as usize] = Entry::new(keys);
    }

    pub fn modified(&self, action: Action) -> bool {
        self.keys(action) != Self::factory().keys(action)
    }

    pub fn to_map(&self, changes_only: bool) -> Map {
        Action::ALL
            .iter()
            .copied()
            .filter(|a| !changes_only || self.modified(*a))
            .map(|a| {
                (
                    a.id().to_owned(),
                    self.keys(a).iter().map(ToString::to_string).collect(),
                )
            })
            .collect()
    }

    pub fn from_map(map: &Map) -> Result<Self, String> {
        let mut bindings = Self::default();
        for (id, values) in map {
            let Some(action) = Action::ALL.iter().copied().find(|a| a.id() == id) else {
                // A map can come from a later DBear release.
                continue;
            };
            let keys = values
                .iter()
                .map(|value| value.parse::<Chord>())
                .collect::<Result<Vec<_>, _>>()?;
            if keys.len() > MAX_KEYS
                || keys
                    .iter()
                    .enumerate()
                    .any(|(i, k)| k.validate(action).is_err() || keys[..i].contains(k))
            {
                return Err(format!("Atalhos inválidos para {}.", action.label()));
            }
            bindings.set(action, keys);
        }
        let normalized = bindings.to_map(false);
        for (id, values) in map {
            if let Some(actual) = normalized.get(id)
                && actual != values
            {
                return Err(format!("Combinação em conflito ou inválida em {id}."));
            }
        }
        Ok(bindings)
    }
}

fn keymap_id() -> egui::Id {
    egui::Id::unique("dbear-keymap")
}

pub fn install(ctx: &Context, keys: Bindings) {
    ctx.data_mut(|data| data.insert_temp(keymap_id(), Arc::new(keys)));
}

pub fn bindings(ctx: &Context) -> Arc<Bindings> {
    ctx.data(|data| data.get_temp::<Arc<Bindings>>(keymap_id()))
        .unwrap_or_else(|| Arc::clone(&DEFAULT))
}

#[cfg(test)]
mod tests;

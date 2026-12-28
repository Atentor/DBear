//! TextEdit retains complete strings and clones the stack for explicit SQL
//! edits. Size the native history once per growth class, never per key.
use egui::{
    Context, Id,
    text_edit::TextEditState,
    util::undoer::{Settings, Undoer},
};

const HISTORY_BYTES: usize = 8 * 1024 * 1024;

fn capacity(bytes: usize) -> usize {
    // Two snapshots allow undo after egui commits the current value too.
    // This is a target for retained snapshots, excluding transient copies
    // and the current in-progress edit held by egui.
    (HISTORY_BYTES / bytes.next_power_of_two()).clamp(2, Settings::default().max_undos)
}

#[derive(Default)]
pub(super) struct UndoOwner {
    state: Option<TextEditState>,
    limit: usize,
    deferred_for_redo: bool,
}

impl UndoOwner {
    pub fn text_changed(&mut self) {
        self.deferred_for_redo = false;
    }

    pub fn prepare(&mut self, ctx: &Context, id: Id, text: &str) {
        if self.limit != 0 {
            return;
        }
        self.limit = capacity(text.len());
        if self.limit < Settings::default().max_undos {
            let mut state = TextEditState::load(ctx, id).unwrap_or_default();
            state.set_undoer(Undoer::with_settings(Settings {
                max_undos: self.limit,
                ..Default::default()
            }));
            state.store(ctx, id);
        }
    }

    pub fn remember(&mut self, ctx: &Context, state: &mut TextEditState, text: &str) {
        self.state = Some(state.clone());
        let limit = capacity(text.len());
        if limit >= self.limit || self.deferred_for_redo {
            return;
        }
        // A paste can turn an empty editor into a large script. Rebuild
        // only on growth, carrying forward the most recent undo points.
        let mut old = state.undoer();
        let current = (
            state.cursor.char_range().unwrap_or_default(),
            text.to_owned(),
        );
        if old.has_redo(&current) {
            // Retry only after a mutation. Even checking has_redo needs
            // a full history clone through egui's public API.
            self.deferred_for_redo = true;
            return;
        }
        let mut recent = Vec::with_capacity(limit);
        while recent.len() < limit {
            let previous = recent.last().unwrap_or(&current);
            let Some(snapshot) = old.undo(previous) else {
                break;
            };
            recent.push(snapshot.clone());
        }
        drop(old);
        let mut history = Undoer::with_settings(Settings {
            max_undos: limit,
            ..Default::default()
        });
        for snapshot in recent.into_iter().rev() {
            history.add_undo(&snapshot);
        }
        // Preserve egui's normal idle checkpoint for the edit that crossed
        // the threshold, even if subsequent redraws use the passive view.
        history.feed_state(ctx.input(|i| i.time), &current);
        state.set_undoer(history);
        self.limit = limit;
    }
}

impl Drop for UndoOwner {
    fn drop(&mut self) {
        // Persisted egui states share this stack after a tab disappears.
        if let Some(state) = &mut self.state {
            state.clear_undoer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::text::{CCursor, CCursorRange};

    #[test]
    fn deferred_resize_waits_for_a_mutation_after_undo() {
        let mut owner = UndoOwner::default();
        let ctx = egui::Context::default();
        owner.prepare(&ctx, Id::unique("redo"), "");
        let mut state = TextEditState::default();
        let mut history = state.undoer();
        let large = (CCursorRange::default(), "x".repeat(128 * 1024));
        let small = (CCursorRange::default(), String::new());
        history.add_undo(&large);
        history.add_undo(&small);
        assert!(history.undo(&small).is_some());
        state.set_undoer(history);
        owner.remember(&ctx, &mut state, &large.1);
        assert!(state.undoer().has_redo(&large));
        assert!(owner.deferred_for_redo);

        // Simulate a repaint with a different cursor. Rechecking the
        // stack here would silently remove the redo checkpoint.
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(1))));
        owner.remember(&ctx, &mut state, &large.1);
        assert!(state.undoer().has_redo(&large));
        assert_eq!(owner.limit, 100);
        owner.text_changed();
        owner.remember(&ctx, &mut state, &large.1[1..]);
        assert_eq!(owner.limit, 64);
    }

    #[test]
    fn large_scripts_keep_recent_checkpoints_and_can_redo_through_growth() {
        assert_eq!(capacity(0), 100);
        assert_eq!(capacity(64 * 1024), 100);
        assert_eq!(capacity(64 * 1024 + 1), 64);
        assert_eq!(capacity(1024 * 1024), 8);
        assert_eq!(capacity(10 * 1024 * 1024), 2);

        let mut owner = UndoOwner::default();
        let ctx = egui::Context::default();
        owner.prepare(&ctx, Id::unique("history"), "");
        let mut state = TextEditState::default();
        let mut history = state.undoer();
        let snapshot = |n| (CCursorRange::one(CCursor::new(n)), format!("step {n}"));
        for i in 0..7 {
            history.add_undo(&snapshot(i));
        }
        state.set_undoer(history);
        let text = "á".repeat(1024 * 1024);
        owner.remember(&ctx, &mut state, &text);
        assert_eq!(owner.limit, 4);
        let mut history = state.undoer();
        let mut at = (CCursorRange::default(), text.clone());
        for i in (3..7).rev() {
            at = history.undo(&at).unwrap().clone();
            assert_eq!(at, snapshot(i));
        }
        assert!(history.undo(&at).is_none());
        for i in 4..7 {
            at = history.redo(&at).unwrap().clone();
            assert_eq!(at, snapshot(i));
        }
        assert_eq!(history.redo(&at).unwrap().1, text);
    }
}

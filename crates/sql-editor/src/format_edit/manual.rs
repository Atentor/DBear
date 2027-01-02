//! A manual format is one undoable edit. Large jobs run off the UI thread
//! against a shared snapshot, never against the live buffer.
use super::{Target, editable, mapped_caret};
use crate::{SqlEditor, indent, search::selection_bytes};
use database::Engine;
use egui::{
    Context,
    text::{CCursor, CCursorRange},
};
use std::sync::{Arc, OnceLock, Weak, mpsc};

type Edit = (String, CCursorRange);
const UNCHANGED: &str = "Indentação sem alterações. O texto original foi mantido.";
const UNAVAILABLE: &str = "Indentação indisponível no momento. O texto original foi mantido.";

pub(crate) struct Pending {
    revision: Weak<String>,
    selection: CCursorRange,
    reply: mpsc::Receiver<Option<Edit>>,
}

struct Job {
    source: Arc<String>,
    engine: Engine,
    selection: CCursorRange,
    reply: mpsc::Sender<Option<Edit>>,
    ctx: Context,
}

fn queue() -> &'static mpsc::SyncSender<Job> {
    static QUEUE: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(1);
        let _ = std::thread::Builder::new()
            .name("sql-indent".into())
            .stack_size(8 * 1024 * 1024)
            .spawn(move || {
                for job in rx {
                    let result =
                        std::panic::catch_unwind(|| format(job.engine, &job.source, job.selection))
                            .ok()
                            .flatten();
                    drop(job.source);
                    if job.reply.send(result).is_ok() {
                        job.ctx.request_repaint();
                    }
                }
            });
        tx
    })
}

impl SqlEditor {
    pub fn take_indent_feedback(&mut self) -> Option<&'static str> {
        self.indent_feedback.take()
    }

    pub fn indent_pending(&self) -> bool {
        self.pending_indent.is_some()
    }

    pub(crate) fn start_indent(&mut self, ctx: &Context) {
        if self.indent_pending() || self.text.is_empty() {
            return;
        }
        if self.indent_too_large() {
            self.indent_feedback = Some("Selecione até 4 MiB de SQL para indentar.");
            return;
        }
        if self.text.len() <= indent::AUTO_BYTES {
            if let Some((text, range)) = format(self.engine, &self.text, self.selection) {
                self.move_to(ctx, range, Some(text));
                self.text_changed();
            } else {
                self.indent_feedback = Some(UNCHANGED);
            }
            return;
        }
        let (reply, rx) = mpsc::channel();
        let job = Job {
            source: self.text.snapshot(),
            engine: self.engine,
            selection: self.selection,
            reply,
            ctx: ctx.clone(),
        };
        if queue().try_send(job).is_ok() {
            self.pending_indent = Some(Pending {
                revision: self.text.revision(),
                selection: self.selection,
                reply: rx,
            });
            ctx.request_repaint();
        } else {
            self.indent_feedback = Some(UNAVAILABLE);
        }
    }

    pub(crate) fn poll_indent(&mut self, ctx: &Context, enabled: bool) {
        let Some(pending) = &self.pending_indent else {
            return;
        };
        if enabled
            && pending.selection == self.selection
            && pending.revision.ptr_eq(&self.text.revision())
            && !ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            match pending.reply.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Ok(Some((text, range))) => {
                    if let Some(doc) = &mut self.highlighted {
                        doc.defer_large_replacement(&mut self.brackets, text.len());
                    }
                    self.move_to(ctx, range, Some(text));
                    self.text_changed();
                    ctx.request_repaint();
                }
                Ok(None) => self.indent_feedback = Some(UNCHANGED),
                Err(mpsc::TryRecvError::Disconnected) => self.indent_feedback = Some(UNAVAILABLE),
            }
        }
        self.pending_indent = None;
    }
}

fn format(engine: Engine, source: &str, mut selection: CCursorRange) -> Option<Edit> {
    let eol = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    if selection.is_empty() {
        if source.len() > indent::MAX_BYTES {
            return None;
        }
        let formatted = indent::format_sql(engine, source, eol);
        if formatted == source {
            return None;
        }
        let pos = mapped_caret(source, selection_bytes(source, selection).start, &formatted);
        let cursor = CCursor::new(formatted[..pos].chars().count());
        return Some((formatted, CCursorRange::one(cursor)));
    }
    let range = selection_bytes(source, selection);
    if range.len() > indent::MAX_BYTES
        || engine == Engine::PostgreSql
            && indent::may_have_copy_data(source)
            && database::postgres_sql::check_copy(source).is_err()
        || engine == Engine::Oracle && database::oracle_sql::has_sqlplus_directive(source)
    {
        return None;
    }
    let region = editable(engine, source, range.clone(), Target::Selection, true)?;
    let selected = &source[range.clone()];
    let replacement = indent::format_selection(engine, selected, eol, region.body);
    if replacement == selected {
        return None;
    }
    let start = selection.sorted_cursors()[0].index.0;
    let end = CCursor::new(start + replacement.chars().count());
    if selection.primary.index > selection.secondary.index {
        selection.primary = end;
    } else {
        selection.secondary = end;
    }
    let mut text = source.to_owned();
    text.replace_range(range, &replacement);
    // The selection may exclude LANGUAGE, a delimiter or a neighboring
    // operator. Validate the complete context before committing the edit.
    if !indent::valid_edit(engine, source, &text) {
        return None;
    }
    Some((text, selection))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_results_cannot_replace_the_buffer_or_move_the_caret() {
        let ctx = crate::test_context();
        for cause in ["typing", "cursor", "tab", "engine", "disabled", "failed"] {
            let mut editor = SqlEditor::new("select id from t");
            let (reply, rx) = mpsc::channel();
            editor.pending_indent = Some(Pending {
                revision: editor.text.revision(),
                selection: editor.selection,
                reply: rx,
            });
            if cause != "failed" {
                reply
                    .send(Some(("obsolete".to_owned(), editor.selection)))
                    .unwrap();
            }
            drop(reply);
            match cause {
                "typing" => editor.text.push_str(" where active"),
                "cursor" => editor.restore_selection([1, 2]),
                "tab" => editor.deactivate_view(),
                "engine" => editor.set_engine(Engine::Oracle),
                _ => {}
            }
            let text = editor.text.clone();
            let selection = editor.selection;
            editor.poll_indent(&ctx, cause != "disabled");
            assert!(!editor.indent_pending());
            assert_eq!(editor.text, text, "{cause}");
            assert_eq!(editor.selection, selection);
        }
    }

    #[test]
    fn a_selection_must_not_reinterpret_data_as_code() {
        for (source, snippet) in [
            (
                "DO $$print(  1 )$$ LANGUAGE plpython3u;",
                "DO $$print(  1 )$$",
            ),
            (
                "COPY t FROM STDIN;\nselect  id from t where x=1\n\\.\n",
                "select  id from t where x=1",
            ),
        ] {
            let start = source.find(snippet).unwrap();
            let selection =
                CCursorRange::two(CCursor::new(start), CCursor::new(start + snippet.len()));
            assert!(format(Engine::PostgreSql, source, selection).is_none());
        }
    }
}

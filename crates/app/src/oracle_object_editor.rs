use crate::model::{App, Id, Tab, target_kind};
use database::{Engine, OracleContext};
use dbear_oracle::invalid::{self, CompileStatus, Compiled, Object, Source};
use egui::{RichText, Ui};
use std::sync::{Arc, mpsc};
use theme::Icon;
use ui::{Kind, action, bar, palette};
#[path = "oracle_object_editor/compare.rs"]
mod compare;

struct Pending {
    submitted: Arc<String>,
    result: mpsc::Receiver<Result<Compiled, String>>,
}

pub(crate) struct OracleObjectEditor {
    pub(crate) object: Object,
    pub(crate) context: Option<OracleContext>,
    pending: Option<Pending>,
    confirmation: Option<Arc<String>>,
    comparison: Option<compare::Comparison>,
    status: Option<Result<bool, String>>,
}

impl OracleObjectEditor {
    pub(crate) fn disconnect(&mut self) {
        self.confirmation = None;
        self.comparison = None;
        if self.pending.take().is_some() {
            self.status = Some(Err(
                "Sessão encerrada durante a compilação. Confira o resultado no Oracle.".into(),
            ));
        }
    }
    pub(crate) fn new(object: Object, context: Option<OracleContext>) -> Self {
        Self {
            object,
            context,
            pending: None,
            confirmation: None,
            comparison: None,
            status: None,
        }
    }
}

impl Tab {
    pub(crate) fn recompiling_oracle_object(&self) -> bool {
        self.oracle_editor
            .as_ref()
            .is_some_and(|editor| editor.pending.is_some())
    }

    fn set_object_diagnostics(&mut self, errors: Vec<invalid::Diagnostic>) {
        self.editor.set_compiler_diagnostics(
            errors
                .into_iter()
                .map(|error| sql_editor::CompilerDiagnostic {
                    line: error.line,
                    column: error.column,
                    message: error.message,
                })
                .collect(),
        );
    }

    pub(crate) fn accept_definition(&mut self, sql: String, diagnostics: Vec<invalid::Diagnostic>) {
        let selection = self.editor.selection_indices();
        if self.editor.text != sql {
            self.original = Arc::new(sql);
            self.editor.text = Arc::clone(&self.original).into();
            self.editor.restore_selection(selection);
        } else {
            self.original = self.editor.text.snapshot();
        }
        self.set_object_diagnostics(diagnostics);
    }

    fn finish_oracle_compile(
        &mut self,
        submitted: &str,
        result: Result<Compiled, String>,
    ) -> Option<(Object, CompileStatus)> {
        let editor = self.oracle_editor.as_mut()?;
        let compiled = match result {
            Ok(compiled) => compiled,
            Err(error) => {
                editor.status = Some(Err(error));
                return None;
            }
        };
        let source = compiled.source;
        if editor.object != source.object {
            editor.status = Some(Err(
                "A resposta da compilação pertence a outro objeto.".into()
            ));
            return None;
        }
        let report = if compiled.valid {
            CompileStatus::Valid
        } else {
            CompileStatus::Invalid(
                source
                    .errors
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_else(|| "O Oracle manteve o objeto inválido.".into()),
            )
        };
        let unchanged = self.editor.text == submitted;
        editor.object = source.object.clone();
        editor.status = Some(Ok(compiled.valid));
        if unchanged {
            self.accept_definition(source.sql, source.errors);
        } else {
            self.original = Arc::new(source.sql);
            self.set_object_diagnostics(Vec::new());
        }
        Some((source.object, report))
    }
}

impl App {
    pub(crate) fn open_invalid_source(&mut self, id: Id, source: Source) {
        self.receive_oracle_definition(id, source, true);
    }

    pub(crate) fn receive_oracle_definition(&mut self, id: Id, source: Source, foreground: bool) {
        let Some(conn) = self.connection(Some(id)) else {
            return;
        };
        if let Some(context) = conn
            .live
            .as_ref()
            .map(|l| l.info.context.workspace())
            .or(conn.bound_context.as_ref())
            && let Err(error) = context.check_owner(&source.object.owner)
        {
            self.notice = Some(error);
            return;
        }
        let context = match conn
            .live
            .as_ref()
            .and_then(|l| l.oracle_context.clone())
            .transpose()
        {
            Ok(context) => context,
            Err(error) => {
                self.notice = Some(error);
                return;
            }
        };
        let tab = if let Some(tab) = self.tabs.iter_mut().find(|tab| {
            tab.connection == Some(id)
                && tab.object.is_none()
                && tab.oracle_editor.as_ref().is_some_and(|editor| {
                    editor.object == source.object && editor.context == context
                })
        }) {
            if !tab.dirty()
                && !tab.recompiling_oracle_object()
                && (foreground || Some(tab.id) != self.active)
            {
                tab.oracle_editor.as_mut().unwrap().status = None;
                tab.accept_definition(source.sql, source.errors);
            }
            tab
        } else {
            let obj = &source.object;
            let tab = self.push_tab(
                format!("{} {}.{}", obj.kind, obj.owner, obj.name),
                source.sql,
                Some(id),
                None,
            );
            tab.oracle_editor = Some(Box::new(OracleObjectEditor::new(source.object, context)));
            tab.set_object_diagnostics(source.errors);
            tab
        };
        let tab_id = tab.id;
        if foreground {
            self.activate(Some(tab_id));
        } else {
            self.schedule_workspace();
        }
    }

    pub(crate) fn can_recompile_oracle_object(&self) -> bool {
        let Some(tab) = self.tab() else { return false };
        let Some(editor) = &tab.oracle_editor else {
            return false;
        };
        self.dialog.is_none()
            && (tab.object.is_none() || tab.available_object_script())
            && editor.pending.is_none()
            && editor.confirmation.is_none()
            && editor.comparison.is_none()
            && !tab.editor.text.trim().is_empty()
            && (invalid::supports_definition_edit(&editor.object.kind) || !tab.dirty())
            && self.connection(tab.connection).is_some_and(|c| {
                c.profile.engine == Engine::Oracle
                    && c.live
                        .as_ref()
                        .is_some_and(|live| !live.reading_inspector_definition(tab.id))
            })
            && !self.tabs.iter().any(|t| {
                t.connection == tab.connection
                    && (t.recompiling_invalid_objects()
                        || t.id != tab.id
                            && t.oracle_editor.as_ref().is_some_and(|other| {
                                other.pending.is_some()
                                    && other.object == editor.object
                                    && other.context == editor.context
                            }))
            })
    }

    pub(crate) fn recompile_oracle_object(&mut self) {
        if !self.can_recompile_oracle_object() {
            return;
        }
        let tab = self.tab().unwrap();
        let sql = tab.editor.text.snapshot();
        if self
            .connection(tab.connection)
            .is_some_and(|c| c.profile.production)
        {
            self.tab_mut()
                .unwrap()
                .oracle_editor
                .as_mut()
                .unwrap()
                .confirmation = Some(sql);
        } else {
            self.start_oracle_compile(sql);
        }
    }

    fn start_oracle_compile(&mut self, submitted: Arc<String>) {
        if !self.can_recompile_oracle_object() {
            return;
        }
        let tab = self.tab().unwrap();
        let editor = tab.oracle_editor.as_ref().unwrap();
        let conn = self.connection(tab.connection).unwrap();
        if conn.profile.read_only {
            self.notice = Some(crate::model::admin::READ_ONLY.into());
            return;
        }
        let started = (|| -> Result<Pending, String> {
            if *submitted != tab.editor.text {
                return Err("O texto mudou. Confira a definição antes de recompilar.".into());
            }
            let current = conn
                .live
                .as_ref()
                .unwrap()
                .oracle_context
                .clone()
                .transpose()?;
            if current != editor.context {
                return Err(
                    "O contexto da sessão Oracle mudou. Reabra o objeto no contexto desejado."
                        .into(),
                );
            }
            let password = conn.password_source()?;
            let target = editor.object.clone();
            let profile = conn.worker_profile();
            let original = Arc::clone(&tab.original);
            let sql = Arc::clone(&submitted);
            let ctx = self.ctx.clone();
            let (send, result) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("dbear-oracle-compile".into())
                .spawn(move || {
                    let run = || {
                        let password = password()?;
                        invalid::compile_definition(
                            &profile, &password, current, &target, &original, &sql,
                        )
                    };
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run))
                        .unwrap_or_else(|_| {
                            Err(
                                "A recompilação foi interrompida. Confira o objeto no Oracle."
                                    .into(),
                            )
                        });
                    let _ = send.send(result);
                    ctx.request_repaint();
                })
                .map_err(|e| format!("Falha ao iniciar a recompilação. {e}"))?;
            Ok(Pending { submitted, result })
        })();
        let editor = self.tab_mut().unwrap().oracle_editor.as_mut().unwrap();
        match started {
            Ok(job) => {
                editor.pending = Some(job);
                editor.status = None;
            }
            Err(message) => editor.status = Some(Err(message)),
        }
        self.ctx.request_repaint();
    }

    pub(crate) fn poll_oracle_object_editors(&mut self) {
        let mut completed = Vec::new();
        for tab in &mut self.tabs {
            let Some(editor) = &mut tab.oracle_editor else {
                continue;
            };
            editor.poll_comparison();
            let Some(job) = &editor.pending else { continue };
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("A tarefa terminou sem resposta. Confira o objeto no Oracle.".into())
                }
            };
            let submitted = editor.pending.take().unwrap().submitted;
            let context = editor.context.clone();
            if let Some((object, status)) = tab.finish_oracle_compile(&submitted, result)
                && let Some(connection) = tab.connection
            {
                completed.push((connection, context, object, status));
            }
        }
        for (connection, context, object, status) in completed {
            self.mark_oracle_object_compiled(connection, context.as_ref(), &object, status);
            if self
                .connection(Some(connection))
                .and_then(|c| c.live.as_ref())
                .is_some_and(|live| {
                    live.oracle_context.as_ref().map(Result::as_ref).transpose()
                        == Ok(context.as_ref())
                })
            {
                self.refresh(connection);
            }
            self.schedule_workspace();
        }
    }

    pub(crate) fn oracle_object_toolbar(&mut self, ui: &mut Ui) {
        let Some(tab) = self.tab() else { return };
        let Some(editor) = &tab.oracle_editor else {
            return;
        };
        let Some(conn) = self.connection(tab.connection) else {
            return;
        };
        let conn_id = conn.id;
        let p = palette(ui);
        let dirty = tab.dirty();
        let online = conn.live.is_some();
        let editable = invalid::supports_definition_edit(&editor.object.kind);
        let inside_object = tab.object_script_page();
        let reading = conn
            .live
            .as_ref()
            .is_some_and(|live| live.reading_inspector_definition(tab.id));
        let mut revert = false;
        let mut compare = false;
        let mut reconnect = false;
        let (message, color) = if reading {
            ("Carregando script…", p.muted)
        } else if editor.pending.is_some() {
            ("Recompilando…", p.muted)
        } else if let Some(Err(error)) = &editor.status {
            (error.as_str(), p.danger)
        } else if !editable && dirty {
            (
                "Este tipo permite recompilar apenas a definição salva no Oracle.",
                p.warning,
            )
        } else if let Some(Ok(valid)) = &editor.status {
            match (*valid, dirty) {
                (true, false) => ("Válido · Recompilado", p.accent),
                (false, false) => ("Inválido · Recompilado com erros", p.danger),
                (true, true) => ("Válido no Oracle · Alterações pendentes", p.warning),
                (false, true) => ("Inválido no Oracle · Alterações pendentes", p.warning),
            }
        } else if !editable {
            ("A recompilação usa a definição salva no Oracle.", p.muted)
        } else if dirty {
            ("Alterações pendentes de recompilação", p.warning)
        } else {
            ("", p.muted)
        };
        if !inside_object || !online || !message.is_empty() || editable {
            bar(ui, 35., 8., p.surface, |ui| {
                if !inside_object {
                    ui.label(RichText::new(tab.display_name()).strong());
                    ui::spacer(ui);
                }
                if !online {
                    reconnect = ui
                        .add_enabled_ui(conn.connecting.is_none(), |ui| {
                            action(ui, Icon::Plug, "Conectar", Kind::Plain)
                        })
                        .inner
                        .clicked();
                }
                if inside_object && dirty && editor.pending.is_none() && !reading {
                    revert = action(ui, Icon::Undo2, "Reverter rascunho", Kind::Plain).clicked();
                }
                if online && editable && !reading && editor.pending.is_none() {
                    if editor.comparison.is_none() {
                        compare = ui
                            .button("Comparar…")
                            .on_hover_text(
                                "Ver original, rascunho e definição atual do Oracle lado a lado.",
                            )
                            .clicked();
                    } else if matches!(&editor.comparison, Some(compare::Comparison::Loading(_))) {
                        ui::busy(ui);
                        ui.label("Lendo definição…");
                    }
                }
                if reading || editor.pending.is_some() {
                    ui::busy(ui);
                }
                if !message.is_empty() {
                    ui.add(egui::Label::new(RichText::new(message).color(color)).truncate())
                        .on_hover_text(message);
                }
            });
        }
        if let Some(sql) = &editor.confirmation {
            let mut approved = false;
            let modal = ui::dialog(
                ui.ctx(),
                ui.scope_id().with(("oracle-compile-confirm", tab.id)),
                510.,
                |ui| {
                    ui.heading("Recompilar em produção?");
                    ui.label(format!(
                        "{} · {}:{} / {} {}",
                        conn.profile.name,
                        conn.profile.host,
                        conn.profile.port,
                        target_kind(&conn.profile),
                        conn.profile.database
                    ));
                    ui.strong(tab.display_name());
                    egui::ScrollArea::both().max_height(175.).show(ui, |ui| {
                        ui.monospace(sql.as_str());
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if action(ui, Icon::Play, "Recompilar", Kind::Danger).clicked() {
                            approved = true;
                            ui.close();
                        }
                        if action(ui, Icon::X, "Voltar", Kind::Plain).clicked() {
                            ui.close();
                        }
                    });
                },
            );
            if approved || modal.should_close() {
                let sql = self
                    .tab_mut()
                    .unwrap()
                    .oracle_editor
                    .as_mut()
                    .unwrap()
                    .confirmation
                    .take()
                    .unwrap();
                if approved {
                    self.start_oracle_compile(sql);
                }
            }
        }
        if reconnect {
            self.connect(conn_id);
        }
        if compare {
            self.compare_definition();
        }
        self.show_definition_comparison(ui);
        if revert {
            self.revert_object_script();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (App, Source) {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![database::Profile {
                    engine: Engine::Oracle,
                    ..Default::default()
                }],
                ..Default::default()
            }),
        );
        app.settings_writer = None;
        let source = Source {
            object: Object {
                owner: "OUTRO".into(),
                name: "P".into(),
                kind: "PROCEDURE".into(),
                id: 7,
            },
            sql: "CREATE OR REPLACE PROCEDURE \"OUTRO\".\"P\" AS\nBEGIN\n  ausente;\nEND;".into(),
            errors: vec![invalid::Diagnostic {
                line: 3,
                column: 3,
                message: "PLS-00201".into(),
            }],
        };
        (app, source)
    }

    #[test]
    fn production_confirmation_is_bound_to_the_draft_and_stored_only_types_block_changed_ddl() {
        let (mut app, mut source) = fixture();
        let connection = &mut app.connections[0];
        let id = connection.id;
        connection.profile.production = true;
        connection.connecting = Some(crate::provider::Session::with_catalog(database::Catalog {
            engine: Engine::Oracle,
            default_schema: source.object.owner.clone(),
            ..Default::default()
        }));
        app.poll();
        app.open_invalid_source(id, source.clone());
        assert!(app.can_recompile_oracle_object());
        app.recompile_oracle_object();
        assert!(!app.can_recompile_oracle_object());
        let tab = app.tab_mut().unwrap();
        assert!(!tab.recompiling_oracle_object());
        let confirmed = tab
            .oracle_editor
            .as_mut()
            .unwrap()
            .confirmation
            .take()
            .unwrap();
        assert_eq!(confirmed.as_str(), tab.editor.text);
        tab.editor.text.push_str("\n-- outra versão");
        app.start_oracle_compile(confirmed);
        let tab = app.tab().unwrap();
        assert!(!tab.recompiling_oracle_object());
        assert!(
            matches!(&tab.oracle_editor.as_ref().unwrap().status, Some(Err(e)) if e.contains("texto mudou"))
        );
        source.object.kind = "MATERIALIZED VIEW".into();
        app.open_invalid_source(id, source);
        assert!(app.can_recompile_oracle_object());
        app.tab_mut()
            .unwrap()
            .editor
            .text
            .push_str("\n-- alteração local");
        assert!(!app.can_recompile_oracle_object());
    }

    #[test]
    fn reopen_preserves_draft_and_success_preserves_edits_made_during_compile() {
        let (mut app, mut source) = fixture();
        let profile = app.connections[0].id;
        app.open_invalid_source(profile, source.clone());
        let first = app.tab().unwrap();
        let id = first.id;
        assert_eq!(first.connection, Some(profile));
        assert!(!first.sql_tab() && first.oracle_editor.is_some());
        assert_eq!(first.name, "PROCEDURE OUTRO.P");
        let offset = source.sql.find("ausente").unwrap();
        assert_eq!(first.editor.selection_indices(), [offset; 2]);
        let submitted = source.sql.replace("ausente", "NULL");
        let draft = format!("{submitted}\n-- próxima alteração");
        app.tab_mut().unwrap().editor.text = draft.as_str().into();
        app.open_invalid_source(profile, source.clone());
        assert_eq!(app.active, Some(id));
        assert_eq!(app.tabs.len(), 1);
        source.sql = submitted.clone();
        source.errors.clear();
        let tab = app.tab_mut().unwrap();
        let report = tab.finish_oracle_compile(
            &submitted,
            Ok(Compiled {
                source,
                valid: true,
            }),
        );
        assert_eq!(report.unwrap().1, CompileStatus::Valid);
        assert_eq!(tab.editor.text, draft);
        assert_eq!(tab.original.as_str(), submitted);
        assert!(tab.dirty());
    }

    #[test]
    fn compile_error_keeps_draft_and_confirmed_invalid_definition_marks_its_position() {
        let (mut app, mut source) = fixture();
        let profile = app.connections[0].id;
        app.open_invalid_source(profile, source.clone());
        let tab = app.tab_mut().unwrap();
        let submitted = source.sql.replace("ausente", "outra");
        tab.editor.text = submitted.as_str().into();
        tab.finish_oracle_compile(&submitted, Err("ORA-01031".into()));
        assert!(tab.dirty());
        assert_eq!(tab.original.as_str(), source.sql);
        assert_eq!(tab.editor.text, submitted);
        source.sql.clone_from(&submitted);
        let offset = submitted.find("outra").unwrap();
        let (_, status) = tab
            .finish_oracle_compile(
                &submitted,
                Ok(Compiled {
                    source,
                    valid: false,
                }),
            )
            .unwrap();
        assert_eq!(status, CompileStatus::Invalid("PLS-00201".into()));
        assert_eq!(tab.editor.selection_indices(), [offset; 2]);
        assert!(!tab.dirty());
    }
}

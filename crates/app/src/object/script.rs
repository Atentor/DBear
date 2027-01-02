use super::*;
use crate::designer::definition::ddl_text;
use crate::oracle_object_editor::OracleObjectEditor;
use database::Engine;
use dbear_oracle::invalid::{Object, Source};
use explorer::Target;
use std::time::Instant;

impl Tab {
    pub(super) fn clear_object_script(&mut self) {
        if !self.original.is_empty() {
            self.accept_definition(String::new(), Vec::new());
        }
        self.oracle_editor = None;
    }

    pub(crate) fn object_script_page(&self) -> bool {
        self.object
            .as_ref()
            .is_some_and(|object| object.page == Page::Script)
            && self.design.is_none()
    }

    pub(crate) fn available_object_script(&self) -> bool {
        self.object_script_page() && self.object.as_ref().is_some_and(|o| !o.missing)
    }

    pub(crate) fn finish_object_script(&mut self, result: &mut QueryResult) -> bool {
        let applied = !result.read_query && self.object.as_ref().unwrap().script_applied;
        self.output = match ddl_text(result) {
            Ok(sql) => {
                self.accept_definition(sql, Vec::new());
                Output::Idle
            }
            Err(error) => Output::Error(error),
        };
        applied
    }
}

impl App {
    pub(super) fn load_object_script(&mut self) {
        let Some(tab) = self
            .tab()
            .filter(|tab| tab.object_script_page() && !tab.running() && !tab.compiling_oracle())
        else {
            return;
        };
        if tab.dirty() {
            self.notice =
                Some("Aplique ou reverta o rascunho antes de recarregar o script.".into());
            return;
        }
        let id = tab.connection.unwrap();
        if tab.object.as_ref().unwrap().missing {
            self.refresh(id);
            return;
        }
        if !self.connect(id) {
            return;
        }
        let tab = self.tab().unwrap();
        let oid = tab.id;
        let object = tab.object.as_ref().unwrap();
        if let Some((_, sql)) = object.spec.editable_script_query() {
            let tab = self.tab_mut().unwrap();
            tab.retrying = false;
            tab.object.as_mut().unwrap().script_applied = false;
            tab.output = Output::Waiting { sql, script: false };
        } else if let Some(live) = self.connection(Some(id)).and_then(|c| c.live.as_ref()) {
            let outcome = match object.spec.target(&live.catalog) {
                Some(Target::Object(owner, unit)) => {
                    self.read_inspector_definition(id, oid, Object::from_catalog(owner, unit))
                }
                _ => Err("Objeto indisponível. Atualize o catálogo da conexão.".into()),
            };
            self.tab_mut().unwrap().output = outcome.err().map_or(Output::Idle, Output::Error);
        }
        self.ctx.request_repaint();
    }

    pub(crate) fn receive_inspector_definition(
        &mut self,
        connection: Id,
        id: Id,
        object: Object,
        result: Result<Source, String>,
    ) {
        let Some(live) = self
            .connection(Some(connection))
            .and_then(|c| c.live.as_ref())
        else {
            return;
        };
        let context = live.oracle_context.clone().transpose();
        let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.id == id && t.connection == Some(connection))
        else {
            return;
        };
        let Some(Target::Object(owner, unit)) = tab
            .object
            .as_ref()
            .and_then(|o| (!o.missing).then(|| o.spec.target(&live.catalog)).flatten())
        else {
            return;
        };
        if object != Object::from_catalog(owner, unit) || tab.dirty() || tab.compiling_oracle() {
            return;
        }
        let tab = self.tabs.iter_mut().find(|t| t.id == id).unwrap();
        match result.and_then(|source| Ok((source, context?))) {
            Ok((source, context)) if source.object == object => {
                tab.oracle_editor = Some(Box::new(OracleObjectEditor::new(source.object, context)));
                tab.accept_definition(source.sql, source.errors);
            }
            Ok(_) => {}
            Err(error) if tab.object_script_page() => tab.output = Output::Error(error),
            Err(error) => self.notice = Some(error),
        }
        self.schedule_workspace();
    }

    pub(crate) fn can_apply_object_script(&self) -> bool {
        self.dialog.is_none()
            && self.tab().is_some_and(|tab| {
                tab.available_object_script()
                    && !tab.original.is_empty()
                    && tab.dirty()
                    && !tab.running()
                    && self.connection(tab.connection).is_some_and(|conn| {
                        matches!(
                            conn.profile.engine,
                            Engine::PostgreSql | Engine::MySql | Engine::SqlServer
                        ) && conn.live.as_ref().is_some_and(|live| !live.busy())
                    })
            })
    }

    pub(crate) fn apply_object_script(&mut self, approved: Option<(Id, Id, &str)>) {
        if self.tab().is_some_and(|tab| tab.oracle_editor.is_some()) {
            if approved.is_none() {
                self.recompile_oracle_object();
            }
            return;
        }
        if !self.can_apply_object_script() {
            return;
        }
        let tab = self.tab().unwrap();
        let tab_id = tab.id;
        let connection = tab.connection.unwrap();
        let sql = tab.editor.text.to_string();
        let conn = self.connection(Some(connection)).unwrap();
        if conn.profile.read_only {
            self.notice = Some(crate::model::admin::READ_ONLY.into());
            return;
        }
        if let Some(expected) = approved {
            if expected != (tab_id, connection, sql.as_str()) {
                self.notice = Some(
                    "O script ou o destino mudou. Revise a alteração e aplique novamente.".into(),
                );
                return;
            }
        } else if conn.profile.production {
            self.dialog = Some(Dialog::ConfirmWrite {
                origin: conn.live.as_ref().map(|l| l.info.context.clone()),
                warning: "Ambiente de produção. Confira o objeto e o script a aplicar.",
                tab: tab_id,
                connection,
                sql,
                script: false,
            });
            return;
        }
        let spec = &tab.object.as_ref().unwrap().spec;
        let Some((oid, query)) = spec.editable_script_query() else {
            return;
        };
        let command = Command::ReplaceDefinition {
            sql,
            original: tab.original.clone(),
            query,
            schema: spec.owner().unwrap().to_owned(),
            oid,
        };
        let conn = self
            .connections
            .iter_mut()
            .find(|c| c.id == connection)
            .unwrap();
        let live = conn.live.as_mut().unwrap();
        let sent = live.send_user(tab_id, command, conn.profile.autocommit);
        if sent.is_ok() {
            live.running = Some(tab_id);
        }
        let tab = self.tab_mut().unwrap();
        tab.editor.dismiss_completion();
        tab.object.as_mut().unwrap().script_applied = sent.is_ok();
        tab.output = sent.map_or_else(Output::Error, |()| Output::Running(Instant::now()));
        self.ctx.request_repaint();
    }

    pub(crate) fn revert_object_script(&mut self) {
        let tab = self.tab_mut().unwrap();
        tab.editor.text = tab.original.clone().into();
        tab.output = Output::Idle;
        tab.object.as_mut().unwrap().script_applied = false;
        self.schedule_workspace();
    }

    pub(super) fn object_script_workspace(&mut self, ui: &mut Ui) {
        let tab = self.tab().unwrap();
        let conn = self.connection(tab.connection).unwrap();
        let p = palette(ui);
        let online = conn.live.is_some();
        let connecting = conn.connecting.is_some();
        let reading = conn
            .live
            .as_ref()
            .is_some_and(|live| live.reading_inspector_definition(tab.id));
        let loaded = !tab.original.is_empty();
        let oracle = conn.profile.engine == Engine::Oracle;
        let busy = tab.running() || reading || connecting;
        let dirty = tab.dirty();
        let applied = tab.object.as_ref().unwrap().script_applied;
        let mut reload = false;
        let mut revert = false;
        if (!oracle || !loaded)
            && (busy
                || !online
                || !loaded
                || dirty
                || applied && matches!(tab.output, Output::Idle))
        {
            bar(ui, 35., 8., p.surface, |ui| {
                if busy {
                    ui::busy(ui);
                    ui.weak(if applied {
                        "Aplicando…"
                    } else {
                        "Carregando script…"
                    });
                } else if !online {
                    reload = action(ui, Icon::Plug, "Conectar", Kind::Plain).clicked();
                } else if !loaded {
                    reload = action(ui, Icon::RefreshCw, "Carregar script", Kind::Plain).clicked();
                } else if dirty {
                    ui.colored_label(p.warning, "Alterações pendentes");
                } else if applied && matches!(tab.output, Output::Idle) {
                    ui.colored_label(p.accent, "Definição aplicada");
                }
                if dirty && !busy {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        revert =
                            action(ui, Icon::Undo2, "Reverter rascunho", Kind::Plain).clicked();
                    });
                }
            });
        }
        if let Output::Error(error) = &tab.output {
            bar(ui, 34., 8., p.subtle, |ui| {
                ui.add(egui::Label::new(RichText::new(error).color(p.danger)).truncate())
                    .on_hover_text(error);
            });
        }
        if reload {
            if !online && loaded {
                self.connect(self.tab().unwrap().connection.unwrap());
            } else {
                self.load_object_script();
            }
        }
        if revert {
            self.revert_object_script();
        }
        if oracle && loaded {
            self.oracle_object_toolbar(ui);
        }
        if loaded {
            self.script_workspace(ui);
        }
    }
}

//! User-invoked SQL tools. Drafts stay in memory. Persistent personal history
//! is opt-in for each saved profile and never contains rendered bind values.
use super::{App, Dialog, Id, Output, Tab, Transaction, activity, parameters};
use database::{Engine, SessionContext, oracle_sql::Kind};
use settings::{SavedSql, SqlLibrary};
use std::{sync::Arc, time::Instant};
#[path = "workbench/catalog.rs"]
mod catalog;
#[path = "workbench/project.rs"]
mod project;
#[path = "workbench/revisions.rs"]
mod revisions;
#[path = "workbench/transaction.rs"]
mod transaction;

pub(super) struct Draft {
    pub connection: Option<Id>,
    name: String,
    text: Arc<String>,
    selection: [usize; 2],
}

#[derive(Default)]
struct Search {
    needle: String,
    failures: bool,
    favorites: bool,
    slow_ms: u64,
}

struct Preview {
    original: Arc<String>,
    formatted: String,
}

struct Steps {
    session: SessionContext,
    source: Arc<String>,
    parts: Vec<(usize, std::ops::Range<usize>)>,
    index: usize,
    sent: Option<Instant>,
    before: Transaction,
    autocommit: bool,
    engine: Engine,
    stopped: bool,
    report: String,
    pending_dml: Vec<usize>,
}

enum Tool {
    Join(Box<catalog::Join>),
    Project(Box<project::Search>),
    Revisions(Box<revisions::Revisions>),
    Transaction(transaction::Review),
    History(Search),
    Format(Preview),
    Steps(Steps),
}

pub struct Panel {
    tab: Id,
    connection: Option<Id>,
    tool: Tool,
}

impl App {
    pub(super) fn retain_closed_sql(&mut self, index: usize) {
        let tab = &self.tabs[index];
        if !tab.sql_tab()
            || tab.detached
            || tab.generated_sql.is_some()
            || tab.editor.text.is_empty()
            || tab.editor.text.len() > 4 * 1024 * 1024
        {
            return;
        }
        self.closed_drafts.push_front(Draft {
            connection: tab.connection,
            name: tab.display_name().to_string(),
            text: tab.editor.text.snapshot(),
            selection: tab.editor.selection_indices(),
        });
        let mut bytes = 0;
        self.closed_drafts.truncate(20);
        self.closed_drafts.retain(|draft| {
            bytes += draft.text.len();
            bytes <= 8 * 1024 * 1024
        });
    }

    fn reopen_sql(&mut self) {
        if let Some(draft) = self.closed_drafts.pop_front() {
            let tab = self.push_tab_with_original(
                format!("{} · Recuperado", draft.name),
                draft.text,
                Arc::default(),
                draft.connection,
                None,
            );
            tab.editor.restore_selection(draft.selection);
            let id = tab.id;
            self.focus_tab(Some(id));
        }
    }

    fn open_tool(&mut self, tool: Tool) {
        if let Some(t) = self.tab().filter(|t| t.script_editor()) {
            self.dialog = Some(Dialog::SqlWorkbench(Box::new(Panel {
                tab: t.id,
                connection: t.connection,
                tool,
            })));
        }
    }

    pub(crate) fn open_history_tools(&mut self) {
        self.open_tool(Tool::History(Search::default()));
    }

    pub(crate) fn sql_workbench_menu(&mut self, ui: &mut egui::Ui) {
        if let Some(path) = self.tab().and_then(|t| t.path.clone())
            && ui.button("Comparar revisões Git…").clicked()
        {
            ui.close();
            self.open_tool(Tool::Revisions(Box::new(revisions::Revisions::open(
                ui.ctx(),
                path,
            ))));
            return;
        }
        if self.project_menu(ui) {
            return;
        }
        if ui
            .add_enabled(
                !self.closed_drafts.is_empty(),
                egui::Button::new("Reabrir última consulta fechada"),
            )
            .clicked()
        {
            ui.close();
            self.reopen_sql();
            return;
        }
        let Some(tab) = self.tab().filter(|t| t.sql_tab()) else {
            return;
        };
        let conn = self.connection(tab.connection);
        let idle = !tab.running() && !tab.grid.dirty();
        let connected = conn.is_some_and(|c| c.live.is_some());
        if ui.add_enabled(connected && idle,egui::Button::new("Sugerir JOIN por chave estrangeira…"))
            .on_hover_text("Posicione o cursor após a tabela ou JOIN. Consulta o catálogo em uma sessão auxiliar.")
            .clicked() {
            ui.close();
            match catalog::Join::new(tab,conn.unwrap(),ui.ctx()) {
                Ok(panel)=>self.open_tool(Tool::Join(Box::new(panel))),
                Err(e)=>self.notice=Some(e),
            }
            return;
        }
        if ui
            .add_enabled(
                connected,
                egui::Button::new("Transação, sessões e savepoints…"),
            )
            .clicked()
        {
            ui.close();
            self.open_transaction_review();
            return;
        }
        if ui
            .add_enabled(idle && connected, egui::Button::new("Executar por etapas…"))
            .on_disabled_hover_text("Conecte o perfil e conclua a operação atual.")
            .clicked()
        {
            ui.close();
            match Steps::new(tab, conn.unwrap()) {
                Ok(steps) => self.open_tool(Tool::Steps(steps)),
                Err(reason) => self.notice = Some(reason),
            }
        } else if ui
            .add_enabled(idle, egui::Button::new("Formatar SQL com prévia…"))
            .clicked()
        {
            ui.close();
            let engine = conn.map_or(Engine::PostgreSql, |c| c.profile.engine);
            let original = tab.editor.text.snapshot();
            match sql_editor::format_sql(engine, &original) {
                Ok(formatted) => self.open_tool(Tool::Format(Preview {
                    original,
                    formatted,
                })),
                Err(reason) => self.notice = Some(reason),
            }
        } else if ui.button("Histórico e trechos SQL…").clicked() {
            ui.close();
            self.open_history_tools();
        }
    }

    pub(crate) fn sql_workbench(&mut self, ctx: &egui::Context) {
        let Some(Dialog::SqlWorkbench(mut panel)) = self.dialog.take() else {
            return;
        };
        if self
            .tab()
            .is_none_or(|tab| tab.id != panel.tab || tab.connection != panel.connection)
        {
            self.notice = Some("A aba ou o destino mudou. Abra a ferramenta novamente.".into());
            return;
        }
        let mut close = false;
        let mut running = false;
        let modal = ui::dialog(ctx, egui::Id::unique("sql-tools"), 780., |ui| {
            if let Some(c) = self.connection(panel.connection) {
                theme::color_profile(ui, c.profile.accent);
                ui.weak(format!("{} · {}", c.profile.name, c.profile.database));
            }
            let max = (ui::dialog_body_height(ctx) - 150.).max(78.);
            match &mut panel.tool {
                Tool::Join(join) => {
                    close = join.show(self, ui, panel.connection, max);
                }
                Tool::Revisions(revisions) => revisions.show(ui, max),
                Tool::Project(project) => {
                    close = project.show(self, ui, panel.connection, max);
                }
                Tool::Transaction(review) => {
                    close = review.show(self, ui, panel.connection, max);
                }
                Tool::Format(preview) => {
                    heading(ui, "Formatar SQL");
                    ui.weak("Revise o script. O formato preserva literais, comentários e corpos de rotinas.");
                    sql_preview(ui, &preview.formatted, max);
                    if preview.formatted == *preview.original {
                        ui.weak("Nenhuma mudança de formatação.");
                    } else if ui::action(
                        ui,
                        theme::Icon::Check,
                        "Aplicar no editor",
                        ui::Kind::Primary,
                    )
                    .clicked()
                    {
                        let t = self.tab_mut().unwrap();
                        if t.editor.text == preview.original.as_str() && !t.running() {
                            t.editor.text = std::mem::take(&mut preview.formatted).into();
                            t.editor.request_focus();
                            self.schedule_workspace();
                        } else {
                            self.notice = Some(
                                "O texto da consulta mudou. Confira a prévia novamente.".into(),
                            );
                        }
                        close = true;
                    }
                }
                Tool::History(search) => {
                    close = self.history_panel(ui, panel.connection, search, max)
                }
                Tool::Steps(steps) => {
                    steps.show(self, ui, max);
                    running = steps.sent.is_some();
                }
            }
            if !running {
                ui.separator();
                if ui.button("Fechar").clicked() {
                    close = true;
                }
            }
        });
        if running || (!close && !modal.should_close()) {
            self.dialog = Some(Dialog::SqlWorkbench(panel));
        }
    }

    fn history_panel(
        &mut self,
        ui: &mut egui::Ui,
        connection: Option<Id>,
        search: &mut Search,
        max: f32,
    ) -> bool {
        heading(ui, "Histórico e trechos SQL");
        let scope = self
            .connection(connection)
            .filter(|c| c.saved && settings::private_available())
            .map(|c| parameters::scope(&c.profile));
        let mut temp = SqlLibrary::default();
        let lib = if let Some(key) = &scope {
            self.sql_libraries.entry(key.clone()).or_default()
        } else {
            &mut temp
        };
        let mut changed = false;
        if scope.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.label("Guardar histórico");
                for (days, label) in [
                    (0, "Não"),
                    (1, "1 dia"),
                    (7, "7 dias"),
                    (30, "30 dias"),
                    (90, "90 dias"),
                ] {
                    changed |= ui.selectable_value(&mut lib.days, days, label).changed();
                }
                if ui.button("Limpar histórico").clicked() {
                    lib.entries.retain(|r| r.favorite);
                    self.history.retain(|r| r.connection != connection);
                    changed = true;
                }
                if let Some(key) = scope.as_deref()
                    && ui.button("Limpar parâmetros deste perfil").clicked()
                {
                    parameters::clear_values(&mut self.parameter_values, key);
                    changed = true;
                }
            });
            ui.weak("A conta do sistema protege o histórico local. Favoritos ficam salvos até a remoção. Literais digitados no SQL também são salvos.");
        } else {
            ui.weak(if settings::private_available() {
                "Histórico em memória. Para guardar favoritos, salve o perfil."
            } else {
                "Histórico e parâmetros apenas em memória. Desbloqueie o cofre do sistema e reabra o DBear para recuperar os dados salvos."
            });
            if ui.button("Limpar histórico desta conexão").clicked() {
                self.history.retain(|r| r.connection != connection);
            }
        }
        activity::trim(lib);
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut search.needle)
                    .hint_text("Pesquisar SQL ou objeto")
                    .desired_width(238.),
            );
            ui.checkbox(&mut search.failures, "Erros");
            ui.checkbox(&mut search.favorites, "Favoritos");
            ui.label("Duração mínima");
            ui.add(egui::DragValue::new(&mut search.slow_ms).suffix(" ms"));
        });
        let mut toggle = None;
        let mut open = None;
        let mut insert = None;
        if scope.is_some()
            && let Some(tab) = self.tabs.iter().find(|t| Some(t.id) == self.active)
        {
            let selected = tab.editor.current_sql();
            if !selected.is_empty()
                && selected.len() <= 256 * 1024
                && !lib.entries.iter().any(|s| s.favorite && s.sql == selected)
                && ui
                    .button("Salvar seleção ou comando atual nos favoritos")
                    .clicked()
            {
                toggle = Some(SavedSql {
                    sql: selected,
                    timestamp: activity::now(),
                    duration_ms: 0,
                    summary: "Trecho SQL".into(),
                    favorite: false,
                });
            }
        }
        ui.separator();
        let needle = search.needle.to_lowercase();
        egui::ScrollArea::vertical().max_height(max).show(ui, |ui| {
            let recent = self
                .history
                .iter()
                .filter(|e| e.connection == connection)
                .map(|e| e.view())
                .filter(|e| {
                    !lib.entries
                        .iter()
                        .any(|r| r.timestamp == e.timestamp && r.sql == e.sql)
                });
            let mut found = 0;
            for row in recent.chain(lib.entries.iter().map(activity::SqlView::from)) {
                if search.favorites && !row.favorite
                    || search.failures
                        && !["Erro", "Sessão perdida", "Cancelado"]
                            .iter()
                            .any(|k| row.summary.contains(k))
                    || row.duration_ms < search.slow_ms
                    || !needle.is_empty() && !row.sql.to_lowercase().contains(&needle)
                {
                    continue;
                }
                found += 1;
                ui.push_id(found, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        if scope.is_some()
                            && ui
                                .button(if row.favorite {
                                    "Desfavoritar"
                                } else {
                                    "Favoritar"
                                })
                                .clicked()
                        {
                            toggle = Some(row.stored());
                        }
                        if ui.button("Abrir").clicked() {
                            open = Some(row.sql.to_owned());
                        }
                        if ui.button("Inserir").clicked() {
                            insert = Some(row.sql.to_owned());
                        }
                        ui.weak(format!(
                            "{} · há {} min",
                            row.summary,
                            activity::now().saturating_sub(row.timestamp) / 60000
                        ));
                    });
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(row.sql.chars().take(250).collect::<String>())
                                .monospace(),
                        )
                        .truncate(),
                    )
                    .on_hover_ui(|ui| {
                        ui.label(row.sql.chars().take(2000).collect::<String>());
                    });
                    ui.separator();
                });
            }
            if found == 0 {
                ui.weak("Nenhuma consulta encontrada.");
            }
        });
        if let Some(mut choice) = toggle {
            let favorite_bytes: usize = lib
                .entries
                .iter()
                .filter(|s| s.favorite)
                .map(|s| s.sql.len())
                .sum();
            if !choice.favorite
                && (favorite_bytes + choice.sql.len() > 4 * 1024 * 1024
                    || lib.entries.iter().filter(|s| s.favorite).count() >= 500)
            {
                self.notice = Some("Limite de favoritos do perfil atingido (500 trechos ou 4 MiB). Remova um trecho primeiro.".into());
                return true;
            } else if let Some(row) = lib
                .entries
                .iter_mut()
                .find(|r| r.timestamp == choice.timestamp && r.sql == choice.sql)
            {
                row.favorite = !row.favorite;
                changed = true;
            } else {
                choice.favorite = true;
                lib.entries.insert(0, choice);
                changed = true;
            }
        }
        if changed {
            activity::trim(lib);
            self.persist();
        }
        if let Some(sql) = open {
            self.new_tab(None, sql, connection);
            return true;
        }
        if let Some(sql) = insert {
            if let Some(tab) = self.tab_mut().filter(|t| !t.running()) {
                tab.editor.insert_snippet(&sql);
                self.schedule_workspace();
            }
            return true;
        }
        false
    }
}

fn heading(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).font(theme::bold(19.)));
}

fn sql_preview(ui: &mut egui::Ui, sql: &str, height: f32) {
    egui::ScrollArea::both().max_height(height).show(ui, |ui| {
        ui.add(
            egui::Label::new(egui::RichText::new(sql).monospace())
                .extend()
                .selectable(true),
        );
    });
}

fn script_offsets(
    engine: Engine,
    source: &str,
) -> Result<Vec<(usize, std::ops::Range<usize>)>, String> {
    if source.len() > 4 * 1024 * 1024 {
        return Err("O editor por etapas aceita até 4 MiB por script.".into());
    }
    let statements = sql_editor::script_parts(engine, source)?;
    if statements.is_empty() {
        return Err("Digite primeiro o script SQL.".into());
    }
    if statements.len() > 5000 {
        return Err("Divida o script em até 5.000 etapas.".into());
    }
    let mut line = 1;
    let mut previous = 0;
    let mut out = Vec::with_capacity(statements.len());
    for sql in statements {
        let start = sql.as_ptr() as usize - source.as_ptr() as usize;
        let position = sql_editor::tokens(engine, sql)
            .take_while(|(kind, _)| matches!(kind, Kind::Space | Kind::Comment))
            .map(|(_, text)| text.len())
            .sum::<usize>()
            + start;
        let span = &source[previous..position];
        line +=
            span.matches('\n').count() + span.matches('\r').count() - span.matches("\r\n").count();
        previous = position;
        out.push((line, start..start + sql.len()));
    }
    Ok(out)
}

fn outcome(
    engine: Engine,
    sql: &str,
    before: Transaction,
    after: Transaction,
    auto: bool,
) -> &'static str {
    let mut words = sql_editor::tokens(engine, sql)
        .filter(|(k, _)| !matches!(k, Kind::Comment | Kind::Space))
        .map(|(_, s)| s.to_ascii_uppercase());
    let verb = words.next().unwrap_or_default();
    let second = words.next().unwrap_or_default();
    if matches!(after, Transaction::Unknown | Transaction::Aborted) {
        return "Estado da transação incerto ou abortado";
    }
    if engine == Engine::SqlServer {
        // A GO batch can include DML, savepoints and rollbacks, including
        // statements without a semicolon. Trust only the final server state.
        return match (verb.as_str(), second.as_str(), after) {
            ("SAVE", "TRAN" | "TRANSACTION", Transaction::Open) => "Ponto de salvamento criado",
            ("ROLLBACK", _, Transaction::Open) => "Reversão parcial. Transação aberta",
            (_, _, Transaction::Open) => "Lote concluído com transação aberta",
            _ => "Lote concluído sem transação aberta",
        };
    }
    match verb.as_str() {
        "COMMIT" | "END" if before == Transaction::Aborted => "Transação abortada e revertida",
        "COMMIT" | "END" if before == Transaction::Open => "Transação confirmada",
        "ROLLBACK" | "ABORT"
            if second == "TO"
                || matches!(second.as_str(), "WORK" | "TRANSACTION")
                    && words.next().as_deref() == Some("TO") =>
        {
            "Reversão ao ponto de salvamento"
        }
        "ROLLBACK" | "ABORT" if before != Transaction::Idle => "Transação revertida",
        "COMMIT" | "ROLLBACK" | "END" | "ABORT" => "Controle de transação concluído",
        "SAVEPOINT" => "Ponto de salvamento criado",
        _ if after == Transaction::Open => "Transação aberta",
        "INSERT" | "DELETE" | "UPDATE" | "MERGE" if auto => "DML confirmado por autocommit",
        "REPLACE" if auto && engine == Engine::MySql => "DML confirmado por autocommit",
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" if engine == Engine::Oracle => {
            "DDL Oracle concluído com commit implícito"
        }
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "RENAME" if engine == Engine::MySql => {
            "DDL MySQL concluído sem transação aberta"
        }
        _ => "Concluído sem transação aberta",
    }
}

impl Steps {
    fn new(tab: &Tab, conn: &super::Connection) -> Result<Self, String> {
        if tab.expected.is_some() && tab.pristine_generated() {
            return Err(
                "Execute a alteração pela aba original para conferir o destino antes do envio."
                    .into(),
            );
        }
        let profile = &conn.profile;
        let live = conn.live.as_ref().ok_or("Conecte o perfil primeiro.")?;
        if live.busy() {
            return Err("Aguarde a sessão ficar livre.".into());
        }
        let source = tab.editor.text.snapshot();
        let parts = script_offsets(profile.engine, &source)?;
        if parameters::Parameters::new(profile, tab.id, conn.id, true, &source, &Default::default())
            .is_some()
        {
            return Err("Para scripts com parâmetros, use Executar script completo. A execução por etapas requer comandos sem parâmetros.".into());
        }
        let context = &live.info.context;
        Ok(Self {
            session: context.clone(),
            source,
            parts,
            index: 0,
            sent: None,
            stopped: false,
            pending_dml: Vec::new(),
            before: live.activity.transaction,
            autocommit: profile.autocommit,
            engine: profile.engine,
            report: format!(
                "{} · {}@{}:{} / {} · Schema {} · Sessão {}\n",
                profile.name,
                context.user,
                profile.host,
                profile.port,
                context.database,
                context.schema,
                live.activity.number
            ),
        })
    }

    fn show(&mut self, app: &mut App, ui: &mut egui::Ui, height: f32) {
        heading(ui, "Executar script por etapas");
        let tab = app.tab().unwrap();
        let conn = app.connection(tab.connection);
        let live = conn.and_then(|c| c.live.as_ref());
        let busy =
            tab.running() || live.is_some_and(|l| l.busy() || l.activity.inspect_after_refresh);
        let valid = live.is_some_and(|l| self.session.same_session(&l.info.context))
            && conn.is_some_and(|c| c.profile.autocommit == self.autocommit)
            && (Arc::ptr_eq(&self.source, &tab.editor.text.snapshot())
                || tab.editor.text == self.source.as_str())
            && !tab.grid.dirty();
        if !valid && !self.stopped {
            self.report.push_str(if self.sent.take().is_some() {"Sessão perdida ou contexto alterado. Resultado incerto. Verifique o servidor antes de repetir.\n"} else {"A sessão, o script ou o modo mudou. Execução interrompida.\n"});
            self.resolve_dml("com resultado incerto");
            self.stopped = true;
        }
        if self.sent.is_some() && !busy && valid {
            self.complete(&tab.output, live.unwrap().activity.transaction);
        }
        let current = self.parts.get(self.index);
        if let Some(c) = conn
            && let Some(l) = live
        {
            let ctx = &l.info.context;
            if c.profile.production {
                ui.colored_label(ui::palette(ui).danger, "PRODUÇÃO");
            }
            ui.label(format!(
                "{}@{}:{} / {} · Schema {} · {} · Autocommit {}",
                ctx.user,
                c.profile.host,
                c.profile.port,
                ctx.database,
                ctx.schema,
                l.activity.label(),
                if self.autocommit {
                    "ligado"
                } else {
                    "desligado"
                }
            ));
        }
        if let Some((line, range)) = current
            && !self.stopped
        {
            let sql = &self.source[range.clone()];
            ui.label(format!(
                "Etapa {} de {} · Linha {line}",
                self.index + 1,
                self.parts.len()
            ));
            ui.colored_label(ui::palette(ui).warning,sql_editor::execution_warning(self.engine,sql).unwrap_or("Cada etapa é enviada separadamente. O autocommit pode confirmar mudanças antes do fim do script."));
            ui.push_id(self.index, |ui| {
                sql_preview(ui, sql, (height * 0.55).max(58.))
            });
            if self.sent.is_some() {
                if ui.button("Solicitar cancelamento").clicked() {
                    app.cancel();
                }
            } else if ui
                .add_enabled(
                    !busy && valid,
                    egui::Button::new("Confirmar e executar esta etapa"),
                )
                .clicked()
            {
                let id = tab.id;
                self.before = live.unwrap().activity.transaction;
                self.sent = Some(Instant::now());
                app.send_sql(id, sql.to_string(), true);
                ui.ctx().request_repaint();
            }
        } else {
            ui.label(if self.stopped {
                "Execução interrompida. Nenhuma etapa será repetida."
            } else {
                "Todas as etapas foram concluídas."
            });
        }
        ui.horizontal(|ui| {
            ui.strong("Relatório da execução");
            if ui.button("Copiar relatório").clicked() {
                let mut report = self.report.clone();
                if !self.pending_dml.is_empty() {
                    report.push_str(&format!(
                        "DML ainda em aberto nas etapas {:?}. Confira a transação.\n",
                        self.pending_dml
                    ));
                }
                ui.ctx().copy_text(report);
            }
            if !self.pending_dml.is_empty() {
                ui.weak(format!("{} etapas DML em aberto", self.pending_dml.len()));
            }
        });
        ui.push_id("report", |ui| {
            sql_preview(
                ui,
                &self.report,
                if current.is_some() && !self.stopped {
                    (height * 0.4).max(50.)
                } else {
                    height
                },
            )
        });
    }

    fn resolve_dml(&mut self, disposition: &str) {
        if !self.pending_dml.is_empty() {
            self.report.push_str(&format!(
                "Etapas DML {disposition} · {:?}\n",
                self.pending_dml
            ));
            self.pending_dml.clear();
        }
    }

    fn complete(&mut self, output: &Output, after: Transaction) {
        let elapsed = super::milliseconds(self.sent.take().unwrap().elapsed());
        let (line, range) = &self.parts[self.index];
        let sql = &self.source[range.clone()];
        let verb = sql_editor::tokens(self.engine, sql)
            .find(|(k, _)| !matches!(k, Kind::Comment | Kind::Space))
            .map_or("", |(_, s)| s);
        self.report.push_str(&format!(
            "{} · Linha {line} · {verb} · {elapsed} · ",
            self.index + 1
        ));
        match output {
            Output::Finished(result) => {
                let n = result.sets.iter().map(|s| s.rows.len()).sum::<usize>();
                let status = outcome(self.engine, sql, self.before, after, self.autocommit);
                let count = if result.sets.is_empty() {
                    format!("{} afetadas", result.affected)
                } else {
                    format!("{n} exibidas")
                };
                self.report.push_str(&format!("{count} · {status}\n"));
                if !result.notices.is_empty() {
                    self.report.push_str(&format!(
                        "{}\n",
                        result.notices.chars().take(1000).collect::<String>()
                    ));
                }
                self.stopped = matches!(after, Transaction::Unknown | Transaction::Aborted);
                let action = verb.to_ascii_uppercase();
                if self.engine != Engine::SqlServer
                    && matches!(action.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")
                    || self.engine == Engine::MySql && action == "REPLACE"
                {
                    self.pending_dml.push(self.index + 1);
                }
                // Only infer a durable result at an explicit boundary or an
                // acknowledged autocommit. Savepoints and routines can reverse
                // an arbitrary subset. Leave their outcome for server review.
                if self.stopped
                    || matches!(action.as_str(), "CALL" | "DO")
                    || self.engine == Engine::Oracle
                        && matches!(action.as_str(), "BEGIN" | "DECLARE")
                {
                    self.resolve_dml("com resultado incerto");
                } else if matches!(action.as_str(), "ROLLBACK" | "ABORT") {
                    let partial = sql_editor::tokens(self.engine, sql)
                        .any(|(kind, t)| kind == Kind::Word && t.eq_ignore_ascii_case("TO"));
                    self.resolve_dml(if partial {
                        "a conferir após reversão parcial"
                    } else {
                        "revertidas"
                    });
                } else if matches!(action.as_str(), "COMMIT" | "END") {
                    self.resolve_dml(if self.before == Transaction::Aborted {
                        "revertidas"
                    } else {
                        "confirmadas"
                    });
                } else if after == Transaction::Idle {
                    let confirmed = self.autocommit && self.before == Transaction::Idle
                        || matches!(self.engine, Engine::Oracle | Engine::MySql)
                            && matches!(action.as_str(), "CREATE" | "DROP" | "ALTER" | "TRUNCATE");
                    self.resolve_dml(if confirmed {
                        "confirmadas"
                    } else {
                        "com resultado incerto"
                    });
                }
                self.index += 1;
            }
            Output::Error(error) => {
                self.report.push_str(&format!(
                    "Erro · {} · Verifique a transação.\n",
                    error.chars().take(1000).collect::<String>()
                ));
                if after != Transaction::Open {
                    self.resolve_dml(if after == Transaction::Aborted {
                        "em transação abortada"
                    } else {
                        "com resultado incerto"
                    });
                }
                self.stopped = true;
            }
            _ => {
                self.report
                    .push_str("Resultado incerto. Verifique o servidor.\n");
                self.resolve_dml("com resultado incerto");
                self.stopped = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tools_render_at_two_sizes_and_never_submit_on_open() {
        let ctx = egui::Context::default();
        let mut app = App::new(
            &ctx,
            Ok(settings::Settings {
                profiles: vec![Default::default()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting =
            Some(super::super::Session::with_catalog(Default::default()));
        app.poll();
        app.new_tab(None, "select 1;".into(), Some(0));
        let source = app.tab().unwrap().editor.text.snapshot();
        for tool in [
            Tool::History(Default::default()),
            Tool::Project(Box::default()),
            Tool::Steps(Steps::new(app.tab().unwrap(), &app.connections[0]).unwrap()),
            Tool::Format(Preview {
                original: source,
                formatted: "SELECT 1;".into(),
            }),
        ] {
            app.open_tool(tool);
            for (width, height) in [(1280., 820.), (800., 550.)] {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            Default::default(),
                            egui::vec2(width, height),
                        )),
                        ..Default::default()
                    },
                    |ui| app.sql_workbench(ui.ctx()),
                )
                .drop_without_applying_deltas();
            }
            assert!(app.history.is_empty() && !app.tab().unwrap().running());
            assert!(app.dialog.is_some());
        }
        app.open_transaction_review();
        ctx.run_ui(egui::RawInput::default(), |ui| app.sql_workbench(ui.ctx()))
            .drop_without_applying_deltas();
        assert!(app.history.is_empty() && !app.tab().unwrap().running());
    }

    #[test]
    fn mssql_steps_track_source_line_for_each_repetition_and_preserve_local_scope() {
        let sql = "-- comentário\r\nDECLARE @x int = 2;\r\nSELECT @x;\r\nGO 2\r\nSELECT 3;";
        let steps = script_offsets(Engine::SqlServer, sql).unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0], steps[1]);
        assert_eq!(steps[0].0, 2);
        assert_eq!(steps[2].0, 5);
        assert_eq!(&sql[steps[2].1.clone()], "SELECT 3;");
        assert_eq!(
            outcome(
                Engine::SqlServer,
                "INSERT dbo.t VALUES(1); ROLLBACK TRANSACTION;",
                Transaction::Open,
                Transaction::Idle,
                true
            ),
            "Lote concluído sem transação aberta"
        );
    }

    #[test]
    fn reports_transaction_boundaries_and_avoids_guessing_partial_reverts() {
        let mut app = App::new(
            &Default::default(),
            Ok(settings::Settings {
                profiles: vec![Default::default()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting =
            Some(super::super::Session::with_catalog(Default::default()));
        app.poll();
        for (command, caption, after) in [
            ("COMMIT", "confirmadas", Transaction::Idle),
            ("ROLLBACK", "revertidas", Transaction::Idle),
            (
                "ROLLBACK TO sp",
                "a conferir após reversão parcial",
                Transaction::Open,
            ),
        ] {
            app.new_tab(
                None,
                format!("INSERT INTO t VALUES(1);\n{command};"),
                Some(0),
            );
            let mut steps = Steps::new(app.tab().unwrap(), &app.connections[0]).unwrap();
            for state in [Transaction::Open, after] {
                steps.sent = Some(Instant::now());
                steps.before = Transaction::Open;
                steps.complete(&Output::Finished(Default::default()), state);
            }
            assert!(
                steps
                    .report
                    .contains(&format!("Etapas DML {caption} · [1]"))
            );
        }
    }

    #[test]
    fn archive_respects_expiry_favorites_and_opt_out() {
        let mut lib = SqlLibrary {
            days: 1,
            ..Default::default()
        };
        for (timestamp, favorite) in [(0, true), (0, false), (activity::now(), false)] {
            lib.entries.push(SavedSql {
                timestamp,
                favorite,
                duration_ms: 10,
                sql: "SELECT :p".into(),
                summary: "Erro".into(),
            });
        }
        activity::trim(&mut lib);
        assert_eq!(lib.entries.len(), 2);
        lib.days = 0;
        activity::trim(&mut lib);
        assert!(lib.entries.len() == 1 && lib.entries[0].favorite);
    }

    #[test]
    fn step_report_stops_after_first_error_without_replaying() {
        let mut app = App::new(
            &Default::default(),
            Ok(settings::Settings {
                profiles: vec![Default::default()],
                ..Default::default()
            }),
        );
        app.connections[0].connecting =
            Some(super::super::Session::with_catalog(Default::default()));
        app.poll();
        app.new_tab(
            None,
            "BEGIN;\nINSERT INTO t VALUES(1);\nCOMMIT;".into(),
            Some(0),
        );
        let mut steps = Steps::new(app.tab().unwrap(), &app.connections[0]).unwrap();
        steps.sent = Some(Instant::now());
        steps.complete(&Output::Finished(Default::default()), Transaction::Open);
        assert!(steps.report.contains("Transação aberta") && !steps.stopped);
        steps.sent = Some(Instant::now());
        steps.complete(
            &Output::Error("valor inválido".into()),
            Transaction::Aborted,
        );
        assert!(steps.report.contains("Linha 2") && steps.report.contains("valor inválido"));
        assert!(steps.stopped && steps.sent.is_none() && steps.index == 1);
    }

    #[test]
    fn keeps_line_numbers_and_transaction_boundaries() {
        let source = "BEGIN;\r\n-- step\nSELECT 'é;';\n\nROLLBACK;";
        let parts = script_offsets(Engine::PostgreSql, source).unwrap();
        assert_eq!(parts.iter().map(|v| v.0).collect::<Vec<_>>(), [1, 3, 5]);
        assert_eq!(
            outcome(
                Engine::PostgreSql,
                "ROLLBACK",
                Transaction::Open,
                Transaction::Idle,
                false
            ),
            "Transação revertida"
        );
        assert_eq!(
            outcome(
                Engine::PostgreSql,
                "COMMIT",
                Transaction::Aborted,
                Transaction::Idle,
                false
            ),
            "Transação abortada e revertida"
        );
        assert!(
            script_offsets(
                Engine::PostgreSql,
                "INSERT INTO t VALUES(1);\nCOPY t FROM STDIN"
            )
            .is_err()
        );
    }

    #[test]
    fn reopening_a_draft_never_replays_or_reconnects() {
        let mut app = App::new(&Default::default(), Ok(Default::default()));
        app.new_tab(None, "delete from t".into(), None);
        let id = app.active.unwrap();
        app.close_tab(id, false);
        assert_eq!(app.closed_drafts.len(), 1);
        app.reopen_sql();
        let t = app.tab().unwrap();
        assert_eq!(t.editor.text, "delete from t");
        assert!(matches!(t.output, Output::Idle) && t.path.is_none() && t.dirty());
    }
}

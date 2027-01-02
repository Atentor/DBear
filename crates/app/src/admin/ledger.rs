//! Client acknowledgements only. No statement text, values, diagnostics,
//! credentials, file paths or executable payload can be supplied as an action.
use super::{Event, SessionContext};
use crate::model::{App, Live, Output, Tab, TxRequest, activity};
use settings::{
    OperationHistory, OperationId, OperationKind as Kind, OperationRecord as Record,
    OperationResult as State, OperationTarget,
};
use std::{
    collections::{HashSet, VecDeque},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Default)]
pub(crate) struct Ledger {
    records: VecDeque<Record>,
    serial: u64,
    origin: Option<[u64; 2]>,
    retain: bool,
    unresolved_only: bool,
    errors_only: bool,
    review: Option<(OperationId, bool)>,
    discard: Option<HashSet<OperationId>>,
    dirty: bool,
    writing: Option<OperationHistory>,
    saved: OperationHistory,
    failed: bool,
}

fn operation_origin() -> [u64; 2] {
    static LAST: Mutex<u64> = Mutex::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let mut last = LAST.lock().unwrap();
    *last = now.max(*last + 1);
    [u64::from(std::process::id()), *last]
}

fn stamp(ms: u64) -> String {
    let sec = ms / 1000;
    // Civil UTC date from complete Gregorian eras, using March as month one.
    let day = sec / 86_400 + 719_468;
    let era = day / 146_097;
    let d = day % 146_097;
    let y = (d - d / 1460 + d / 36_524 - d / 146_096) / 365;
    let doy = d - (365 * y + y / 4 - y / 100);
    let m = (5 * doy + 2) / 153;
    let day = doy - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = y + era * 400 + u64::from(month < 3);
    format!(
        "{day:02}/{month:02}/{year} {:02}:{:02}:{:02} UTC",
        sec / 3600 % 24,
        sec / 60 % 60,
        sec % 60
    )
}

fn caption(action: Kind) -> String {
    match action {
        Kind::Commit => "Commit".into(),
        Kind::Rollback => "Rollback".into(),
        Kind::Savepoint(n) => format!("Criar savepoint {n}"),
        Kind::RollbackTo(n) => format!("Reverter ao savepoint {n}"),
        Kind::Release(n) => format!("Liberar savepoint {n}"),
        Kind::Designer => "Designer e manutenção".into(),
        Kind::Grid => "Gravação da grade".into(),
        Kind::Definition => "Definição do objeto".into(),
        Kind::Administration => "Alteração administrativa".into(),
        Kind::Generated => "SQL gerado".into(),
        Kind::Manual => "Comando manual em andamento".into(),
        Kind::Backup => "Backup".into(),
        Kind::Restore => "Restauração".into(),
        Kind::PumpMonitor => "Monitor Data Pump".into(),
        Kind::PumpImport => "Importação Data Pump".into(),
        Kind::PumpExport => "Exportação Data Pump".into(),
        Kind::Cancel(pid) => format!("Solicitar cancelamento da sessão {pid}"),
        Kind::Terminate(pid) => format!("Solicitar encerramento da sessão {pid}"),
    }
}

fn destination(record: &Record) -> String {
    let t = &record.target;
    let mut text = format!(
        "{} · {} @ {}:{} / {} · {}",
        t.engine, t.user, t.host, t.port, t.database, t.schema
    );
    if let Some(role) = &t.role {
        text.push_str(&format!(" · Papel {role}"));
    }
    if let Some(container) = &t.container {
        text.push_str(&format!(" · {container}"));
    }
    if let Some(number) = record.session {
        text.push_str(&format!(" · Sessão local {number}"));
    }
    if let Some(object) = &t.object {
        text.push_str(&format!(" · {object}"));
    }
    text
}

fn endpoint(raw: &str) -> String {
    let normalized = raw.to_ascii_lowercase();
    if raw.contains("://")
        || raw.contains(['@', '?', '\r', '\n'])
        || normalized.contains("password=")
        || normalized.contains("pwd=")
    {
        "[conexão omitida]".into()
    } else {
        raw.to_owned()
    }
}

fn status(record: &Record) -> &'static str {
    match record.result {
        State::Unknown if record.checked_at.is_some() => "Conferida localmente",
        State::Unknown => "Resultado incerto",
        State::Error => "Erro · conferir",
        State::Completed => "Concluído",
        State::Acknowledged => "Resposta recebida",
    }
}

fn checklist(operation: Kind) -> &'static str {
    match operation {
        Kind::Grid => "Consulte a chave e compare os valores e a quantidade de linhas no destino.",
        Kind::Commit
        | Kind::Rollback
        | Kind::Savepoint(_)
        | Kind::RollbackTo(_)
        | Kind::Release(_) => {
            "Verifique a transação e as alterações de todas as abas da sessão original."
        }
        Kind::Designer | Kind::Definition => {
            "Atualize o catálogo e compare a definição, o estado e as dependências do objeto."
        }
        Kind::Restore | Kind::Backup | Kind::PumpImport | Kind::PumpExport | Kind::PumpMonitor => {
            "Consulte o log do utilitário, o estado do job e os objetos e dados que chegaram ao destino."
        }
        Kind::Cancel(_) | Kind::Terminate(_) => {
            "Confira a identidade e o estado da sessão original. Um identificador pode ser reutilizado."
        }
        _ => {
            "Confira o estado da transação, o objeto, os dados afetados e os registros do servidor."
        }
    }
}

impl Ledger {
    pub(crate) fn load(history: OperationHistory) -> Self {
        let mut ledger = Self {
            saved: history.clone(),
            records: history.records,
            retain: history.retain,
            ..Default::default()
        };
        if !ledger.retain {
            ledger.records.retain(Record::pending);
        }
        ledger.compact();
        ledger.serial = ledger.records.iter().map(|r| r.serial).max().unwrap_or(0);
        ledger.unresolved_only = ledger.pending() > 0;
        ledger
    }

    pub(crate) fn pending(&self) -> usize {
        self.records.iter().filter(|r| r.pending()).count()
    }

    pub(crate) fn snapshot(&self) -> OperationHistory {
        OperationHistory {
            retain: self.retain,
            records: self
                .records
                .iter()
                .filter(|r| self.retain || r.pending())
                .cloned()
                .collect(),
        }
    }

    pub(crate) fn saving(&mut self, snapshot: &OperationHistory) -> Option<OperationHistory> {
        if !std::mem::take(&mut self.dirty) && !self.failed {
            return None;
        }
        self.writing = Some(snapshot.clone());
        Some(self.saved.clone())
    }

    pub(crate) fn saved(&mut self, success: bool) {
        if let Some(snapshot) = self.writing.take() {
            self.failed = !success;
            if success {
                self.saved = snapshot;
            }
        }
    }

    fn compact(&mut self) {
        // Pending reviews never compete with ordinary history for its 300 slots.
        let mut count = 0;
        self.records.retain(|row| {
            if row.pending() {
                return true;
            }
            count += 1;
            count <= 300
        });
    }

    pub(crate) fn add(&mut self, scope: &SessionContext, operation: Kind, success: bool) {
        let state = if success {
            State::Completed
        } else if matches!(
            operation,
            Kind::Restore | Kind::PumpMonitor | Kind::PumpImport
        ) {
            State::Unknown
        } else {
            State::Error
        };
        self.record(scope, None, operation, state);
    }

    pub(crate) fn record(
        &mut self,
        scope: &SessionContext,
        session: Option<u64>,
        operation: Kind,
        result: State,
    ) {
        self.serial = self.serial.wrapping_add(1);
        let target = OperationTarget {
            engine: scope.engine,
            host: endpoint(&scope.host),
            port: scope.port,
            database: endpoint(&scope.database),
            container: scope.container.clone(),
            schema: scope.schema.clone(),
            user: scope.user.clone(),
            role: scope.effective_role.clone(),
            object: None,
        };
        self.records.push_front(Record {
            origin: Some(*self.origin.get_or_insert_with(operation_origin)),
            serial: self.serial,
            timestamp: activity::now(),
            session,
            target,
            operation,
            result,
            checked_at: None,
        });
        self.compact();
        self.dirty |= self.retain || result == State::Unknown;
    }

    pub(crate) fn response(&mut self, live: &Live, tabs: &[Tab], event: &Event) {
        let state = match event {
            Event::Disconnected(_) | Event::GridSaveUncertain(_) => State::Unknown,
            Event::Error(_) | Event::TransactionAborted => State::Error,
            Event::GridSaved(_) | Event::Finished(_) | Event::TransactionOpen(_) => {
                State::Acknowledged
            }
            _ => return,
        };
        let operation = if let Some(req) = live.activity.pending {
            match req {
                TxRequest::Inspect => return,
                TxRequest::Commit => Kind::Commit,
                TxRequest::Rollback => Kind::Rollback,
                TxRequest::Savepoint(n) => Kind::Savepoint(n),
                TxRequest::RollbackTo(n) => Kind::RollbackTo(n),
                TxRequest::Release(n) => Kind::Release(n),
            }
        } else if live.designing.is_some() {
            Kind::Designer
        } else if let Some(t) = live.running.and_then(|id| tabs.iter().find(|t| t.id == id)) {
            if t.saving.is_some() {
                Kind::Grid
            } else if t.object_script_page() {
                Kind::Definition
            } else if t.pristine_generated() && t.fetch.is_none() {
                if t.expected.is_some() {
                    Kind::Administration
                } else {
                    Kind::Generated
                }
            } else if state == State::Unknown && t.sql_tab() && t.fetch.is_none() {
                // Even a SELECT can call a function with side effects. Never inspect
                // or retain the command text to guess whether it can be replayed.
                Kind::Manual
            } else {
                return;
            }
        } else {
            return;
        };
        self.record(
            &live.info.context,
            Some(live.activity.number),
            operation,
            state,
        );
        // Resolve the physical target from grid metadata, never the SELECT,
        // an editable tab caption, a column value or a driver diagnostic.
        if operation == Kind::Grid
            && let Some(tab) = live.running.and_then(|id| tabs.iter().find(|t| t.id == id))
            && let Output::Finished(data) = &tab.output
            && let Some(Ok(target)) = &data.grid
            && let Some(row) = self.records.front_mut()
        {
            row.target.object = Some(format!(
                "{}.{} · ID {}",
                target.schema, target.table, target.oid
            ));
        }
    }

    fn resolve(&mut self) {
        if let Some((id, true)) = self.review
            && let Some(r) = self
                .records
                .iter_mut()
                .find(|r| r.id() == id && r.pending())
        {
            r.checked_at = Some(activity::now());
            self.dirty = true;
            self.review = None;
            self.compact();
        }
    }

    fn reopen(&mut self, id: OperationId) {
        if let Some(r) = self
            .records
            .iter_mut()
            .find(|r| r.id() == id && r.result == State::Unknown)
        {
            r.checked_at = None;
            self.dirty = true;
        }
    }

    fn clear_history(&mut self) {
        self.records.retain(Record::pending);
        self.dirty |= self.retain;
    }

    fn confirm_discard(&mut self) {
        self.discard = Some(
            self.records
                .iter()
                .filter(|r| r.pending())
                .map(Record::id)
                .collect(),
        );
    }

    fn discard_pending(&mut self) {
        // Only the set covered by the explicit confirmation can be discarded.
        if let Some(confirmed) = self.discard.take() {
            self.records
                .retain(|r| !r.pending() || !confirmed.contains(&r.id()));
            self.review = None;
            self.dirty = true;
        }
    }

    pub(super) fn close_review(&mut self) {
        self.review = None;
        self.discard = None;
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        let n = self.pending();
        let title = format!(
            "Registro local de operações · {} respostas · {n} pendências",
            self.records.len()
        );
        egui::CollapsingHeader::new(title)
            .id_salt("admin-ledger")
            .default_open(n > 0)
            .show(ui, |ui| {
                self.preferences(ui);
                if let Some((id, checked)) = self.review {
                    self.check(ui,id,checked);
                } else if self.discard.is_some() {
                    ui.colored_label(ui::palette(ui).danger,"Descartar as pendências sem conferir? Os registros serão apagados localmente. Nada será enviado ao banco.");
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Descartar pendências").clicked() {
                            self.discard_pending();
                        }
                        if ui.button("Cancelar").clicked() {
                            self.discard = None;
                        }
                    });
                } else {
                    self.rows(ui,n);
                }
            });
    }

    fn preferences(&mut self, ui: &mut egui::Ui) {
        if settings::private_available() {
            ui.weak("A conta do sistema protege as pendências até a conferência ou o descarte. O registro local não comprova commit nem substitui a auditoria do servidor.");
            if ui
                .checkbox(
                    &mut self.retain,
                    "Manter também as últimas 300 respostas após reiniciar",
                )
                .changed()
            {
                self.dirty = true;
            }
        } else {
            ui.weak("Registro apenas em memória. Desbloqueie o cofre do sistema e reabra o DBear para recuperar as pendências salvas.");
        }
        if self.failed {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    ui::palette(ui).danger,
                    "Registro local não salvo. As mudanças podem se perder ao sair.",
                );
                if settings::private_available() && ui.button("Tentar salvar registro").clicked() {
                    self.dirty = true;
                }
            });
        } else if self.writing.is_some() {
            ui.weak("Salvando registro local…");
        }
    }

    fn check(&mut self, ui: &mut egui::Ui, id: OperationId, mut checked: bool) {
        let Some(row) = self.records.iter().find(|r| r.id() == id && r.pending()) else {
            self.review = None;
            return;
        };
        ui.strong(format!(
            "{} · {} · OP-{}-{}",
            caption(row.operation),
            stamp(row.timestamp),
            row.timestamp,
            row.serial
        ));
        ui.label(destination(row));
        ui.colored_label(ui::palette(ui).warning, checklist(row.operation));
        ui.weak("A conferência é manual. Esta ação apenas atualiza o registro local.");
        ui.checkbox(
            &mut checked,
            "Conferi o resultado neste destino e resolvi a pendência",
        );
        self.review = Some((id, checked));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(checked, egui::Button::new("Marcar como resolvida"))
                .clicked()
            {
                self.resolve();
            }
            if ui.button("Voltar ao registro").clicked() {
                self.review = None;
            }
        });
    }

    fn rows(&mut self, ui: &mut egui::Ui, n: usize) {
        let p = ui::palette(ui);
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut self.unresolved_only, "Só pendências");
            ui.checkbox(&mut self.errors_only, "Erros e incertezas");
            if ui
                .button("Limpar histórico")
                .on_hover_text("Preserva as pendências.")
                .clicked()
            {
                self.clear_history();
            }
            if n > 0 && ui.button("Descartar pendências…").clicked() {
                self.confirm_discard();
            }
        });
        if n > 0 {
            ui.colored_label(
                p.warning,
                "Confira cada pendência antes de repetir uma operação.",
            );
        }
        let mut reopen = None;
        let height = (ui::dialog_body_height(ui.ctx()) * 0.25).clamp(65., 160.);
        egui::ScrollArea::both()
            .id_salt("operations")
            .max_height(height)
            .show(ui, |ui| {
                let mut found = false;
                for row in &self.records {
                    let warning = row.pending() || row.result == State::Error;
                    if (self.unresolved_only && !row.pending()) || (self.errors_only && !warning) {
                        continue;
                    }
                    found = true;
                    ui.push_id(row.id(), |ui| {
                        ui.horizontal(|ui| {
                            if row.pending() && ui.button("Conferir…").clicked() {
                                self.review = Some((row.id(), false));
                            }
                            if row.checked_at.is_some() && ui.button("Reabrir").clicked() {
                                reopen = Some(row.id());
                            }
                            ui.colored_label(
                                if warning { p.warning } else { p.accent },
                                status(row),
                            );
                            ui.label(caption(row.operation));
                            ui.label(destination(row));
                            ui.weak(format!(
                                "{} · OP-{}-{}",
                                stamp(row.timestamp),
                                row.timestamp,
                                row.serial
                            ));
                            if let Some(at) = row.checked_at {
                                ui.weak(format!("Conferida em {}", stamp(at)));
                            }
                        });
                    });
                }
                if !found {
                    ui.weak("Nenhum registro para estes filtros.");
                }
            });
        if let Some(id) = reopen {
            self.reopen(id);
        }
    }
}

impl App {
    pub(crate) fn persist_operations(&mut self) {
        if !self.ledger.dirty || self.writing_preferences() {
            return;
        }
        if settings::private_available() && self.settings_writer.is_some() {
            self.persist();
        } else {
            self.ledger.dirty = false;
            self.ledger.failed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::WorkspaceContext;

    fn fixture() -> SessionContext {
        WorkspaceContext {
            user: "operator".into(),
            effective_role: Some("reviewer".into()),
            schema: "books".into(),
            host: "private.host".into(),
            port: 5432,
            database: "demo".into(),
            search_path: Some("sensitive_fixture_path".into()),
            ..Default::default()
        }
        .into()
    }

    #[test]
    fn utc_includes_the_calendar_date_after_reopening() {
        assert!(!endpoint("postgres://demo:secret@localhost").contains("secret"));
        assert!(!endpoint("host=example PWD=secret").contains("secret"));
        assert_eq!(stamp(0), "01/01/1970 00:00:00 UTC");
        assert_eq!(stamp(951_782_400_000), "29/02/2000 00:00:00 UTC");
        assert_eq!(stamp(1_704_067_200_000), "01/01/2024 00:00:00 UTC");
    }

    #[test]
    fn no_pending_review_is_evicted_or_discarded_without_confirmation() {
        let mut list = Ledger::default();
        let scope = fixture();
        list.record(&scope, Some(9), Kind::Commit, State::Unknown);
        for _ in 0..302 {
            list.add(&scope, Kind::Backup, true);
        }
        assert_eq!(list.records.len(), 301);
        assert_eq!(list.snapshot().records.len(), 1);
        list.clear_history();
        assert_eq!(list.pending(), 1);
        list.discard_pending();
        assert_eq!(list.pending(), 1);
        list.confirm_discard();
        list.add(&scope, Kind::Restore, false);
        list.discard_pending();
        assert_eq!(list.pending(), 1);
        assert_eq!(list.records[0].operation, Kind::Restore);
        list.confirm_discard();
        list.discard_pending();
        assert!(list.snapshot().records.is_empty());
    }

    #[test]
    fn review_does_not_overwrite_the_unknown_server_outcome_and_can_be_reopened() {
        let scope = fixture();
        let mut list = Ledger::default();
        list.add(&scope, Kind::Restore, false);
        list.add(&scope, Kind::Backup, true);
        list.add(&scope, Kind::PumpImport, false);
        let key = list.records[0].id();
        list.review = Some((key, false));
        list.resolve();
        assert_eq!(list.pending(), 2);
        list.review = Some((key, true));
        list.resolve();
        assert_eq!(list.records[0].result, State::Unknown);
        assert!(list.records[0].checked_at.is_some());
        assert_eq!(list.snapshot().records.len(), 1);
        list.retain = true;
        let mut loaded = Ledger::load(list.snapshot());
        assert_eq!(loaded.records.len(), 3);
        assert_eq!(loaded.pending(), 1);
        loaded.reopen(key);
        assert_eq!(loaded.pending(), 2);
        loaded.retain = false;
        assert_eq!(loaded.snapshot().records.len(), 2);
    }

    fn wait_for_settings(app: &mut App) {
        let start = std::time::Instant::now();
        while app.writing_preferences() || app.ledger.dirty {
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
            app.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[cfg(windows)]
    #[test]
    fn lost_grid_response_reopens_for_review_without_connection_or_payload() {
        use crate::model::{Saving, Session};
        use settings::Settings;
        use std::sync::Mutex;
        static FIXTURE: Mutex<Vec<u8>> = Mutex::new(Vec::new());
        struct Lost(std::cell::Cell<bool>);
        impl database::DatabaseSession for Lost {
            fn send(&self, _: database::Command) -> Result<(), String> {
                panic!("unexpected retry")
            }
            fn send_with_autocommit(&self, _: database::Command, _: bool) -> Result<(), String> {
                panic!("unexpected retry")
            }
            fn try_recv(&self) -> Option<Event> {
                self.0
                    .replace(false)
                    .then(|| Event::Disconnected("driver message with secret_fixture".into()))
            }
            fn cancel(&self) {}
        }
        let mut app = App::new(
            &Default::default(),
            Ok(Settings {
                profiles: vec![Default::default()],
                ..Default::default()
            }),
        );
        app.settings_writer = Some(|s| {
            *FIXTURE.lock().unwrap() = serde_json::to_vec(s)?;
            Ok(())
        });
        app.connections[0].connecting = Some(Session::with_catalog(Default::default()));
        app.poll();
        app.new_tab(None, "UPDATE hidden SET x='secret_cell'".into(), Some(0));
        app.tab_mut().unwrap().saving = Some(Saving::Sent);
        app.tab_mut().unwrap().output = Output::Finished(database::QueryResult {
            grid: Some(Ok(database::GridTarget {
                oid: 17,
                schema: "books".into(),
                table: "titles".into(),
                columns: Vec::new(),
            })),
            sets: vec![database::ResultSet {
                columns: vec!["private_column".into()],
                rows: vec![vec![Some("private_row".into())]],
                ..Default::default()
            }],
            ..Default::default()
        });
        let live = app.connections[0].live.as_mut().unwrap();
        live.info.context = fixture();
        live.running = app.active;
        live.session = Session::fixture(database::Engine::PostgreSql, Lost(true.into()));
        app.poll();
        wait_for_settings(&mut app);
        let data = FIXTURE.lock().unwrap().clone();
        assert!(!String::from_utf8_lossy(&data).contains("private.host"));
        let disk: Settings = serde_json::from_slice(&data).unwrap();
        let clear = serde_json::to_string(&disk.operation_history).unwrap();
        for word in [
            "UPDATE",
            "secret_cell",
            "secret_fixture",
            "sensitive_fixture_path",
            "private_column",
            "private_row",
        ] {
            assert!(!clear.contains(word));
        }
        let mut restored = App::new(&Default::default(), Ok(disk));
        restored.settings_writer = app.settings_writer;
        restored.poll();
        assert_eq!(restored.ledger.pending(), 1);
        assert!(restored.ledger.unresolved_only);
        assert!(restored.tabs.is_empty() && restored.history.is_empty());
        assert!(
            restored
                .connections
                .iter()
                .all(|c| c.live.is_none() && c.connecting.is_none())
        );
        let row = &restored.ledger.records[0];
        assert_eq!(row.operation, Kind::Grid);
        assert_eq!(row.target.user, "operator");
        assert_eq!(row.target.role.as_deref(), Some("reviewer"));
        assert_eq!(row.target.object.as_deref(), Some("books.titles · ID 17"));
        restored.ledger.review = Some((row.id(), true));
        restored.ledger.resolve();
        restored.persist_operations();
        wait_for_settings(&mut restored);
        let saved: Settings = serde_json::from_slice(&FIXTURE.lock().unwrap()).unwrap();
        assert!(saved.operation_history.records.is_empty());
        assert!(
            restored.connections[0].live.is_none() && restored.connections[0].connecting.is_none()
        );
    }

    #[test]
    fn local_failure_is_visible_and_retry_saves_only_a_settings_snapshot() {
        let mut app = App::new(&Default::default(), Ok(Default::default()));
        app.settings_writer = Some(|_| Err(std::io::Error::other("simulated failure")));
        app.ledger
            .record(&fixture(), None, Kind::Administration, State::Unknown);
        app.persist_operations();
        wait_for_settings(&mut app);
        assert!(app.ledger.failed && app.notice.is_some());
        assert_eq!(app.ledger.pending(), 1);
        app.settings_writer = Some(|s| {
            assert_eq!(s.operation_history.records.len(), 1);
            assert_eq!(
                s.operation_history.records[0].operation,
                Kind::Administration
            );
            Ok(())
        });
        app.ledger.dirty = true;
        app.persist_operations();
        wait_for_settings(&mut app);
        assert!(!app.ledger.failed && app.history.is_empty() && app.connections.is_empty());
    }

    #[test]
    fn inventory_and_checklist_render_without_touching_the_destination() {
        let ctx = egui::Context::default();
        let mut app = App::new(&ctx, Ok(Default::default()));
        app.ledger
            .record(&fixture(), None, Kind::Designer, State::Unknown);
        app.settings_writer = Some(|_| Ok(()));
        app.dialog = Some(crate::model::Dialog::Fleet);
        for reviewing in [false, true] {
            if reviewing {
                app.ledger.review = Some((app.ledger.records[0].id(), false));
            }
            for (width, height) in [(800., 550.), (1280., 820.)] {
                ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            Default::default(),
                            egui::vec2(width, height),
                        )),
                        ..Default::default()
                    },
                    |ui| app.fleet_dialog(ui.ctx()),
                )
                .drop_without_applying_deltas();
            }
        }
        assert!(app.connections.is_empty() && app.tabs.is_empty() && app.history.is_empty());
        assert_eq!(app.ledger.pending(), 1);
        app.ledger.close_review();
        assert!(app.ledger.review.is_none());
    }

    #[test]
    fn newest_first_and_bounded() {
        let mut list = Ledger::default();
        let scope = database::WorkspaceContext::default().into();
        for n in 0..305 {
            list.add(&scope, Kind::Cancel(n), n % 2 == 0);
        }
        assert_eq!(list.records.len(), 300);
        assert_eq!(list.records.front().unwrap().operation, Kind::Cancel(304));
        assert_eq!(list.records.back().unwrap().operation, Kind::Cancel(5));
        assert!(list.snapshot().records.is_empty());
    }
}

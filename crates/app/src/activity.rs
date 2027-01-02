//! Volatile editor session details. Never serialize history into workspace snapshots.
use super::{App, Command, Connection, Event, Id, Instant, Live, milliseconds};
use std::sync::atomic::{AtomicU64, Ordering};

pub struct HistoryEntry {
    pub connection: Option<Id>,
    pub sql: String,
    session: u64,
    started: Instant,
    summary: Option<String>,
    timestamp: u64,
    duration_ms: u64,
}

impl HistoryEntry {
    pub(super) fn new(connection: Option<Id>, session: u64, sql: String) -> Self {
        Self {
            connection,
            sql,
            session,
            started: Instant::now(),
            summary: None,
            timestamp: now(),
            duration_ms: 0,
        }
    }

    pub fn caption(&self) -> String {
        format!(
            "Sessão {}  ·  {}",
            self.session,
            self.summary.as_deref().unwrap_or("Executando…")
        )
    }

    pub(super) fn finish<'a>(
        history: &'a mut [Self],
        session: u64,
        event: &Event,
    ) -> Option<&'a Self> {
        let entry = history
            .iter_mut()
            .find(|h| h.session == session && h.summary.is_none())?;
        let status = match event {
            Event::Finished(r) => {
                let rows: usize = r.sets.iter().map(|s| s.rows.len()).sum();
                if r.truncated {
                    format!("Parcial · {rows} exibidas")
                } else if r.cursor.is_some() {
                    format!("Lote · {rows} linhas")
                } else if r.sets.is_empty() {
                    format!("Concluído · {} afetadas", r.affected)
                } else {
                    format!("Concluído · {rows} linhas")
                }
            }
            Event::Disconnected(_) => "Sessão perdida".into(),
            Event::Error(s)
                if s.contains("57014") || s.contains("ORA-01013") || s.contains("cancelada") =>
            {
                "Cancelado".into()
            }
            Event::Error(_) => "Erro".into(),
            _ => return None,
        };
        entry.duration_ms = entry.started.elapsed().as_millis() as u64;
        entry.summary = Some(format!(
            "{} · {status}",
            milliseconds(entry.started.elapsed())
        ));
        Some(entry)
    }

    pub(super) fn view(&self) -> SqlView<'_> {
        SqlView {
            sql: &self.sql,
            timestamp: self.timestamp,
            duration_ms: self.duration_ms,
            summary: self.caption().into(),
            favorite: false,
        }
    }
}

pub(super) struct SqlView<'a> {
    pub sql: &'a str,
    pub timestamp: u64,
    pub duration_ms: u64,
    pub summary: std::borrow::Cow<'a, str>,
    pub favorite: bool,
}

impl<'a> From<&'a settings::SavedSql> for SqlView<'a> {
    fn from(saved: &'a settings::SavedSql) -> Self {
        Self {
            sql: &saved.sql,
            timestamp: saved.timestamp,
            duration_ms: saved.duration_ms,
            summary: saved.summary.as_str().into(),
            favorite: saved.favorite,
        }
    }
}

impl SqlView<'_> {
    pub(super) fn stored(&self) -> settings::SavedSql {
        settings::SavedSql {
            sql: self.sql.to_owned(),
            timestamp: self.timestamp,
            duration_ms: self.duration_ms,
            summary: self.summary.to_string(),
            favorite: self.favorite,
        }
    }
}

pub(super) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) fn trim(lib: &mut settings::SqlLibrary) {
    let since = now().saturating_sub(lib.days as u64 * 86_400_000);
    let mut bytes = 0;
    let mut count = 0;
    lib.entries.retain(|row| {
        if row.favorite {
            return true;
        }
        if lib.days == 0 || row.timestamp < since {
            return false;
        }
        count += 1;
        bytes += row.sql.len();
        count <= 200 && bytes <= 2 * 1024 * 1024
    });
}

pub(super) fn archive(
    history: &mut settings::SqlLibraries,
    profile: &database::Profile,
    row: &HistoryEntry,
) -> bool {
    if history.is_empty() {
        return false;
    }
    let Some(library) = history
        .get_mut(&super::parameters::scope(profile))
        .filter(|lib| lib.days > 0)
    else {
        return false;
    };
    library.entries.insert(0, row.view().stored());
    trim(library);
    true
}

#[derive(PartialEq, Eq, Default, Clone, Copy, Debug)]
pub enum Transaction {
    #[default]
    Idle,
    Open,
    Aborted,
    Unknown,
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum TxRequest {
    Inspect,
    Commit,
    Rollback,
    Savepoint(u32),
    RollbackTo(u32),
    Release(u32),
}

impl Transaction {
    pub(crate) fn allows(self, request: TxRequest) -> bool {
        match request {
            TxRequest::Inspect => true,
            TxRequest::Commit | TxRequest::Savepoint(_) | TxRequest::Release(_) => {
                self == Self::Open
            }
            TxRequest::Rollback | TxRequest::RollbackTo(_) => {
                matches!(self, Self::Open | Self::Aborted)
            }
        }
    }
}

pub struct Activity {
    pub number: u64,
    pub transaction: Transaction,
    pub pending: Option<TxRequest>,
    pub tabs: Vec<Id>,
    pub(super) savepoints: Vec<u32>,
    pub(super) observed: Option<Instant>,
    pub(super) last_command: Option<Instant>,
    pub(super) sequence: u32,
    pub(super) inspect_after_refresh: bool,
}

impl Default for Activity {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            number: NEXT.fetch_add(1, Ordering::Relaxed),
            transaction: Transaction::Idle,
            pending: None,
            tabs: Vec::new(),
            savepoints: Vec::new(),
            observed: None,
            last_command: None,
            sequence: 0,
            inspect_after_refresh: false,
        }
    }
}

impl Activity {
    pub(super) fn track(&mut self, tab: Id) {
        self.last_command = Some(Instant::now());
        if !self.tabs.contains(&tab) {
            self.tabs.push(tab);
        }
        self.inspect_after_refresh = true;
    }

    pub(super) fn marker(&self, n: u32) -> String {
        // Unquoted ASCII identifiers work even with the 30 byte Oracle limit.
        format!("DBR_{:X}_{n:X}", self.number)
    }

    fn command(&self, request: TxRequest, engine: database::Engine) -> Result<Command, String> {
        if !self.transaction.allows(request) {
            return Err("O estado da transação mudou. Verifique a sessão.".into());
        }
        Ok(match request {
            TxRequest::Inspect => Command::CheckTransaction,
            TxRequest::Commit => Command::Execute("COMMIT".into()),
            TxRequest::Rollback => Command::Execute("ROLLBACK".into()),
            TxRequest::Savepoint(n)
                if self.sequence.checked_add(1) == Some(n) && self.savepoints.len() < 64 =>
            {
                let verb = if engine == database::Engine::SqlServer {
                    "SAVE TRANSACTION"
                } else {
                    "SAVEPOINT"
                };
                Command::Execute(format!("{verb} {}", self.marker(n)))
            }
            TxRequest::RollbackTo(n) if self.savepoints.contains(&n) => {
                let verb = if engine == database::Engine::SqlServer {
                    "ROLLBACK TRANSACTION"
                } else {
                    "ROLLBACK TO SAVEPOINT"
                };
                Command::Execute(format!("{verb} {}", self.marker(n)))
            }
            TxRequest::Release(n)
                if matches!(
                    engine,
                    database::Engine::PostgreSql | database::Engine::MySql
                ) && self.savepoints.contains(&n) =>
            {
                Command::Execute(format!("RELEASE SAVEPOINT {}", self.marker(n)))
            }
            _ => return Err("O ponto de salvamento não está disponível nesta sessão.".into()),
        })
    }

    fn finished(&mut self, request: TxRequest, engine: database::Engine) {
        self.last_command = Some(Instant::now());
        match request {
            TxRequest::Savepoint(n) => {
                self.sequence = n;
                self.savepoints.push(n);
            }
            TxRequest::Release(n) if engine == database::Engine::MySql => {
                self.savepoints.retain(|v| *v != n)
            }
            TxRequest::Release(n) => self.savepoints.retain(|v| *v < n),
            TxRequest::RollbackTo(n) => self.savepoints.retain(|v| *v <= n),
            TxRequest::Commit | TxRequest::Rollback => self.savepoints.clear(),
            TxRequest::Inspect => {}
        }
    }

    pub(super) fn sent_sql(&mut self, engine: database::Engine, sql: &str) {
        // Never let a button reuse a point across COMMIT AND CHAIN, ROLLBACK,
        // implicit DDL commits or manual savepoint manipulation.
        if self.savepoints.is_empty() && self.observed.is_none() {
            return;
        }
        if engine == database::Engine::MySql && database::mysql_sql::resets_transaction(sql) {
            self.observed = None;
            self.savepoints.clear();
            return;
        }
        if engine == database::Engine::SqlServer {
            if database::mssql_sql::tokens(sql).any(|(k, t)| {
                k == database::mssql_sql::Kind::Word
                    && matches!(
                        t.to_ascii_uppercase().as_str(),
                        "COMMIT" | "ROLLBACK" | "SAVE" | "EXEC" | "EXECUTE"
                    )
            }) {
                self.observed = None;
                self.savepoints.clear();
            }
            return;
        }
        let mut first = true;
        for (kind, word) in sql_editor::tokens(engine, sql) {
            if matches!(
                kind,
                database::oracle_sql::Kind::Comment | database::oracle_sql::Kind::Space
            ) {
                continue;
            }
            if first
                && (["COMMIT", "ROLLBACK", "ABORT", "END", "PREPARE"]
                    .iter()
                    .any(|w| word.eq_ignore_ascii_case(w))
                    || engine == database::Engine::MySql
                        && [
                            "RENAME",
                            "START",
                            "LOCK",
                            "UNLOCK",
                            "ANALYZE",
                            "OPTIMIZE",
                            "REPAIR",
                            "CHECK",
                            "RESET",
                            "FLUSH",
                            "CACHE",
                            "INSTALL",
                            "UNINSTALL",
                        ]
                        .iter()
                        .any(|w| word.eq_ignore_ascii_case(w))
                    || engine != database::Engine::PostgreSql
                        && [
                            "CREATE", "ALTER", "DROP", "TRUNCATE", "GRANT", "REVOKE", "BEGIN",
                            "DECLARE", "CALL",
                        ]
                        .iter()
                        .any(|w| word.eq_ignore_ascii_case(w)))
            {
                self.observed = None;
                self.savepoints.clear();
                return;
            }
            if first
                && (word.eq_ignore_ascii_case("SAVEPOINT") || word.eq_ignore_ascii_case("RELEASE"))
            {
                self.savepoints.clear();
            }
            first = word == ";";
        }
    }

    pub fn label(&self) -> &'static str {
        match (self.pending, self.transaction) {
            (Some(TxRequest::Commit), _) => "Confirmando…",
            (Some(TxRequest::Rollback), _) => "Revertendo…",
            (Some(TxRequest::Inspect), _) => "Verificando…",
            (Some(TxRequest::Savepoint(_)), _) => "Criando ponto…",
            (Some(TxRequest::RollbackTo(_)), _) => "Revertendo até o ponto…",
            (Some(TxRequest::Release(_)), _) => "Liberando ponto…",
            (None, Transaction::Idle) => "Sem transação",
            (None, Transaction::Open) => "Transação aberta",
            (None, Transaction::Aborted) => "Transação abortada",
            (None, Transaction::Unknown) => "Estado incerto",
        }
    }
}

impl App {
    pub(crate) fn transaction_ready(&self, conn: &Connection) -> bool {
        conn.connecting.is_none()
            && !conn.live.as_ref().is_some_and(Live::busy)
            && !self
                .tabs
                .iter()
                .any(|t| t.connection == Some(conn.id) && t.running())
    }

    pub(crate) fn can_change_autocommit(&self, conn: &Connection) -> bool {
        self.transaction_ready(conn)
            && conn
                .live
                .as_ref()
                .is_none_or(|l| l.activity.transaction == Transaction::Idle)
    }

    pub(crate) fn set_autocommit(&mut self, id: Id, enabled: bool) {
        let Some(index) = self.connections.iter().position(|c| c.id == id) else {
            return;
        };
        let conn = &self.connections[index];
        if conn.profile.autocommit == enabled || !self.can_change_autocommit(conn) {
            return;
        }
        let conn = &mut self.connections[index];
        conn.profile.autocommit = enabled;
        if conn.saved {
            self.persist();
        }
    }
}

impl Live {
    pub fn transaction_request(&mut self, request: TxRequest) -> Result<(), String> {
        if self.busy() {
            return Err("A sessão está ocupada.".into());
        }
        let command = self.activity.command(request, self.session.engine)?;
        self.session.send(command)?;
        self.activity.pending = Some(request);
        Ok(())
    }

    pub(super) fn transaction_response(
        &mut self,
        request: TxRequest,
        event: &Event,
    ) -> Result<(), String> {
        self.activity.transaction = Transaction::Unknown;
        match (request, event) {
            (TxRequest::Inspect, Event::TransactionOpen(false)) => {
                self.activity.transaction = Transaction::Idle;
                self.activity.tabs.clear();
                self.activity.observed = None;
                self.activity.last_command = None;
                self.activity.savepoints.clear();
            }
            (TxRequest::Inspect, Event::TransactionOpen(true)) => {
                self.activity.observed.get_or_insert_with(Instant::now);
                self.activity.transaction = Transaction::Open
            }
            (TxRequest::Inspect, Event::TransactionAborted) => {
                self.activity.observed.get_or_insert_with(Instant::now);
                self.activity.transaction = Transaction::Aborted
            }
            (_, Event::Finished(_)) if request != TxRequest::Inspect => {
                self.activity.finished(request, self.session.engine);
                self.transaction_request(TxRequest::Inspect)?;
            }
            (_, Event::Error(e) | Event::Disconnected(e)) => return Err(e.clone()),
            _ => return Err("Resposta inesperada ao consultar a transação.".into()),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use database::Engine;

    #[test]
    fn mysql_session_variables_and_release_preserve_other_savepoints() {
        let mut state = Activity::default();
        let engine = Engine::MySql;
        for n in 1..=3 {
            state.finished(TxRequest::Savepoint(n), engine);
        }
        state.finished(TxRequest::Release(2), engine);
        state.sent_sql(engine, "SET @n := 3; SELECT @n");
        assert_eq!(state.savepoints, [1, 3]);
        state.sent_sql(engine, "SET @@SESSION.autocommit = 1");
        assert!(state.savepoints.is_empty());
    }

    #[test]
    fn savepoints_are_scoped_acknowledged_and_trimmed_in_server_order() {
        let mut state = Activity::default();
        let pg = Engine::PostgreSql;
        assert!(state.command(TxRequest::Savepoint(1), pg).is_err());
        state.transaction = Transaction::Open;
        for n in 1..=3 {
            assert!(
                matches!(state.command(TxRequest::Savepoint(n),pg),Ok(Command::Execute(sql)) if sql==format!("SAVEPOINT {}",state.marker(n)))
            );
            assert!(state.command(TxRequest::RollbackTo(n), pg).is_err());
            state.finished(TxRequest::Savepoint(n), pg);
        }
        state.sent_sql(
            pg,
            "SELECT 'COMMIT AND CHAIN' /* ROLLBACK */; INSERT INTO t VALUES (2)",
        );
        assert_eq!(state.savepoints, [1, 2, 3]);
        state.transaction = Transaction::Aborted;
        assert!(state.command(TxRequest::Release(2), pg).is_err());
        assert!(
            matches!(state.command(TxRequest::RollbackTo(2),pg),Ok(Command::Execute(sql)) if sql.starts_with("ROLLBACK TO SAVEPOINT DBR_"))
        );
        state.finished(TxRequest::RollbackTo(2), pg);
        assert_eq!(state.savepoints, [1, 2]);
        state.transaction = Transaction::Open;
        assert!(
            state
                .command(TxRequest::Release(2), Engine::Oracle)
                .is_err()
        );
        assert!(state.command(TxRequest::Release(2), pg).is_ok());
        state.finished(TxRequest::Release(2), pg);
        assert_eq!(state.savepoints, [1]);
        state.sent_sql(pg, "UPDATE t SET x=1; /* fim */ COMMIT AND CHAIN;");
        assert!(state.savepoints.is_empty());
        state.finished(TxRequest::Savepoint(4), pg);
        state.sent_sql(Engine::Oracle, "ALTER TABLE t ADD id number");
        assert!(state.savepoints.is_empty());
    }
}

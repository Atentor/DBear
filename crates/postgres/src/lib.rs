//! Native PostgreSQL sessions and logical backups. All I/O runs off the UI thread.
pub mod admin;
pub mod backup;
mod catalog;
mod cursor;
pub mod debug;
mod definition;
mod grid_save;
mod grid_source;
mod query;
mod sessions;
mod table_ddl;
mod tls;

use cursor::Cursor;
use database::{Command, Event, Profile, ServerInfo, TlsMode};
pub use query::supports_binds;
use std::cell::{Cell, RefCell};
use std::error::Error as _;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::mpsc as channel;
use tokio::time::timeout;
use tokio_postgres::config::SslMode;
use tokio_postgres::error::{ErrorPosition, Severity};
use tokio_postgres::tls::MakeTlsConnect;
use tokio_postgres::{Client, Config, Error, NoTls, Socket};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const CANCEL_TIMEOUT: Duration = Duration::from_secs(4);
const PING_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq)]
enum State {
    Connecting,
    Ready,
    Running,
    Cancelling,
    Closed,
}

enum Request {
    Run {
        command: Command,
        expected: Option<database::SessionContext>,
        autocommit: bool,
        save: Option<Arc<grid_save::Control>>,
    },
    Cancel,
}

/// Dropping the sole request sender stops the worker even during login or a query.
pub struct Session {
    requests: channel::UnboundedSender<Request>,
    events: mpsc::Receiver<Event>,
    state: Cell<State>,
    save: RefCell<Option<Arc<grid_save::Control>>>,
    monitor: bool,
}

pub struct Provider;

impl database::DatabaseProvider for Provider {
    fn open(
        &self,
        profile: Profile,
        password: String,
        purpose: database::SessionPurpose,
        wake: database::Wake,
    ) -> Box<dyn database::DatabaseSession> {
        Box::new(Session::start(
            profile,
            password,
            purpose == database::SessionPurpose::Monitor,
            wake,
        ))
    }

    fn quick_sql(&self, query: database::QuickQuery) -> &'static str {
        match query {
            database::QuickQuery::Tables => {
                "SELECT table_schema, table_name\nFROM information_schema.tables\nWHERE table_type = 'BASE TABLE'\n  AND table_schema = pg_catalog.current_schema()\nORDER BY table_schema, table_name;"
            }
            database::QuickQuery::Sizes => {
                "SELECT schemaname AS schema, relname AS tabela,\n       pg_size_pretty(pg_total_relation_size(relid)) AS tamanho\nFROM pg_catalog.pg_stat_user_tables\nWHERE schemaname = pg_catalog.current_schema()\nORDER BY pg_total_relation_size(relid) DESC;"
            }
        }
    }
}

impl database::DatabaseSession for Session {
    fn send(&self, command: Command) -> Result<(), String> {
        self.send(command)
    }
    fn send_with_autocommit(&self, command: Command, autocommit: bool) -> Result<(), String> {
        self.send_with_autocommit(command, autocommit)
    }
    fn send_scoped(
        &self,
        expected: &database::SessionContext,
        command: Command,
        mode: Option<bool>,
    ) -> Result<(), String> {
        self.submit(command, mode.unwrap_or(true), Some(expected.clone()))
    }
    fn try_recv(&self) -> Option<Event> {
        self.try_recv()
    }
    fn cancel(&self) {
        self.cancel()
    }
    fn operation_status(&self) -> Option<database::OperationStatus> {
        self.save.borrow().as_ref().map(|save| save.status())
    }
}

impl Session {
    pub fn connect(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::start(profile, password, false, wake)
    }

    pub fn connect_monitor(
        profile: Profile,
        password: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::start(profile, password, true, wake)
    }

    fn start(
        profile: Profile,
        password: String,
        monitor: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let (requests, inbox) = channel::unbounded_channel();
        // PostgreSQL escapes non-ASCII characters in application_name.
        let application = if monitor { "DBear - Sessoes" } else { "DBear" };
        let (sender, events) = mpsc::channel();
        let worker = sender.clone();
        let started = std::thread::Builder::new()
            .name("postgres".into())
            .spawn(move || {
                let emit = |event| {
                    if worker.send(event).is_ok() {
                        wake();
                    }
                };
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|rt| {
                        rt.block_on(connect(profile, password, application, inbox, &emit))
                    });
                if let Err(error) = result {
                    emit(Event::Disconnected(error));
                }
            });
        if let Err(error) = started {
            let _ = sender.send(Event::Disconnected(error.to_string()));
        }
        Self {
            requests,
            events,
            state: Cell::new(State::Connecting),
            save: RefCell::default(),
            monitor,
        }
    }

    pub fn send(&self, command: Command) -> Result<(), String> {
        self.send_with_autocommit(command, true)
    }

    /// No queuing or automatic replay, including after connection loss.
    pub fn send_with_autocommit(&self, command: Command, autocommit: bool) -> Result<(), String> {
        self.submit(command, autocommit, None)
    }
    fn submit(
        &self,
        command: Command,
        autocommit: bool,
        expected: Option<database::SessionContext>,
    ) -> Result<(), String> {
        if matches!(command, Command::LoadLobs(_) | Command::SaveLob(_)) {
            return Err("Operação exclusiva do Oracle nativo.".into());
        }
        match self.state.get() {
            State::Connecting => return Err("A conexão ainda está em andamento.".into()),
            State::Closed => return Err("A conexão foi encerrada.".into()),
            State::Running => return Err("Aguarde o término da operação atual.".into()),
            State::Cancelling => return Err("Aguarde o término do cancelamento.".into()),
            State::Ready => {}
        }
        if self.monitor
            != matches!(
                command,
                Command::ListSessions
                    | Command::ControlSession(..)
                    | Command::ExplainSession(_)
                    | Command::ExplainSelection { .. }
            )
        {
            return Err("Operação incompatível com o tipo de conexão.".into());
        }
        if let Command::Execute(sql)
        | Command::Interactive { sql, .. }
        | Command::ApplyDdl(sql)
        | Command::ApplyTableDdl { sql, .. }
        | Command::ReplaceDefinition { sql, .. }
        | Command::GridQuery(sql)
        | Command::GridScript(sql)
        | Command::TableData(sql) = &command
        {
            if sql.contains('\0') {
                return Err("O SQL contém um caractere nulo.".into());
            }
            database::postgres_sql::check_copy(sql)?;
        }
        let save = matches!(command, Command::SaveGrid(_)).then(Arc::default);
        self.requests
            .send(Request::Run {
                command,
                autocommit,
                expected,
                save: save.clone(),
            })
            .map_err(|_| "A conexão foi encerrada.".to_owned())?;
        self.save.replace(save);
        self.state.set(State::Running);
        Ok(())
    }

    pub fn try_recv(&self) -> Option<Event> {
        let event = match self.events.try_recv() {
            Ok(event) => event,
            Err(mpsc::TryRecvError::Disconnected) if self.state.get() != State::Closed => {
                Event::Disconnected("A sessão PostgreSQL foi interrompida.".into())
            }
            Err(_) => return None,
        };
        self.save.take();
        self.state.set(match &event {
            Event::Disconnected(_) => State::Closed,
            _ => State::Ready,
        });
        Some(event)
    }

    pub fn cancel(&self) {
        if self.state.get() == State::Running {
            if let Some(save) = &*self.save.borrow()
                && !save.cancel()
            {
                return;
            }
            self.state.set(State::Cancelling);
            let _ = self.requests.send(Request::Cancel);
        }
    }
}

fn config(profile: &Profile, password: String, application: &str) -> Result<Config, String> {
    if profile.engine != database::Engine::PostgreSql {
        return Err("Perfil incompatível com o provedor PostgreSQL.".into());
    }
    if profile.host.trim().is_empty()
        || profile.port == 0
        || profile.database.trim().is_empty()
        || profile.user.trim().is_empty()
    {
        return Err("Informe host, porta, banco de dados e usuário.".into());
    }
    let mut config = Config::new();
    config
        .host(profile.host.trim())
        .port(profile.port)
        .dbname(&profile.database)
        .user(&profile.user)
        .password(password)
        .application_name(application)
        .connect_timeout(CONNECT_TIMEOUT)
        .ssl_mode(match profile.tls {
            TlsMode::VerifyFull | TlsMode::Require => SslMode::Require,
            TlsMode::Disable => SslMode::Disable,
        });
    Ok(config)
}

async fn connect(
    profile: Profile,
    password: String,
    application: &str,
    inbox: channel::UnboundedReceiver<Request>,
    emit: &impl Fn(Event),
) -> Result<(), String> {
    let config = config(&profile, password, application)?;
    let tls = match profile.tls {
        TlsMode::VerifyFull => tls::verify_full(profile.ca_file.trim())?,
        TlsMode::Require => tls::require()?,
        TlsMode::Disable => {
            return serve(config, NoTls, inbox, emit, &profile).await;
        }
    };
    serve(config, tls, inbox, emit, &profile).await
}

async fn serve<T: MakeTlsConnect<Socket> + Clone>(
    config: Config,
    tls: T,
    mut inbox: channel::UnboundedReceiver<Request>,
    emit: &impl Fn(Event),
    profile: &Profile,
) -> Result<(), String> {
    let login = async move {
        let started = Instant::now();
        let (client, connection) = config.connect(tls.clone()).await.map_err(describe)?;
        let version = connection
            .parameter("server_version")
            .unwrap_or_default()
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        Ok::<_, String>((client, connection, version, started, tls))
    };
    // Until the first event, closing the window is the only possible input.
    let (mut client, mut connection, version, started, tls) = tokio::select! {
        _ = inbox.recv() => return Ok(()),
        result = timeout(CONNECT_TIMEOUT, login) => {
            result.map_err(|_| "Tempo esgotado ao conectar ao PostgreSQL.".to_owned())??
        }
    };
    // The Connection future normally only logs notices. Poll messages directly
    // so INFO from VERBOSE stays with the single command in flight.
    let notices = RefCell::new(String::new());
    let drive = async {
        use tokio_postgres::AsyncMessage;
        while let Some(message) = std::future::poll_fn(|cx| connection.poll_message(cx)).await {
            if let AsyncMessage::Notice(info) = message.map_err(describe)? {
                const LIMIT: usize = 1024 * 1024;
                let mut log = notices.borrow_mut();
                if log.len() >= LIMIT {
                    continue;
                }
                let line = format!("{}: {}\n", info.severity(), info.message());
                if log.len() + line.len() > LIMIT {
                    let end = line.floor_char_boundary(LIMIT - log.len());
                    log.push_str(&line[..end]);
                    log.push_str("\nMensagens limitadas a 1 MiB.\n");
                } else {
                    log.push_str(&line);
                }
            }
        }
        Err("O PostgreSQL encerrou a conexão.".into())
    };
    tokio::select! {
        result = drive => result,
        result = async {
            let context = database::SessionContext::from(workspace_context(&client, profile).await?);
            emit(Event::Connected(ServerInfo { context: context.clone(), oracle_context: None, version, connect_elapsed: started.elapsed() }));
            process(&mut client, tls, inbox, emit, &notices, profile.show_all_databases, &context).await
        } => result,
    }
}

const SESSION_IDENTITY: &str = "SELECT pg_catalog.current_database()::text, session_user::text, pg_catalog.current_schema()::text, pg_catalog.current_setting('search_path'), current_user::text";

async fn workspace_context(
    client: &Client,
    profile: &Profile,
) -> Result<database::WorkspaceContext, String> {
    let requested = profile.schema.as_str();
    if !requested.is_empty() {
        // set_config accepts a bound search_path. quote_ident keeps a comma or quote
        // inside a schema name from introducing another search path entry.
        let changed = client.query_opt(
            "SELECT pg_catalog.set_config('search_path', pg_catalog.quote_ident(nspname), false)
             FROM pg_catalog.pg_namespace WHERE nspname::text = $1 AND pg_catalog.has_schema_privilege(oid, 'USAGE')",
            &[&requested]).await.map_err(describe)?;
        if changed.is_none() {
            return Err("O schema escolhido não existe ou requer USAGE.".into());
        }
    }
    let row = client
        .query_one(SESSION_IDENTITY, &[])
        .await
        .map_err(describe)?;
    let mut context = database::WorkspaceContext::from_login(
        profile,
        row.get(0),
        row.get(1),
        row.get::<_, Option<String>>(2).unwrap_or_default(),
    );
    context.search_path = Some(row.get(3));
    let role: String = row.get(4);
    context.effective_role = (role != context.user).then_some(role);
    profile.verify_workspace(&context)?;
    if !requested.is_empty() {
        context.check_owner(requested)?;
    }
    Ok(context)
}

async fn process<T: MakeTlsConnect<Socket> + Clone>(
    client: &mut Client,
    tls: T,
    mut inbox: channel::UnboundedReceiver<Request>,
    emit: &impl Fn(Event),
    notices: &RefCell<String>,
    show_all_databases: bool,
    workspace: &database::SessionContext,
) -> Result<(), String> {
    let token = client.cancel_token();
    let mut active: Option<Cursor> = None;
    // The last explicit check describes the user's transaction. Closing an
    // automatic cursor rolls back only its own transaction, and closing a
    // cursor in the user's transaction leaves that transaction open.
    let mut confirmed_transaction = None;
    loop {
        let request = if let Some(cursor) = &mut active {
            tokio::select! {
                request = inbox.recv() => request,
                _ = timeout(cursor::IDLE, &mut cursor.released) => {
                    active.take().unwrap().close(client).await.map_err(describe)?;
                    continue;
                }
            }
        } else {
            inbox.recv().await
        };
        let Some(request) = request else { break };
        // Discard a cancellation that arrived after completion, before the next command.
        let Request::Run {
            command,
            autocommit,
            expected,
            save,
        } = request
        else {
            continue;
        };
        if expected
            .as_ref()
            .is_some_and(|ctx| !ctx.same_session(workspace))
        {
            emit(Event::Error(
                "A sessão PostgreSQL pertence a outro workspace.".into(),
            ));
            continue;
        }
        if let Err(error) = workspace.check_command(&command) {
            emit(Event::Error(error));
            continue;
        }
        // Protocol Sync also works in an aborted transaction. Leave the cursor,
        // notices and last confirmed transaction state for the next real command.
        if matches!(command, Command::Ping) {
            timeout(PING_TIMEOUT, client.check_connection())
                .await
                .map_err(|_| "Tempo esgotado ao verificar a conexão PostgreSQL.".to_owned())?
                .map_err(describe)?;
            emit(Event::Pong);
            continue;
        }
        let (command, delivery) = command.into_request(database::Engine::PostgreSql);
        if let Command::FetchRows(handle)
        | Command::FetchBulkBatch(handle)
        | Command::FetchExportBatch(handle) = &command
        {
            if handle.lease.is_closed() || active.as_ref().is_none_or(|c| c.id != handle.id) {
                emit(Event::Error(
                    "Cursor encerrado. Execute a consulta novamente.".into(),
                ));
                continue;
            }
        } else if !matches!(command, Command::CheckTransaction)
            && let Some(cursor) = active.take()
        {
            cursor.close(client).await.map_err(describe)?;
        }
        // A tab can close or cancel between enqueue and the first poll of the
        // operation. In that case do not dispatch any SQL to the server.
        match inbox.try_recv() {
            Ok(Request::Cancel) => {
                emit(Event::Error("Operação cancelada antes da execução.".into()));
                continue;
            }
            Err(channel::error::TryRecvError::Disconnected) => return Ok(()),
            Err(channel::error::TryRecvError::Empty) => {}
            Ok(Request::Run { .. }) => return Err("Comandos sobrepostos na mesma sessão.".into()),
        }
        let executing_sql = matches!(
            command,
            Command::Execute(_)
                | Command::ApplyDdl(_)
                | Command::GridQuery(_)
                | Command::GridScript(_)
                | Command::TableData(_)
        );
        let table = matches!(command, Command::TableData(_));
        let script = matches!(command, Command::GridScript(_));
        let read_only = delivery.as_ref().is_some_and(|request| request.read_only);
        // No other command can run on this socket between requests. Consume
        // the observation once, since any SQL can change the session state.
        let previous_transaction = confirmed_transaction.take();
        notices.borrow_mut().clear();
        let outcome = {
            let operation = async {
                // Close any automatic read cursor before testing the real session.
                // Manual work belongs to the user even after a cursor or tab closes.
                if expected.is_some()
                    || matches!(
                        &command,
                        Command::ApplyDdl(_)
                            | Command::ApplyTableDdl { .. }
                            | Command::ReplaceDefinition { .. }
                            | Command::SaveGrid(_)
                    )
                {
                    let current = client.query_one(SESSION_IDENTITY, &[]).await?;
                    // The IDE supplies an explicit session context for its generated
                    // work. Direct clients can intentionally operate under SET ROLE.
                    if expected.is_some()
                        && current.get::<_, &str>(4)
                            != workspace
                                .effective_role
                                .as_deref()
                                .unwrap_or(&workspace.user)
                    {
                        return Ok(Event::Error(format!(
                            "Papel efetivo alterado para {}. Restaure o papel original antes de usar esta ferramenta.",
                            current.get::<_, &str>(4)
                        )));
                    }
                    if current.get::<_, &str>(0) != workspace.database
                        || current.get::<_, &str>(1) != workspace.user
                        || current.get::<_, Option<&str>>(2).unwrap_or_default() != workspace.schema
                        || Some(current.get::<_, &str>(3)) != workspace.search_path.as_deref()
                    {
                        return Ok(Event::Error("O usuário, schema ou search_path da sessão mudou. Restaure o contexto do workspace antes de usar esta ferramenta.".into()));
                    }
                }
                let manual = !read_only
                    && !autocommit
                    && query::needs_transaction(&command, &mut notices.borrow_mut());
                let transaction_open = || async {
                    match previous_transaction {
                        Some(open) => Ok(open),
                        None => cursor::transaction_open(client).await,
                    }
                };
                if manual && !transaction_open().await? {
                    client.batch_execute("BEGIN").await?;
                }
                match command {
                    Command::Ping
                    | Command::Interactive { .. }
                    | Command::LoadLobs(_)
                    | Command::SaveLob(_) => unreachable!(),
                    Command::CheckTransaction => match &active {
                        Some(cursor) => Ok(Event::TransactionOpen(!cursor.owned())),
                        None => match cursor::transaction_open(client).await {
                            Ok(open) => Ok(Event::TransactionOpen(open)),
                            Err(error)
                                if error.code()
                                    == Some(
                                        &tokio_postgres::error::SqlState::IN_FAILED_SQL_TRANSACTION,
                                    ) =>
                            {
                                Ok(Event::TransactionAborted)
                            }
                            Err(error) => Err(error),
                        },
                    },
                    Command::LoadCatalog => catalog::load(
                        client,
                        &workspace.schema,
                        show_all_databases,
                        database::CatalogScope::Full,
                    )
                    .await
                    .map(Event::Catalog),
                    Command::LoadMetadata(scope) => {
                        catalog::load(client, &workspace.schema, show_all_databases, scope)
                            .await
                            .map(Event::Catalog)
                    }
                    Command::ListDatabases => {
                        catalog::databases(client).await.map(Event::Databases)
                    }
                    Command::ListSessions => sessions::list(client).await.map(Event::Sessions),
                    Command::ControlSession(target, action) => {
                        sessions::control(client, target, action).await
                    }
                    Command::ExplainSession(target) => sessions::explain(client, target).await,
                    Command::ExplainSelection { sql, measure } => {
                        sessions::selection(client, &sql, measure).await
                    }
                    Command::Execute(sql) | Command::ApplyDdl(sql) => {
                        query::run(client, &sql, query::Mode::Limited)
                            .await
                            .map(Event::Finished)
                    }
                    Command::ApplyTableDdl {
                        sql,
                        schema,
                        table,
                        oid,
                        column,
                    } => Ok(table_ddl::apply(
                        client, &sql, &schema, &table, oid, column, autocommit,
                    )
                    .await),
                    Command::ReplaceDefinition {
                        sql,
                        original,
                        query,
                        schema,
                        oid,
                    } => Ok(definition::apply(
                        client, &sql, &original, &query, &schema, oid, autocommit,
                    )
                    .await),
                    Command::FetchRows(handle) => {
                        Cursor::fetch(client, &mut active, handle, database::QUERY_BATCH_SIZE)
                            .await
                            .map(Event::Finished)
                    }
                    Command::FetchBulkBatch(handle) | Command::FetchExportBatch(handle) => {
                        Cursor::fetch(client, &mut active, handle, database::MAX_ROWS)
                            .await
                            .map(Event::Finished)
                    }
                    Command::GridQuery(sql)
                    | Command::GridScript(sql)
                    | Command::TableData(sql) => {
                        let parsed = query::single_query(&sql);
                        let binds = delivery.as_ref().map_or(&[][..], |d| d.binds.as_slice());
                        let read_query = parsed
                            .as_deref()
                            .is_some_and(|q| query::read_select(q, !binds.is_empty()));
                        let mut result = if read_only {
                            if !read_query {
                                return Ok(Event::Error(
                                    "Modo somente leitura. Execute uma consulta SELECT por vez."
                                        .into(),
                                ));
                            }
                            if transaction_open().await? {
                                return Ok(Event::Error(
                                    "Finalize a transação em andamento antes de executar em modo somente leitura.".into(),
                                ));
                            }
                            Cursor::open(client, &sql, &mut active, true, delivery.as_ref()).await?
                        } else if !table && !script && read_query {
                            let owned = !manual && !transaction_open().await?;
                            Cursor::open(client, &sql, &mut active, owned, delivery.as_ref())
                                .await?
                        } else if !binds.is_empty() {
                            if !supports_binds(&sql, script) {
                                return Ok(Event::Error(
                                    "Comando incompatível com parâmetros vinculados.".into(),
                                ));
                            }
                            database::QueryResult {
                                affected: query::execute_bound(client, &sql, binds).await?,
                                ..Default::default()
                            }
                        } else {
                            let mode = if table {
                                query::Mode::Batch
                            } else {
                                query::Mode::Script
                            };
                            let result = query::run(client, &sql, mode).await?;
                            if read_query
                                && let Some(delivery) = &delivery
                                && let [set] = result.sets.as_slice()
                            {
                                delivery.preview(set);
                            }
                            result
                        };
                        result.read_query = read_query;
                        result.grid = Some(match (read_only, result.sets.as_mut_slice()) {
                            (true, _) => Err("Modo somente leitura.".into()),
                            (false, [set]) => {
                                grid_source::identify(
                                    client,
                                    &sql,
                                    parsed.as_deref(),
                                    set,
                                    binds.len(),
                                )
                                .await
                            }
                            (false, _) => {
                                Err("A edição requer um único resultado de uma tabela.".into())
                            }
                        });
                        if let Some(delivery) = &delivery {
                            result.elapsed = delivery.elapsed();
                        }
                        Ok(Event::Finished(result))
                    }
                    Command::SaveGrid(batch) => Ok(
                        match grid_save::apply(client, batch, save.as_ref().unwrap(), autocommit)
                            .await
                        {
                            Ok(saved) => Event::GridSaved(saved),
                            Err(grid_save::SaveError::Rejected(message)) => Event::Error(message),
                            Err(grid_save::SaveError::Uncertain(message)) => {
                                Event::GridSaveUncertain(message)
                            }
                        },
                    ),
                }
            };
            tokio::pin!(operation);
            tokio::select! {
                biased;
                result = &mut operation => result,
                request = inbox.recv() => {
                    // Cancel through a separate socket, with the original TLS policy. Keep
                    // the session busy until PostgreSQL reports the actual query outcome.
                    // A save may already have reached rollback since the UI
                    // requested a stop. Do not send a late interrupt then.
                    let interrupt = save.as_ref().is_none_or(|control| control.canceled());
                    if interrupt {
                        let result = timeout(CANCEL_TIMEOUT, token.cancel_query(tls.clone())).await;
                        // A canceled batch checks its local flag before COMMIT.
                        // Preserve a user's transaction even if the auxiliary
                        // socket fails. lock_timeout bounds a lock wait.
                        if save.is_none() && !matches!(result, Ok(Ok(()))) {
                            return Err("Não foi possível confirmar o cancelamento. Sessão encerrada. Confira o resultado antes de reenviar o SQL.".into());
                        }
                    }
                    if request.is_none() {
                        return Ok(());
                    }
                    // Only a session drop can interrupt this wait. Never send a second cancel.
                    tokio::select! {
                        result = &mut operation => result,
                        _ = inbox.recv() => return Ok(()),
                    }
                }
            }
        };
        let automatic_cursor = active
            .as_ref()
            .is_some_and(|cursor| cursor.owned() && !cursor.editor_read_only());
        if outcome.is_err()
            && let Some(cursor) = active.take()
        {
            cursor.failed(client).await.map_err(describe)?;
        }
        match outcome {
            Ok(Event::TransactionOpen(open)) => {
                confirmed_transaction = Some(open);
                emit(Event::TransactionOpen(open));
            }
            Ok(Event::Finished(mut result)) => {
                if let Some(Ok(target)) = &result.grid
                    && let Err(error) = workspace.check_owner(&target.schema)
                {
                    result.grid = Some(Err(error));
                }
                result.notices.push_str(&notices.take());
                emit(Event::Finished(result));
            }
            Ok(Event::Disconnected(error)) => return Err(error),
            Ok(event) => emit(event),
            Err(error)
                if automatic_cursor
                    && error.code()
                        == Some(&tokio_postgres::error::SqlState::READ_ONLY_SQL_TRANSACTION) =>
            {
                emit(Event::Error(format!(
                    "{}\nA consulta paginada usa somente leitura. Para gravar, revise o conteúdo da aba e use Executar script (Ctrl+Shift+Enter).",
                    describe(error)
                )));
            }
            // A server-initiated shutdown may reach the active query before
            // the connection future notices EOF. Publish one terminal event.
            Err(error)
                if error.as_db_error().is_some_and(|db| {
                    matches!(
                        db.parsed_severity(),
                        Some(Severity::Fatal | Severity::Panic)
                    )
                }) =>
            {
                return Err(describe(error));
            }
            Err(error) if error.as_db_error().is_some() => emit(Event::Error(describe(error))),
            // The simple-query stream reports CopyIn/CopyOut as an unexpected
            // protocol message without a source. In particular, a server waiting
            // for STDIN cannot accept the next query. Drop the socket immediately.
            Err(error) if executing_sql && !error.is_closed() && error.source().is_none() => {
                return Err("Resposta incompatível com o editor SQL. A sessão foi encerrada. COPY FROM STDIN e COPY TO STDOUT não são suportados.".into());
            }
            Err(error) => return Err(describe(error)),
        }
    }
    Ok(())
}

fn describe(error: Error) -> String {
    if let Some(db) = error.as_db_error() {
        let mut text = format!("[{}] {db}", db.code().code());
        if let Some(ErrorPosition::Original(position)) = db.position() {
            text.push_str(&format!(" (posição {position})"));
        }
        return text;
    }
    match error.source() {
        Some(source) => format!("Falha no PostgreSQL. {error}: {source}"),
        None => format!("Falha no PostgreSQL. {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Profile {
        Profile {
            host: "localhost".into(),
            user: "proprietário".into(),
            database: "Banco RestGo".into(),
            ..Profile::default()
        }
    }

    #[test]
    fn requires_explicit_database_and_tls_by_default() {
        let mut profile = profile();
        let config_tls = config(&profile, String::new(), "DBear").unwrap();
        assert_eq!(config_tls.get_application_name(), Some("DBear"));
        assert_eq!(config_tls.get_ssl_mode(), SslMode::Require);
        assert_eq!(config_tls.get_dbname(), Some("Banco RestGo"));
        assert_eq!(config_tls.get_user(), Some("proprietário"));
        profile.tls = TlsMode::Require;
        assert_eq!(
            config(&profile, String::new(), "DBear")
                .unwrap()
                .get_ssl_mode(),
            SslMode::Require
        );
        profile.tls = TlsMode::Disable;
        assert_eq!(
            config(&profile, String::new(), "DBear")
                .unwrap()
                .get_ssl_mode(),
            SslMode::Disable
        );
        profile.database.clear();
        assert!(config(&profile, String::new(), "DBear").is_err());
    }

    #[test]
    fn cancellation_is_idempotent_until_the_terminal_event_is_consumed() {
        let (requests, mut inbox) = channel::unbounded_channel();
        let (sender, events) = mpsc::channel();
        let session = Session {
            requests,
            events,
            state: Cell::new(State::Ready),
            save: RefCell::default(),
            monitor: false,
        };
        session.cancel();
        session.send(Command::Execute("SELECT 1".into())).unwrap();
        for _ in 0..5 {
            session.cancel();
        }
        assert!(matches!(
            inbox.try_recv(),
            Ok(Request::Run {
                autocommit: true,
                ..
            })
        ));
        assert!(matches!(inbox.try_recv(), Ok(Request::Cancel)));
        assert!(inbox.is_empty());
        sender.send(Event::Error("cancelado".into())).unwrap();
        session.cancel();
        assert!(inbox.is_empty());
        assert!(session.send(Command::LoadCatalog).is_err());
        assert!(matches!(session.try_recv(), Some(Event::Error(_))));
        session.send(Command::LoadCatalog).unwrap();
        session.cancel();
        assert!(matches!(inbox.try_recv(), Ok(Request::Run { .. })));
        assert!(matches!(inbox.try_recv(), Ok(Request::Cancel)));
    }

    #[test]
    fn connection_failure_wakes_ui_once_without_echoing_the_password() {
        let (wake, receiver) = mpsc::channel();
        let session = Session::connect(Profile::default(), "not-for-display".into(), move || {
            wake.send(()).unwrap();
        });
        receiver.recv_timeout(Duration::from_secs(3)).unwrap();
        let Some(Event::Disconnected(message)) = session.try_recv() else {
            panic!("expected a terminal error");
        };
        assert!(!message.contains("not-for-display"));
        assert!(session.try_recv().is_none());
        assert!(session.send(Command::LoadCatalog).is_err());
    }
}

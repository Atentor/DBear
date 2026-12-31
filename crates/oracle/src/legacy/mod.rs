//! OCI is used only for profiles which explicitly select the installed Oracle
//! Client. A failed login is never retried with a different protocol or provider.
mod catalog;
mod grid;
mod query;
mod sessions;
pub(super) mod values;

use super::{Failure, Operation, Result};
use database::{Command, Engine, Event, Profile, ServerInfo, TlsMode};
use oracle::{Connection, Version, sql_type::OracleType};
use rustls_pki_types::ServerName;
use std::{
    sync::{Arc, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(12);

impl From<oracle::Error> for Failure {
    fn from(error: oracle::Error) -> Self {
        Self::Oci(error)
    }
}

fn descriptor(profile: &Profile) -> Result<String> {
    if profile.engine != Engine::Oracle || !profile.oracle_legacy {
        return Err("Selecione o provedor Oracle com Instant Client.".into());
    }
    profile.check_oracle_wallet()?;
    if profile.tls != TlsMode::Disable {
        return Err("O provedor legado não oferece TCPS com validação de certificado e host. Use o provedor Oracle nativo para TCPS.".into());
    }
    let host = profile.host.trim();
    let name = profile.database.trim();
    if host.is_empty() || profile.port == 0 || name.is_empty() || profile.user.trim().is_empty() {
        return Err("Informe host, porta, serviço ou SID e usuário Oracle.".into());
    }
    if ServerName::try_from(host).is_err()
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-._$#".contains(&c))
    {
        return Err(
            "Informe o host e o nome de serviço ou SID, sem descritores Oracle Net.".into(),
        );
    }
    let field = if profile.oracle_sid {
        "SID"
    } else {
        "SERVICE_NAME"
    };
    Ok(format!(
        "(DESCRIPTION=(CONNECT_TIMEOUT=12)(TRANSPORT_CONNECT_TIMEOUT=12)(ADDRESS=(PROTOCOL=TCP)(HOST={host})(PORT={}))(CONNECT_DATA=({field}={name})))",
        profile.port
    ))
}

pub(super) fn connect(profile: &Profile, password: &str, monitor: bool) -> Result<Connection> {
    let address = descriptor(profile)?;
    crate::legacy_client::initialize(profile)?;
    let username = profile.user.clone();
    let secret = Zeroizing::new(password.to_owned());
    let (sender, receiver) = mpsc::channel();
    // CONNECT_TIMEOUT does not cover every DNS, driver or authentication stall
    // on older clients. A late success is dropped without issuing any SQL.
    thread::Builder::new()
        .name("oracle-oci-login".into())
        .spawn(move || {
            let login = || -> oracle::Result<Connection> {
                let mut conn = Connection::connect(&username, secret.as_str(), &address)?;
                drop(secret);
                conn.set_autocommit(false);
                conn.set_module(if monitor { "DBear - Sessoes" } else { "DBear" })?;
                conn.server_version()?;
                Ok(conn)
            };
            let _ = sender.send(login());
        })
        .map_err(|e| e.to_string())?;
    let conn = receiver
        .recv_timeout(LOGIN_TIMEOUT)
        .map_err(|err| match err {
            mpsc::RecvTimeoutError::Timeout => {
                "Tempo esgotado ao conectar pelo Oracle Instant Client."
            }
            mpsc::RecvTimeoutError::Disconnected => {
                "Falha ao iniciar a conexão pelo Oracle Instant Client."
            }
        })??;
    Ok(conn)
}

pub(super) fn transaction_open(conn: &Connection) -> Result<bool> {
    let stmt = conn.execute(
        "BEGIN :id := SYS.DBMS_TRANSACTION.LOCAL_TRANSACTION_ID(FALSE); END;",
        &[&OracleType::Varchar2(128)],
    )?;
    Ok(stmt.bind_value::<_, Option<String>>(1)?.is_some())
}

pub(super) fn serve(
    profile: &Profile,
    password: Zeroizing<String>,
    monitor: bool,
    inbox: mpsc::Receiver<(Command, Arc<Operation>)>,
    emit: &impl Fn(Event),
) -> Result<()> {
    let started = Instant::now();
    let mut conn = connect(profile, &password, monitor)?;
    drop(password);
    let (version, _) = conn.server_version()?;
    let client = Version::client()?.major();
    // Prefetch small LOBs with their locators where supported. Older
    // clients and servers can still read them on demand.
    if !monitor && version.major() >= 11 && client >= 11 {
        let _ = conn.set_oci_attr::<oracle::oci_attr::DefaultLobPrefetchSize>(&8192);
    }
    let conn = Arc::new(conn);
    // OCI_ATTR_CALL_TIMEOUT appeared in Oracle Client 18. Older clients use
    // OCIBreak via the same cancellation path, without an unsupported attribute.
    let call_timeout = client >= 18;
    if call_timeout {
        conn.set_call_timeout(Some(super::interrupt::timeout()))?;
    }
    let workspace = database::SessionContext::from(super::context::workspace(
        crate::dictionary::Dictionary::Oci(&conn),
        profile,
    )?);
    emit(Event::Connected(ServerInfo {
        version: version.to_string(),
        context: workspace.clone(),
        oracle_context: Some(crate::context::read_context(
            crate::dictionary::Dictionary::Oci(&conn),
            &Operation::default(),
        )?),
        connect_elapsed: started.elapsed(),
    }));
    let mut cursor: Option<query::Active> = None;
    let mut read_transaction = false;
    let mut configured = false;
    loop {
        if read_transaction && cursor.is_none() {
            conn.rollback()?;
            read_transaction = false;
        }
        let (command, op) = if let Some(c) = &mut cursor {
            match inbox.recv_timeout(Duration::from_millis(250)) {
                Ok(request) => request,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if c.expired() {
                        cursor.take();
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        } else {
            let Ok(request) = inbox.recv() else { break };
            request
        };
        if op.interruptible {
            op.set_oci(&conn);
        }
        let watchdog = (!call_timeout && op.interruptible)
            .then(|| op.watch_legacy())
            .transpose()?;
        let outcome = op.check().and_then(|_| {
            if op.expected.as_ref().is_some_and(|ctx| !ctx.same_session(&workspace)) {
                return Err("A sessão Oracle pertence a outro workspace.".into());
            }
            workspace.check_command(&command)?;
            if matches!(command, Command::Ping) {
                return super::ping_response(conn.ping());
            }
            if !matches!(command, Command::FetchRows(_) | Command::FetchBulkBatch(_) | Command::FetchExportBatch(_) | Command::CheckTransaction | Command::LoadMetadata(_) | Command::LoadCatalog) {
                cursor.take();
                if read_transaction {
                    conn.rollback()?;
                    read_transaction = false;
                }
            }
            if let Some(expected) = &op.context {
                workspace.check_owner(&expected.schema)?;
                if workspace.container != expected.container { return Err("Contêiner diferente do workspace.".into()); }
            }
            if op.expected.is_some() || matches!(command, Command::SaveGrid(_) | Command::ApplyDdl(_)) {
                crate::context::check_write(crate::dictionary::Dictionary::Oci(&conn), &workspace)?;
            }
            op.configure_catalog(crate::dictionary::Dictionary::Oci(&conn), &mut configured)?;
            match command {
                Command::Ping | Command::Interactive { .. } => unreachable!(),
                Command::LoadLobs(_) | Command::SaveLob(_) => Err("Operação exclusiva do Oracle nativo.".into()),
                Command::LoadCatalog => catalog::load(&conn, &op, database::CatalogScope::Full, &workspace.schema).map(Event::Catalog),
                Command::LoadMetadata(scope) => catalog::load(&conn, &op, scope, &workspace.schema).map(Event::Catalog),
                // A read-only editor cursor owns its own transaction lifecycle.
                Command::CheckTransaction if read_transaction => Ok(Event::TransactionOpen(false)),
                Command::CheckTransaction => transaction_open(&conn).map(Event::TransactionOpen),
                Command::ListDatabases => Err("O Oracle usa o serviço ou SID definido no perfil.".into()),
                Command::ListSessions | Command::ControlSession(..) | Command::ExplainSession(_) | Command::ExplainSelection { .. } => {
                    sessions::run(&conn, command)
                }
                Command::Execute(sql) => query::run(&conn, &sql, query::Mode::Execute, &mut cursor, &mut read_transaction, &op),
                Command::ApplyTableDdl { .. } | Command::ReplaceDefinition { .. } | Command::GridScript(_) => {
                    Err("Operação exclusiva do PostgreSQL.".into())
                }
                Command::ApplyDdl(sql) => {
                    if transaction_open(&conn)? {
                        return Err("Há uma transação aberta. O DDL Oracle pode confirmar alterações pendentes. Execute COMMIT ou ROLLBACK antes de continuar.".into());
                    }
                    query::run(&conn, &sql, query::Mode::Designer, &mut cursor, &mut read_transaction, &op)
                }
                Command::GridQuery(sql) => query::run(&conn, &sql, query::Mode::Editor, &mut cursor, &mut read_transaction, &op),
                Command::TableData(sql) => query::run(&conn, &sql, query::Mode::Table, &mut cursor, &mut read_transaction, &op),
                Command::FetchRows(handle) => query::fetch(false,&mut cursor, handle, database::QUERY_BATCH_SIZE, &op),
                Command::FetchBulkBatch(handle) => query::fetch(false,&mut cursor, handle, database::MAX_ROWS, &op),
                Command::FetchExportBatch(handle) => query::fetch(true,&mut cursor, handle, database::MAX_ROWS, &op),
                Command::SaveGrid(batch) => grid::apply(&conn, batch, &op).map(Event::GridSaved),
            }
        });
        op.changes
            .capture(crate::dictionary::Dictionary::Oci(&conn), &op);
        // Wait out a concurrent OCIBreak before publishing a terminal event.
        // An old request can never interrupt a new command.
        *op.finished.lock().unwrap() = true;
        drop(watchdog);
        if read_transaction && op.read_only() && outcome.is_err() {
            cursor = None;
        }
        if read_transaction && cursor.is_none() {
            conn.rollback()?;
            read_transaction = false;
        }
        match outcome {
            Ok(Event::Finished(mut result)) if op.cancelled.load(Ordering::Acquire) => {
                result.notices.push_str("O Oracle concluiu o comando sem confirmar o cancelamento. Confira o resultado antes de repetir.\n");
                emit(Event::Finished(result));
            }
            Ok(Event::Finished(mut result)) => {
                if let Some(Ok(target)) = &result.grid
                    && let Err(error) = workspace.check_owner(&target.schema)
                {
                    result.grid = Some(Err(error));
                }
                emit(Event::Finished(result));
            }
            Ok(event) => emit(event),
            Err(Failure::Uncertain(msg)) => {
                emit(Event::GridSaveUncertain(msg));
                return Err("A gravação não foi confirmada. Reconecte e confira os dados antes de tentar novamente.".into());
            }
            Err(err)
                if err.disconnected()
                    || matches!(
                        conn.status(),
                        Ok(oracle::ConnStatus::Closed | oracle::ConnStatus::NotConnected)
                    ) =>
            {
                return Err(format!("Conexão Oracle encerrada. Confira o resultado antes de executar novamente. {err}").into());
            }
            Err(err) => emit(Event::Error(err.to_string())),
        }
        op.check_after_result()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Profile {
        Profile {
            engine: Engine::Oracle,
            oracle_legacy: true,
            user: "user".into(),
            host: "example.org".into(),
            database: "ORCL.world".into(),
            port: 1521,
            tls: TlsMode::Disable,
            ..Profile::default()
        }
    }

    #[test]
    fn service_and_sid_never_guess() {
        let mut p = profile();
        let service = descriptor(&p).unwrap();
        assert!(service.contains("(SERVICE_NAME=ORCL.world)"));
        assert!(!service.contains("(SID="));
        p.oracle_sid = true;
        p.database = "XE".into();
        let sid = descriptor(&p).unwrap();
        assert!(sid.contains("(SID=XE)") && !sid.contains("SERVICE_NAME"));
    }

    #[test]
    fn reject_untrusted_descriptors_and_tls_downgrades_before_loading_oci() {
        for p in [
            Profile {
                host: "host)(PORT=999".into(),
                ..profile()
            },
            Profile {
                database: "DB)(HOST=out".into(),
                ..profile()
            },
            Profile {
                tls: TlsMode::Require,
                ..profile()
            },
            Profile {
                tls: TlsMode::VerifyFull,
                ..profile()
            },
            Profile {
                oracle_legacy: false,
                ..profile()
            },
            Profile {
                engine: Engine::PostgreSql,
                ..profile()
            },
        ] {
            assert!(descriptor(&p).is_err());
        }
    }
}

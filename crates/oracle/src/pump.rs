//! Oracle Data Pump via the database server. The worker owns a dedicated
//! session, so opening/stopping a job cannot commit the editor's transaction.
use super::{ClientConfig, Failure};
use database::Profile;
use oracle::sql_type::OracleType;
use oracledb::{Connection, DB_TYPE_NUMBER, DB_TYPE_VARCHAR};
use std::{sync::mpsc, thread};
use zeroize::Zeroizing;

#[derive(Clone, Debug)]
pub struct Request {
    pub directory: String,
    pub file: String,
    pub import: bool,
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        let dir = &self.directory;
        if dir.len() > 128
            || !dir.starts_with(|c: char| c.is_ascii_alphabetic())
            || !dir
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_$#".contains(&c))
        {
            return Err("Use o nome de um objeto DIRECTORY Oracle, sem caminho ou aspas.".into());
        }
        if self.file.len() > 200
            || !self.file.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !self.file.to_ascii_lowercase().ends_with(".dmp")
            || self.file.contains("..")
            || !self
                .file
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        {
            return Err(
                "Informe somente o arquivo .dmp, com letras, números, ponto, hífen ou sublinhado."
                    .into(),
            );
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum Status {
    Running { job: String, progress: u8 },
    Finished(Result<String, String>),
}

pub struct Job {
    rx: mpsc::Receiver<Status>,
    stop: mpsc::Sender<()>,
}

impl Job {
    pub fn start(profile: Profile, password: String, request: Request) -> Result<Self, String> {
        let password = Zeroizing::new(password);
        Self::start_with_password(profile, move || Ok(password), request)
    }

    pub fn start_with_password(
        profile: Profile,
        password: impl FnOnce() -> Result<Zeroizing<String>, String> + Send + 'static,
        request: Request,
    ) -> Result<Self, String> {
        request.validate()?;
        let (tx, rx) = mpsc::channel();
        let (stop, abort) = mpsc::channel();
        thread::Builder::new()
            .name("oracle-data-pump".into())
            .spawn(move || {
                let result = password()
                    .and_then(|pw| connect(&profile, &pw).map_err(|e| e.to_string()))
                    .and_then(|conn| perform(conn.as_ref(), &request, &tx, &abort));
                let _ = tx.send(Status::Finished(result));
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { rx, stop })
    }

    pub fn poll(&self) -> Option<Status> {
        match self.rx.try_recv() {
            Ok(event) => Some(event),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Status::Finished(Err(
                "A comunicação com o Data Pump foi interrompida. Confira o trabalho no servidor antes de repetir.".into()))),
        }
    }

    pub fn cancel(&self) {
        let _ = self.stop.send(());
    }
}

// Bind even validated filenames. Use the active schema of the private Data Pump connection. An
// import never drops or replaces existing tables. Exports never reuse dumps.
fn start_sql(oracle_10_1: bool) -> String {
    // Only 10g Release 1 may lack DBMS_ASSERT. In either case the schema
    // comes from CURRENT_SCHEMA and embedded single quotes are doubled.
    let scope = if oracle_10_1 {
        "'IN (''' || REPLACE(SYS_CONTEXT('USERENV','CURRENT_SCHEMA'),'''','''''') || ''')'"
    } else {
        "'IN (' || SYS.DBMS_ASSERT.ENQUOTE_LITERAL(REPLACE(SYS_CONTEXT('USERENV','CURRENT_SCHEMA'),'''','''''')) || ')'"
    };
    format!(
        r#"
DECLARE
    h NUMBER;
    op VARCHAR2(10) := :op;
    d VARCHAR2(128) := :dir;
    name VARCHAR2(30) := :job;
BEGIN
    h := SYS.DBMS_DATAPUMP.OPEN(op,'SCHEMA', job_name => name);
    SYS.DBMS_DATAPUMP.ADD_FILE(h, :file_name, d, filetype => SYS.DBMS_DATAPUMP.KU$_FILE_TYPE_DUMP_FILE);
    SYS.DBMS_DATAPUMP.ADD_FILE(h, name || '.log', d, filetype => SYS.DBMS_DATAPUMP.KU$_FILE_TYPE_LOG_FILE);
    SYS.DBMS_DATAPUMP.METADATA_FILTER(h, 'SCHEMA_EXPR', {scope});
    IF op = 'IMPORT' THEN
        SYS.DBMS_DATAPUMP.SET_PARAMETER(h, 'TABLE_EXISTS_ACTION', 'SKIP');
    END IF;
    SYS.DBMS_DATAPUMP.START_JOB(h);
    :result_handle := h;
EXCEPTION WHEN OTHERS THEN
    IF h IS NOT NULL THEN
        BEGIN SYS.DBMS_DATAPUMP.STOP_JOB(h,1,0,0); EXCEPTION WHEN OTHERS THEN NULL; END;
    END IF;
    RAISE;
END;"#
    )
}

const CHECK: &str = r#"
DECLARE
    st KU$_STATUS;
    state VARCHAR2(40);
    details VARCHAR2(2000);
BEGIN
    SYS.DBMS_DATAPUMP.GET_STATUS(:handle, SYS.DBMS_DATAPUMP.KU$_STATUS_JOB_ERROR
        + SYS.DBMS_DATAPUMP.KU$_STATUS_JOB_STATUS, 1, state, st);
    :job_state := state;
    :progress := NVL(st.job_status.percent_done,0);
    :errors := NVL(st.job_status.error_count,0);
    IF BITAND(st.mask, SYS.DBMS_DATAPUMP.KU$_STATUS_JOB_ERROR) != 0
        AND st.error IS NOT NULL AND st.error.COUNT > 0 THEN
        details := SUBSTR(st.error(st.error.FIRST).logtext,1,450);
    END IF;
    :message := details;
END;"#;

// KU$_STATUS is a public synonym for a versioned type on older releases.
// Make sure we can monitor jobs before starting a server-side operation.
const PREFLIGHT: &str = "DECLARE st KU$_STATUS; BEGIN IF st IS NOT NULL THEN NULL; END IF; END;";
const JOB_NAME: &str = "SELECT 'DBEAR_' || SUBSTR(RAWTOHEX(SYS_GUID()),1,21) FROM sys.dual";
const STOP: &str = "BEGIN SYS.DBMS_DATAPUMP.STOP_JOB(:1,1,0,0); END;";
const DETACH: &str = "BEGIN SYS.DBMS_DATAPUMP.DETACH(:1); END;";

struct Progress {
    state: String,
    percent: i32,
    errors: i32,
    message: Option<String>,
}

// The two drivers have different OUT bind APIs. Keep all job semantics and
// permissions in one place, including the export no-overwrite policy.
trait Pump {
    fn prepare(&self) -> crate::Result<String>;
    fn start(&self, op: &str, dir: &str, job: &str, file: &str) -> crate::Result<i32>;
    fn check(&self, handle: i32) -> crate::Result<Progress>;
    fn finish(&self, handle: i32, stop: bool) -> crate::Result<()>;
}

fn connect(profile: &Profile, password: &str) -> crate::Result<Box<dyn Pump>> {
    if profile.oracle_legacy {
        let conn = super::legacy::connect(profile, password, false)?;
        super::context::workspace(super::dictionary::Dictionary::Oci(&conn), profile)?;
        return Ok(Box::new(conn));
    }
    let conn = ClientConfig::new(profile, password)?.login(false)?;
    super::context::workspace(super::dictionary::Dictionary::Native(&conn), profile)?;
    Ok(Box::new(conn))
}

impl Pump for Connection {
    fn prepare(&self) -> crate::Result<String> {
        self.execute(PREFLIGHT, &[])?;
        Ok(self.query_row(JOB_NAME, &[])?.get(0)?)
    }

    fn start(&self, op: &str, dir: &str, job: &str, file: &str) -> crate::Result<i32> {
        let mut started = self.execute(
            &start_sql(false),
            &[&op, &dir, &job, &file, &DB_TYPE_NUMBER],
        )?;
        Ok(started.out_bind_data().get(0)?)
    }

    fn check(&self, handle: i32) -> crate::Result<Progress> {
        let data = self
            .execute(
                CHECK,
                &[
                    &handle,
                    &DB_TYPE_VARCHAR,
                    &DB_TYPE_NUMBER,
                    &DB_TYPE_NUMBER,
                    &DB_TYPE_VARCHAR,
                ],
            )?
            .out_bind_data();
        Ok(Progress {
            state: data.get(0)?,
            percent: data.get(1)?,
            errors: data.get(2)?,
            message: data.get(3)?,
        })
    }

    fn finish(&self, handle: i32, stop: bool) -> crate::Result<()> {
        self.execute(if stop { STOP } else { DETACH }, &[&handle])?;
        Ok(())
    }
}

impl Pump for oracle::Connection {
    fn prepare(&self) -> crate::Result<String> {
        self.execute(PREFLIGHT, &[])?;
        Ok(self.query_row_as(JOB_NAME, &[])?)
    }

    fn start(&self, op: &str, dir: &str, job: &str, file: &str) -> crate::Result<i32> {
        let (version, _) = self.server_version()?;
        let sql = start_sql((version.major(), version.minor()) == (10, 1));
        let stmt = self.execute(&sql, &[&op, &dir, &job, &file, &OracleType::Number(0, 0)])?;
        Ok(stmt.bind_value(5)?)
    }

    fn check(&self, handle: i32) -> crate::Result<Progress> {
        let number = OracleType::Number(0, 0);
        let stmt = self.execute(
            CHECK,
            &[
                &handle,
                &OracleType::Varchar2(40),
                &number,
                &number,
                &OracleType::Varchar2(2000),
            ],
        )?;
        Ok(Progress {
            state: stmt.bind_value(2)?,
            percent: stmt.bind_value(3)?,
            errors: stmt.bind_value(4)?,
            message: stmt.bind_value(5)?,
        })
    }

    fn finish(&self, handle: i32, stop: bool) -> crate::Result<()> {
        self.execute(if stop { STOP } else { DETACH }, &[&handle])?;
        Ok(())
    }
}

fn perform(
    conn: &dyn Pump,
    request: &Request,
    tx: &mpsc::Sender<Status>,
    abort: &mpsc::Receiver<()>,
) -> Result<String, String> {
    let job = conn.prepare().map_err(|e| {
        format!("O monitor do Data Pump não está disponível. Nenhum trabalho iniciado. {e}")
    })?;
    let label = format!("{} / {} · Log {job}.log", request.directory, request.file);
    let run = || -> Result<(), Failure> {
        if !matches!(abort.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return Err("Operação cancelada antes de iniciar.".into());
        }
        let op = if request.import { "IMPORT" } else { "EXPORT" };
        let handle = conn.start(
            op,
            &request.directory.to_ascii_uppercase(),
            &job,
            &request.file,
        )?;
        let mut progress = None;
        let mut errors = 0;
        let mut detail = None;
        let mut stopped = false;
        loop {
            if !stopped && !matches!(abort.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                conn.finish(handle, true)?;
                return Err(
                    "Trabalho interrompido. Verifique os objetos e arquivos parciais no servidor."
                        .into(),
                );
            }
            let Progress {
                state,
                percent,
                errors: count,
                message,
            } = conn.check(handle)?;
            errors = errors.max(count);
            if message.is_some() && detail.is_none() {
                detail = message;
            }
            let value = percent.clamp(0, 100) as u8;
            if progress != Some(value) {
                let _ = tx.send(Status::Running {
                    job: job.clone(),
                    progress: value,
                });
                progress = Some(value);
            }
            stopped = state == "STOPPING";
            if state == "COMPLETED" || state == "STOPPED" {
                conn.finish(handle, false)?;
                if state != "COMPLETED" || errors > 0 || detail.is_some() {
                    return Err(format!(
                        "Data Pump {state} · {errors} erro(s). {}",
                        detail.unwrap_or_default()
                    )
                    .into());
                }
                return Ok(());
            }
        }
    };
    run()
        .map(|_| format!("Data Pump concluído no servidor. {label}"))
        .map_err(|e| format!("{e}\n{label}. Verifique o trabalho {job} antes de repetir."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_directory_objects_and_one_filename_are_allowed() {
        let mut req = Request {
            directory: "DATA_PUMP_DIR".into(),
            file: "a.dmp".into(),
            import: false,
        };
        assert!(req.validate().is_ok());
        for bad in [
            "../a.dmp",
            "foo%U.dmp",
            "c:\\foo.dmp",
            "d:x.dmp",
            "file",
            "'user'.dmp",
            "a.log",
            "b ;.dmp",
        ] {
            req.file = bad.into();
            assert!(req.validate().is_err());
        }
        req.file = "file.dmp".into();
        req.directory = "C:/tmp".into();
        assert!(req.validate().is_err());
    }
}

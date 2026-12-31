//! Oracle Data Pump via the database server. The worker owns a dedicated
//! session, so opening/stopping a job cannot commit the editor's transaction.
use super::dictionary::Dictionary;
use super::{ClientConfig, Failure};
use database::Profile;
use oracle::sql_type::OracleType;
use oracledb::{Connection, DB_TYPE_NUMBER, DB_TYPE_VARCHAR};
use std::{collections::BTreeMap, sync::mpsc, thread};
use zeroize::Zeroizing;

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub directory: String,
    pub file: String,
    pub import: bool,
    pub tables: Vec<String>,
    pub source_schema: String,
    pub source_tablespace: String,
    pub target_tablespace: String,
    pub monitor: String,
}

impl Request {
    pub fn validate(&self) -> Result<(), String> {
        if !self.monitor.is_empty() {
            if self.monitor.len() != 27
                || !self.monitor.starts_with("DBEAR_")
                || !self.monitor[6..].bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Digite o identificador DBEAR_ do trabalho em andamento.".into());
            }
            return Ok(());
        }
        if !self.import
            && (!self.source_schema.is_empty()
                || !self.source_tablespace.is_empty()
                || !self.target_tablespace.is_empty())
        {
            return Err("O remapeamento só está disponível para importações.".into());
        }
        if self.source_tablespace.is_empty() != self.target_tablespace.is_empty() {
            return Err("Informe os dois tablespaces para remapear.".into());
        }
        if self.tables.len() > 24
            || self.tables.iter().any(String::is_empty)
            || self
                .tables
                .iter()
                .chain([
                    &self.source_schema,
                    &self.source_tablespace,
                    &self.target_tablespace,
                ])
                .filter(|n| !n.is_empty())
                .any(|n| {
                    n.len() > 128
                        || !n.starts_with(|c: char| c.is_ascii_alphabetic())
                        || !n
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_$#".contains(&b))
                })
        {
            return Err("Use até 24 tabelas e nomes Oracle simples, sem aspas, com letras, números, _, $ ou #.".into());
        }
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
        if profile.read_only && request.monitor.is_empty() {
            return Err("Perfil de consulta. O Data Pump cria objetos no servidor.".into());
        }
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
fn start_sql(oracle_10_1: bool, request: &Request) -> String {
    // Only 10g Release 1 may lack DBMS_ASSERT. In either case the schema
    // comes from CURRENT_SCHEMA and embedded single quotes are doubled.
    let scope = if oracle_10_1 {
        "'IN (''' || REPLACE(src,'''','''''') || ''')'"
    } else {
        "'IN (' || SYS.DBMS_ASSERT.ENQUOTE_LITERAL(REPLACE(src,'''','''''')) || ')'"
    };
    let mode = if request.tables.is_empty() {
        "SCHEMA"
    } else {
        "TABLE"
    };
    let mut filters = String::new();
    if !request.tables.is_empty() {
        let names = request
            .tables
            .iter()
            .map(|n| format!("''{n}''"))
            .collect::<Vec<_>>()
            .join(",");
        filters.push_str(&format!(
            "SYS.DBMS_DATAPUMP.METADATA_FILTER(h, 'NAME_EXPR', 'IN ({names})', 'TABLE');\n"
        ));
    }
    if !request.source_tablespace.is_empty() {
        filters.push_str(&format!(
            "SYS.DBMS_DATAPUMP.METADATA_REMAP(h, 'REMAP_TABLESPACE', '{}', '{}');\n",
            request.source_tablespace, request.target_tablespace
        ));
    }
    let source = &request.source_schema;
    format!(
        r#"
DECLARE
    h NUMBER;
    op VARCHAR2(10) := :op;
    d VARCHAR2(128) := :dir;
    name VARCHAR2(30) := :job;
    dest VARCHAR2(128) := SYS_CONTEXT('USERENV','CURRENT_SCHEMA');
    src VARCHAR2(128) := NVL('{source}',dest);
BEGIN
    h := SYS.DBMS_DATAPUMP.OPEN(op,'{mode}', job_name => name);
    SYS.DBMS_DATAPUMP.ADD_FILE(h, :file_name, d, filetype => SYS.DBMS_DATAPUMP.KU$_FILE_TYPE_DUMP_FILE);
    SYS.DBMS_DATAPUMP.ADD_FILE(h, name || '.log', d, filetype => SYS.DBMS_DATAPUMP.KU$_FILE_TYPE_LOG_FILE);
    SYS.DBMS_DATAPUMP.METADATA_FILTER(h, 'SCHEMA_EXPR', {scope});
    {filters}
    IF op = 'IMPORT' THEN
        IF src <> dest THEN
            SYS.DBMS_DATAPUMP.METADATA_REMAP(h,'REMAP_SCHEMA',src,dest);
        END IF;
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
    fn dictionary(&self) -> Dictionary<'_>;
    fn prepare(&self) -> crate::Result<String>;
    fn start(&self, op: &str, job: &str, request: &Request) -> crate::Result<i32>;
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
    fn dictionary(&self) -> Dictionary<'_> {
        Dictionary::Native(self)
    }
    fn prepare(&self) -> crate::Result<String> {
        self.execute(PREFLIGHT, &[])?;
        Ok(self.query_row(JOB_NAME, &[])?.get(0)?)
    }

    fn start(&self, op: &str, job: &str, request: &Request) -> crate::Result<i32> {
        if !request.monitor.is_empty() {
            let mut started = self.execute(ATTACH, &[&job, &DB_TYPE_NUMBER])?;
            return Ok(started.out_bind_data().get(0)?);
        }
        let mut started = self.execute(
            &start_sql(false, request),
            &[
                &op,
                &request.directory.to_ascii_uppercase(),
                &job,
                &request.file,
                &DB_TYPE_NUMBER,
            ],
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
    fn dictionary(&self) -> Dictionary<'_> {
        Dictionary::Oci(self)
    }
    fn prepare(&self) -> crate::Result<String> {
        self.execute(PREFLIGHT, &[])?;
        Ok(self.query_row_as(JOB_NAME, &[])?)
    }

    fn start(&self, op: &str, job: &str, request: &Request) -> crate::Result<i32> {
        if !request.monitor.is_empty() {
            return Ok(self
                .execute(ATTACH, &[&job, &OracleType::Number(0, 0)])?
                .bind_value(2)?);
        }
        let (version, _) = self.server_version()?;
        let sql = start_sql((version.major(), version.minor()) == (10, 1), request);
        let stmt = self.execute(
            &sql,
            &[
                &op,
                &request.directory.to_ascii_uppercase(),
                &job,
                &request.file,
                &OracleType::Number(0, 0),
            ],
        )?;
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

// Attach only to jobs owned by this login. Leaving this view detaches the
// observer and never stops, restarts, or replays another session's work.
const ATTACH: &str = "DECLARE n VARCHAR2(30):=:job; BEGIN :handle:=SYS.DBMS_DATAPUMP.ATTACH(n,SYS_CONTEXT('USERENV','SESSION_USER')); END;";

struct Inventory {
    schema: String,
    objects: BTreeMap<String, (i64, String)>,
}

fn inventory(conn: &dyn Pump, request: &Request) -> crate::Result<Inventory> {
    let d = conn.dictionary();
    let row = d
        .query(
            "SELECT SYS_CONTEXT('USERENV','CURRENT_SCHEMA') FROM sys.dual",
            &[],
        )?
        .next()
        .ok_or("Schema indisponível.")??;
    let schema: String = row.get(0)?;
    let mut objects = BTreeMap::new();
    for row in d.query_rows("SELECT object_type,object_name,object_id,status
        FROM sys.all_objects WHERE owner=:1 AND subobject_name IS NULL AND object_type IN
         ('TABLE','VIEW','MATERIALIZED VIEW','PROCEDURE','FUNCTION','PACKAGE','PACKAGE BODY','SEQUENCE','TYPE','TRIGGER','INDEX','SYNONYM')
         AND object_name NOT LIKE 'BIN$%' AND ROWNUM <= 100001",&[&schema], Some(256))? {
        let row=row?;
        let name:String=row.get(1)?;
        let kind:String=row.get(0)?;
        if !request.tables.is_empty() && (kind!="TABLE" || !request.tables.contains(&name)) {continue;}
        objects.insert(format!("{kind} {name}"),(row.get(2)?,row.get(3)?));
        if objects.len()>100000 {return Err("Há mais de 100.000 objetos. Reduza o escopo.".into());}
    }
    Ok(Inventory { schema, objects })
}

fn changes(before: &Inventory, after: &Inventory, request: &Request) -> Result<String, String> {
    if after.schema != before.schema {
        return Err("Schema alterado. Resultado desconhecido.".into());
    }
    let created: Vec<_> = after
        .objects
        .iter()
        .filter(|(name, value)| before.objects.get(*name).is_none_or(|old| old.0 != value.0))
        .collect();
    let invalid: Vec<_> = created
        .iter()
        .filter(|(_, (_, status))| status != "VALID")
        .map(|(name, _)| name.as_str())
        .collect();
    let ignored: Vec<_> = request
        .tables
        .iter()
        .filter(|n| before.objects.contains_key(&format!("TABLE {n}")))
        .map(String::as_str)
        .collect();
    let missing: Vec<_> = request
        .tables
        .iter()
        .filter(|n| !after.objects.contains_key(&format!("TABLE {n}")))
        .map(String::as_str)
        .collect();
    if created.is_empty() || !invalid.is_empty() || !missing.is_empty() || !ignored.is_empty() {
        return Err(format!(
            "Conferência incompleta · {} objetos novos. Já existentes e ignorados [{}]. Ausentes [{}]. Inválidos [{}]. Confira o log e os dados.",
            created.len(),
            ignored.join(", "),
            missing.join(", "),
            invalid.into_iter().take(20).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(format!(
        "{} objetos novos válidos visíveis em {}. Confira dados, permissões e itens ignorados no log.\n{}",
        created.len(),
        after.schema,
        created
            .iter()
            .take(50)
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    ))
}

fn perform(
    conn: &dyn Pump,
    request: &Request,
    tx: &mpsc::Sender<Status>,
    abort: &mpsc::Receiver<()>,
) -> Result<String, String> {
    let observing = !request.monitor.is_empty();
    let job = if observing {
        request.monitor.clone()
    } else {
        conn.prepare().map_err(|e| {
            format!("O monitor do Data Pump não está disponível. Nenhum trabalho iniciado. {e}")
        })?
    };
    let before = if observing {
        None
    } else {
        Some(inventory(conn, request).map_err(|e| {
            format!("Não foi possível conferir o schema. Nenhum trabalho iniciado. {e}")
        })?)
    };
    if let Some(snapshot) = &before
        && !request.import
        && (snapshot.objects.is_empty()
            || request
                .tables
                .iter()
                .any(|n| !snapshot.objects.contains_key(&format!("TABLE {n}"))))
    {
        return Err(format!(
            "Seleção vazia ou tabela ausente em {}. Nenhum arquivo gerado.",
            snapshot.schema
        ));
    }
    let label = if let Some(before) = &before {
        format!(
            "Schema {} · {} / {} · Log {job}.log",
            before.schema, request.directory, request.file
        )
    } else {
        format!("Trabalho {job} · Log {job}.log")
    };
    let run = || -> Result<(), Failure> {
        if !matches!(abort.try_recv(), Err(mpsc::TryRecvError::Empty)) {
            return Err("Operação cancelada antes de iniciar.".into());
        }
        let op = if request.import { "IMPORT" } else { "EXPORT" };
        let _ = tx.send(Status::Running {
            job: job.clone(),
            progress: 0,
        });
        let handle = conn.start(op, &job, request)?;
        let mut progress = None;
        let mut errors = 0;
        let mut detail = None;
        let mut stopped = false;
        loop {
            if !stopped && !matches!(abort.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                conn.finish(handle, !observing)?;
                if observing {
                    return Err("Monitor desconectado. O trabalho continua no servidor.".into());
                }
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
    run().map_err(|e| format!("{e}\n{label}. Verifique o trabalho {job} antes de repetir."))?;
    let evidence = if let Some(before) = before {
        if request.import {
            let after = inventory(conn, request).map_err(|e| {
                format!("Processo concluído. Conferência indisponível. {label} · {e}")
            })?;
            changes(&before, &after, request).map_err(|e| format!("{e}\n{label}"))?
        } else {
            format!(
                "{} objetos visíveis antes da exportação. Valide a recuperação em outro destino.",
                before.objects.len()
            )
        }
    } else {
        "Monitor reconectado. Confira o log integral no servidor.".into()
    };
    Ok(format!(
        "Data Pump concluído no servidor. {label}\n{evidence}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_and_remap_stay_with_the_current_schema() {
        let mut request = Request {
            import: true,
            directory: "DATA_PUMP_DIR".into(),
            file: "sample.dmp".into(),
            tables: vec!["ITEMS".into()],
            source_schema: "SOURCE".into(),
            source_tablespace: "TS_A".into(),
            target_tablespace: "TS_B".into(),
            ..Default::default()
        };
        request.validate().unwrap();
        let sql = start_sql(false, &request);
        for expected in [
            "CURRENT_SCHEMA",
            "'REMAP_SCHEMA',src,dest",
            "'REMAP_TABLESPACE', 'TS_A', 'TS_B'",
            "'NAME_EXPR', 'IN (''ITEMS'')'",
            "'TABLE_EXISTS_ACTION', 'SKIP'",
        ] {
            assert!(sql.contains(expected), "{expected}");
        }
        request.tables[0] = "ITEMS'".into();
        assert!(request.validate().is_err());
        request.tables.clear();
        request.source_tablespace.clear();
        assert!(request.validate().is_err());
        request.monitor = "SOMEONE_ELSE".into();
        assert!(request.validate().is_err());
        request.monitor = "DBEAR_0123456789ABCDEF01234".into();
        request.validate().unwrap();
    }

    #[test]
    fn skipped_invalid_or_empty_imports_are_not_verified() {
        let request = Request {
            import: true,
            tables: vec!["T".into()],
            ..Default::default()
        };
        let before = Inventory {
            schema: "DEST".into(),
            objects: BTreeMap::new(),
        };
        assert!(changes(&before, &before, &request).is_err());
        let mut after = Inventory {
            schema: "DEST".into(),
            objects: BTreeMap::from([("TABLE T".into(), (1, "VALID".into()))]),
        };
        assert!(changes(&before, &after, &request).is_ok());
        assert!(
            changes(&after, &after, &request)
                .unwrap_err()
                .contains("ignorados [T]")
        );
        after.objects.get_mut("TABLE T").unwrap().1 = "INVALID".into();
        assert!(changes(&before, &after, &request).is_err());
    }

    #[test]
    fn only_directory_objects_and_one_filename_are_allowed() {
        let mut req = Request {
            directory: "DATA_PUMP_DIR".into(),
            file: "a.dmp".into(),
            import: false,
            ..Default::default()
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

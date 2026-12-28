//! Trace the whole cursor lifetime, including failed execute and interrupted fetch.
//! Only static labels are logged. SQL, bind values and server messages stay private.
use crate::{
    Failure, Operation, Result,
    dictionary::{Dictionary, Row},
};
use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
    time::{Duration, Instant, SystemTime},
};

fn open_log(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let path = dir.join("oracle-catalog.log");
    if fs::metadata(&path).is_ok_and(|f| f.len() >= 2 * 1024 * 1024) {
        fs::rename(&path, dir.join("oracle-catalog.log.1"))?;
    }
    File::options().create(true).append(true).open(path)
}

pub(crate) fn catalog_log() -> Option<File> {
    let root = std::env::var_os("LOCALAPPDATA")?;
    open_log(&Path::new(&root).join("Atentor/RestGO DBAdmin/logs")).ok()
}

#[derive(Clone, Copy)]
pub(crate) struct CatalogReader<'a> {
    pub conn: Dictionary<'a>,
    pub op: &'a Operation,
    pub user: &'a str,
    pub log: Option<&'a File>,
}

impl<'a> CatalogReader<'a> {
    pub(crate) fn query(
        self,
        label: &'static str,
        sql: &str,
        params: &[&str],
    ) -> Result<impl Iterator<Item = Result<Row>> + use<'a>> {
        self.op.check()?;
        *self.op.metadata_query.lock().unwrap() = Some(label);
        let mut timer = Timer {
            op: self.op,
            log: self.log,
            driver: match self.conn {
                Dictionary::Native(_) => "native",
                Dictionary::Oci(_) => "oci",
            },
            label,
            start: Instant::now(),
            execute: None,
            rows: 0,
            outcome: None,
        };
        // Grow only narrow lists. A large fetch buffer for LONG defaults and
        // wide comments is wasteful on older desktops.
        let batch = if sql.contains("_objects ") || sql.contains("_users ") {
            256
        } else if label == "SYS_CONTEXT" {
            2
        } else if sql.contains("data_default") && params.len() == 2 {
            32
        } else {
            100
        };
        let rows = self
            .conn
            .query_rows(sql, params, Some(batch))
            .inspect_err(|e| timer.fail(e))?;
        timer.execute = Some(timer.start.elapsed());
        Ok(timer.observe(rows))
    }
}

struct Timer<'a> {
    op: &'a Operation,
    log: Option<&'a File>,
    driver: &'static str,
    label: &'static str,
    start: Instant,
    execute: Option<Duration>,
    rows: u64,
    outcome: Option<&'static str>,
}

impl Timer<'_> {
    fn fail(&mut self, error: &Failure) {
        self.outcome = Some(match error {
            Failure::Oci(e) if e.dpi_code() == Some(1067) => "timeout",
            Failure::Driver(e) if matches!(e.kind(), oracledb::ErrorKind::CallTimeoutExceeded) => {
                "timeout"
            }
            Failure::Oci(e) if matches!(e.oci_code(), Some(942 | 1031)) => "sem_acesso",
            Failure::Driver(e) if matches!(e.db_error_code(), Some(942 | 1031)) => "sem_acesso",
            _ => "erro",
        });
    }

    fn observe<T>(
        mut self,
        mut rows: impl Iterator<Item = Result<T>>,
    ) -> impl Iterator<Item = Result<T>> {
        std::iter::from_fn(move || self.fetch(&mut rows))
    }

    fn fetch<T>(&mut self, rows: &mut impl Iterator<Item = Result<T>>) -> Option<Result<T>> {
        if self.outcome.is_some() {
            return None;
        }
        let row = match self.op.check() {
            Ok(()) => rows.next(),
            Err(e) => Some(Err(e)),
        };
        match &row {
            Some(Ok(_)) => self.rows += 1,
            Some(Err(e)) => self.fail(e),
            None => self.outcome = Some("ok"),
        }
        row
    }
}

impl Drop for Timer<'_> {
    fn drop(&mut self) {
        let elapsed = self.start.elapsed();
        *self.op.metadata_query.lock().unwrap() = None;
        let execute = self.execute.unwrap_or(elapsed);
        // OCI before 18 reports the watchdog's break as a cancellation.
        // Measure from the command start, including earlier dictionary reads.
        let outcome = match self.outcome {
            Some("timeout") => "timeout",
            _ if self.op.check().is_err()
                && self
                    .op
                    .metadata_deadline
                    .is_some_and(|d| Instant::now() >= d) =>
            {
                "timeout"
            }
            _ if self.op.check().is_err() => "cancelada",
            value => value.unwrap_or("interrompida"),
        };
        let timestamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let line = format!(
            "{} {}:{:?} {} {} execute_ms={:.2} fetch_ms={:.2} total_ms={:.2} rows={} {}\n",
            timestamp.as_millis(),
            std::process::id(),
            std::thread::current().id(),
            self.driver,
            self.label,
            execute.as_secs_f64() * 1000.,
            (elapsed - execute).as_secs_f64() * 1000.,
            elapsed.as_secs_f64() * 1000.,
            self.rows,
            outcome
        );
        if !self
            .log
            .is_some_and(|mut file| file.write_all(line.as_bytes()).is_ok())
        {
            let _ = io::stderr().write_all(line.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_one_previous_log() {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            File::create(dir.path().join("oracle-catalog.log"))
                .unwrap()
                .set_len(2 * 1024 * 1024)
                .unwrap();
            assert_eq!(open_log(dir.path()).unwrap().metadata().unwrap().len(), 0);
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn reports_execution_fetch_and_early_exit_without_sql_or_error_contents() {
        let op = Operation::default();
        let dir = tempfile::tempdir().unwrap();
        let log = open_log(dir.path()).unwrap();
        let timer = || Timer {
            op: &op,
            log: Some(&log),
            driver: "oci",
            label: "USER_OBJECTS",
            start: Instant::now(),
            execute: Some(Duration::ZERO),
            rows: 0,
            outcome: None,
        };
        assert_eq!(timer().observe([Ok(1), Ok(2)].into_iter()).count(), 2);
        let _ = timer().observe([Ok(1), Ok(2)].into_iter()).next();
        assert!(
            timer()
                .observe([Err::<(), _>("sensitive".into())].into_iter())
                .next()
                .unwrap()
                .is_err()
        );
        op.request_stop();
        assert!(
            timer()
                .observe([Ok(1)].into_iter())
                .next()
                .unwrap()
                .is_err()
        );
        let expired = Operation {
            metadata_deadline: Some(Instant::now()),
            ..Default::default()
        };
        expired.request_stop();
        let mut timed = timer();
        timed.op = &expired;
        drop(timed);
        let data = fs::read_to_string(dir.path().join("oracle-catalog.log")).unwrap();
        assert!(data.contains("rows=2 ok") && data.contains("rows=1 interrompida"));
        assert!(data.contains("rows=0 erro") && data.contains("rows=0 cancelada"));
        assert!(data.contains("rows=0 timeout"));
        assert!(data.contains("execute_ms=") && data.contains("fetch_ms="));
        assert!(!data.contains("sensitive"));
    }
}

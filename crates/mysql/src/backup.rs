//! Logical MySQL backups use the official clients on a separate TCP session.
//! No shell, inherited login paths, credentials in argv, or editor SQL history.
use base64::{Engine as _, prelude::BASE64_STANDARD};
use database::{Engine, Profile, TlsMode};
use std::{
    env,
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    #[default]
    All,
    Schema,
    Data,
}

#[derive(Clone, Copy)]
pub struct Dump {
    pub scope: Scope,
    pub routines: bool,
    pub triggers: bool,
    pub events: bool,
}

impl Default for Dump {
    fn default() -> Self {
        Self {
            scope: Scope::All,
            routines: true,
            triggers: true,
            events: true,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Operation {
    Dump(Dump),
    Restore,
}

impl Operation {
    pub fn tool(self) -> &'static str {
        match self {
            Self::Dump(_) => "mysqldump",
            Self::Restore => "mysql",
        }
    }

    pub fn executable(self, bin: &Path) -> PathBuf {
        bin.join(format!("{}{}", self.tool(), env::consts::EXE_SUFFIX))
    }

    /// Discovery never starts a program found on PATH. Only execute it after
    /// the user has selected the directory or confirmed the operation.
    pub fn check_file(self, bin: &Path) -> Result<(), String> {
        if !bin.is_absolute() || !self.executable(bin).is_file() {
            return Err(format!("Selecione a pasta bin que contém {}.", self.tool()));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if self
                .executable(bin)
                .metadata()
                .map_err(io_error)?
                .permissions()
                .mode()
                & 0o111
                == 0
            {
                return Err(format!(
                    "O arquivo {} não tem permissão de execução.",
                    self.tool()
                ));
            }
        }
        Ok(())
    }

    pub fn validate_bin(self, bin: &Path) -> Result<(), String> {
        self.check_file(bin)?;
        let mut cmd = Command::new(self.executable(bin));
        client_env(&mut cmd);
        let mut out = tempfile::tempfile().map_err(io_error)?;
        let mut child = cmd
            .args(["--no-defaults", "--no-login-paths", "--version"])
            .stdin(Stdio::null())
            .stdout(out.try_clone().map_err(io_error)?)
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Não foi possível iniciar {}. {e}", self.tool()))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(None) if started.elapsed() < Duration::from_secs(8) => {
                    std::thread::sleep(Duration::from_millis(40));
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "Falha ao validar {}. Confira a arquitetura, as bibliotecas e a versão do cliente MySQL (8.4 ou superior).",
                        self.tool()
                    ));
                }
            }
        }
        out.rewind().map_err(io_error)?;
        let mut bytes = Vec::new();
        out.take(4096).read_to_end(&mut bytes).map_err(io_error)?;
        if !compatible(self.tool(), &String::from_utf8_lossy(&bytes)) {
            return Err(format!(
                "Escolha o cliente oficial {} do MySQL 8.4 ou superior.",
                self.tool()
            ));
        }
        Ok(())
    }
}

fn compatible(tool: &str, output: &str) -> bool {
    let Some((program, version)) = output.trim().split_once(" Ver ") else {
        return false;
    };
    let program = program
        .trim_end()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default();
    if !program.trim_end_matches(".exe").eq_ignore_ascii_case(tool)
        || version.to_ascii_lowercase().contains("mariadb")
        || version.contains("Distrib")
    {
        return false;
    }
    let mut parts = version
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .split('.');
    let mut number = || parts.next()?.parse::<u32>().ok();
    matches!((number(),number(),number()), (Some(major),Some(minor),Some(_)) if (major,minor) >= (8,4))
}

fn client_env(cmd: &mut Command) {
    for (name, _) in env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("MYSQL")
        {
            cmd.env_remove(name);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
}

pub struct Job {
    cancel: Sender<()>,
    result: Receiver<Result<String, String>>,
}

impl Job {
    pub fn start(
        profile: Profile,
        password: impl FnOnce() -> Result<Zeroizing<String>, String> + Send + 'static,
        bin: PathBuf,
        path: PathBuf,
        op: Operation,
        tables: Vec<String>,
    ) -> Result<Self, String> {
        let (cancel, stop) = mpsc::channel();
        let (done, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("dbear-mysql-backup".into())
            .spawn(move || {
                let outcome =
                    password().and_then(|pw| run(&profile, &pw, &bin, &path, op, &tables, &stop));
                let _ = done.send(outcome);
            })
            .map_err(|e| format!("Não foi possível iniciar {}. {e}", op.tool()))?;
        Ok(Self { cancel, result })
    }

    pub fn poll(&self) -> Option<Result<String, String>> {
        match self.result.try_recv() {
            Ok(outcome) => Some(outcome),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(_) => Some(Err(
                "O utilitário foi interrompido. Confira o resultado.".into()
            )),
        }
    }

    pub fn cancel(&self) {
        let _ = self.cancel.send(());
    }
}

fn io_error(e: io::Error) -> String {
    format!("Erro ao acessar os arquivos da operação. {e}")
}

fn passfile(password: &str) -> Result<NamedTempFile, String> {
    if password.contains(['\r', '\n', '\0']) {
        return Err("A senha contém caracteres incompatíveis com os utilitários MySQL.".into());
    }
    #[cfg(windows)]
    let mut file = NamedTempFile::new_in(
        env::var_os("LOCALAPPDATA").ok_or("Pasta privada do usuário indisponível.")?,
    )
    .map_err(io_error)?;
    #[cfg(not(windows))]
    let mut file = NamedTempFile::new().map_err(io_error)?;
    let mut line = Zeroizing::new(String::with_capacity(24 + 2 * password.len()));
    line.push_str("[client]\npassword=\"");
    for c in password.chars() {
        if matches!(c, '\\' | '"') {
            line.push('\\');
        }
        line.push(c);
    }
    line.push_str("\"\n");
    file.write_all(line.as_bytes()).map_err(io_error)?;
    Ok(file)
}

// OpenSSL needs a PEM bundle for VERIFY_IDENTITY. Use the same Mozilla
// roots as the Rust driver plus any extra PEM or DER configured on the profile.
fn ca_bundle(profile: &Profile) -> Result<NamedTempFile, String> {
    fn pem(out: &mut Vec<u8>, der: &[u8]) {
        out.extend_from_slice(b"-----BEGIN CERTIFICATE-----\n");
        for line in BASE64_STANDARD.encode(der).as_bytes().chunks(64) {
            out.extend_from_slice(line);
            out.push(b'\n');
        }
        out.extend_from_slice(b"-----END CERTIFICATE-----\n");
    }
    let mut file = NamedTempFile::new().map_err(io_error)?;
    let mut bytes = Vec::new();
    for root in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
        pem(&mut bytes, root);
    }
    if !profile.ca_file.trim().is_empty() {
        let extra = std::fs::read(profile.ca_file.trim()).map_err(io_error)?;
        if extra.starts_with(b"0") {
            pem(&mut bytes, &extra);
        } else {
            bytes.extend_from_slice(&extra);
        }
    }
    file.write_all(&bytes).map_err(io_error)?;
    Ok(file)
}

fn configure(
    cmd: &mut Command,
    profile: &Profile,
    op: Operation,
    tables: &[String],
    pass: &Path,
    ca: Option<&Path>,
) -> Result<(), String> {
    if profile.engine != Engine::MySql
        || profile.database.trim().is_empty()
        || profile.database.starts_with('-')
        || profile.host.trim().is_empty()
        || profile.port == 0
        || profile.user.trim().is_empty()
    {
        return Err(
            "Confira o perfil MySQL. O utilitário exige um banco cujo nome não comece com hífen."
                .into(),
        );
    }
    if matches!(op, Operation::Restore) && profile.read_only {
        return Err("Perfil de consulta. A restauração está desativada.".into());
    }
    if !tables.is_empty()
        && (matches!(op, Operation::Restore)
            || tables.iter().any(|name| {
                name.trim().is_empty() || name.starts_with('-') || name.contains(['\0', '\r', '\n'])
            }))
    {
        return Err(
            "Use nomes de tabelas e views sem hífen inicial apenas na geração de backup.".into(),
        );
    }
    client_env(cmd);
    cmd.arg(format!("--defaults-file={}", pass.display()))
        .arg("--no-login-paths")
        .args([
            "--protocol=TCP",
            "--default-character-set=utf8mb4",
            "--max-allowed-packet=1073741824",
        ])
        .arg(format!("--host={}", profile.host.trim()))
        .arg(format!("--port={}", profile.port))
        .arg(format!("--user={}", profile.user));
    match profile.tls {
        TlsMode::VerifyFull => {
            let path = ca.ok_or("Falta o arquivo de CAs para TLS verificado.")?;
            cmd.arg("--ssl-mode=VERIFY_IDENTITY")
                .arg(format!("--ssl-ca={}", path.display()));
            if !profile.mysql_cert_file.trim().is_empty()
                || !profile.mysql_key_file.trim().is_empty()
            {
                cmd.arg(format!("--ssl-cert={}", profile.mysql_cert_file.trim()))
                    .arg(format!("--ssl-key={}", profile.mysql_key_file.trim()));
            }
        }
        TlsMode::Require => {
            cmd.arg("--ssl-mode=REQUIRED");
        }
        TlsMode::Disable => {
            cmd.args(["--ssl-mode=DISABLED", "--get-server-public-key"]);
        }
    }
    match op {
        Operation::Dump(dump) => {
            cmd.args([
                "--single-transaction",
                "--quick",
                "--skip-lock-tables",
                "--hex-blob",
                "--no-tablespaces",
                "--set-gtid-purged=OFF",
                "--column-statistics=0",
            ]);
            if dump.scope == Scope::Data {
                cmd.args([
                    "--no-create-info",
                    "--skip-triggers",
                    "--skip-add-locks",
                    "--skip-disable-keys",
                ]);
            } else {
                if dump.scope == Scope::Schema {
                    cmd.arg("--no-data");
                }
                if dump.routines && tables.is_empty() {
                    cmd.arg("--routines");
                }
                if dump.events && tables.is_empty() {
                    cmd.arg("--events");
                }
                cmd.arg(if dump.triggers {
                    "--triggers"
                } else {
                    "--skip-triggers"
                });
            }
        }
        Operation::Restore => {
            // With file stdin, --binary-mode disables all local commands
            // except charset and DELIMITER, including source, system and tee.
            cmd.args([
                "--batch",
                "--binary-mode",
                "--local-infile=0",
                "--skip-reconnect",
                "--connect-timeout=12",
            ]);
        }
    }
    cmd.arg(&profile.database)
        .args(tables)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    Ok(())
}

fn cancelled(stop: &Receiver<()>) -> Result<(), String> {
    match stop.try_recv() {
        Err(mpsc::TryRecvError::Empty) => Ok(()),
        _ => Err("Operação cancelada.".into()),
    }
}

fn run(
    profile: &Profile,
    password: &str,
    bin: &Path,
    path: &Path,
    op: Operation,
    tables: &[String],
    stop: &Receiver<()>,
) -> Result<String, String> {
    cancelled(stop)?;
    op.validate_bin(bin)?;
    let pass = passfile(password)?;
    let ca = (profile.tls == TlsMode::VerifyFull)
        .then(|| ca_bundle(profile))
        .transpose()?;
    let mut cmd = Command::new(op.executable(bin));
    configure(
        &mut cmd,
        profile,
        op,
        tables,
        pass.path(),
        ca.as_ref().map(|f| f.path()),
    )?;
    // Check the authenticated identity before starting a second connection.
    let opts = super::options(profile, password.to_owned())?;
    drop(super::connect(profile, opts)?);
    cancelled(stop)?;
    let staged = match op {
        Operation::Dump(_) => {
            let dir = path.parent().ok_or("Escolha o destino do backup.")?;
            let staged = NamedTempFile::new_in(dir).map_err(io_error)?;
            cmd.stdout(staged.as_file().try_clone().map_err(io_error)?);
            Some(staged)
        }
        Operation::Restore => {
            let input = File::open(path).map_err(io_error)?;
            let meta = input.metadata().map_err(io_error)?;
            if !meta.is_file() || meta.len() == 0 {
                return Err("Escolha um arquivo SQL de backup com conteúdo.".into());
            }
            cmd.stdin(input);
            None
        }
    };
    let mut log = tempfile::tempfile().map_err(io_error)?;
    cmd.stderr(log.try_clone().map_err(io_error)?);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Falha ao iniciar {}. {e}", op.tool()))?;
    drop(cmd);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("Falha ao acompanhar {}. {e}", op.tool()));
            }
        }
        if !matches!(
            stop.recv_timeout(Duration::from_millis(100)),
            Err(RecvTimeoutError::Timeout)
        ) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Operação cancelada.".into());
        }
    };
    drop(pass);
    if !status.success() {
        log.rewind().map_err(io_error)?;
        let mut bytes = Vec::new();
        log.take(4096).read_to_end(&mut bytes).map_err(io_error)?;
        let mut detail = String::from_utf8_lossy(&bytes).into_owned();
        if !password.is_empty() {
            detail = detail.replace(password, "••••");
        }
        return Err(format!(
            "{} terminou com erro. {}",
            op.tool(),
            detail.trim()
        ));
    }
    if let Some(staged) = staged {
        cancelled(stop)?;
        let size = staged.as_file().metadata().map_err(io_error)?.len();
        if size == 0 {
            return Err("O mysqldump produziu um arquivo vazio. O destino foi preservado.".into());
        }
        staged.as_file().sync_all().map_err(io_error)?;
        staged.persist(path).map_err(|e| io_error(e.error))?;
        Ok(format!(
            "Backup gerado · {size} bytes. Valide a recuperação em um banco de teste."
        ))
    } else {
        Ok(
            "O cliente mysql concluiu a restauração. Confira os objetos e os dados no destino."
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> Profile {
        Profile {
            engine: Engine::MySql,
            host: "127.0.0.1".into(),
            port: 3306,
            database: "dbear_backup".into(),
            user: "root".into(),
            tls: TlsMode::Require,
            ..Default::default()
        }
    }

    #[test]
    fn mysql_official_version_checks_executable_and_supported_options() {
        for name in [
            r"C:\Program Files\MySQL\bin\mysql.exe  Ver 8.4.13 for Win64 on x86_64 (MySQL Community Server - GPL)",
            "/Users/a/Library/Application Support/mysql  Ver 8.4.11 for macos15 on arm64",
            "/usr/bin/mysql  Ver 9.7.4 for Linux on x86_64 (MySQL Community Server - GPL)",
        ] {
            assert!(compatible("mysql", name), "{name}");
        }
        for name in [
            "mysqldump  Ver 10.13 Distrib 8.0.45, for Linux (x86_64)",
            "mysqldump  Ver 11.4.1 for Linux (MariaDB)",
            "mysqldump  Ver 8.0.41 for Linux",
            "mysql  Ver 8.4.13 for Linux",
            "mysqldump  Ver 9 for Linux",
            "mysqldump",
        ] {
            assert!(!compatible("mysqldump", name), "{name}");
        }
        assert!(compatible(
            "mysqldump",
            "mysqldump  Ver 8.4.13 for Linux on x86_64"
        ));
        assert!(Operation::Restore.check_file(Path::new("bin")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn mysql_discovery_does_not_start_a_local_executable_or_assume_it_is_runnable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mysql");
        std::fs::write(&path, "#!/bin/sh\nexit 1\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(Operation::Restore.check_file(dir.path()).is_err());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(Operation::Restore.check_file(dir.path()).is_ok());
        assert!(Operation::Restore.validate_bin(dir.path()).is_err());
    }

    #[test]
    fn mysql_password_is_escaped_and_never_part_of_the_command() {
        let secret = "a \" b # \\ end";
        let pass = passfile(secret).unwrap();
        let path = pass.path().to_owned();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[client]\npassword=\"a \\\" b # \\\\ end\"\n"
        );
        let profile = profile();
        let mut cmd = Command::new("mysql");
        configure(&mut cmd, &profile, Operation::Restore, &[], &path, None).unwrap();
        let args = cmd
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        assert!(!args.join(" ").contains(secret));
        assert!(args[0].starts_with("--defaults-file="));
        for required in [
            "--no-login-paths",
            "--ssl-mode=REQUIRED",
            "--binary-mode",
            "--skip-reconnect",
            "--local-infile=0",
            "--batch",
        ] {
            assert!(args.contains(&required));
        }
        drop(pass);
        assert!(!path.exists());
        assert!(passfile("a\nb").is_err());
    }

    #[test]
    fn mysql_dump_tracks_tls_and_data_only_excludes_ddl() {
        let mut profile = profile();
        profile.tls = TlsMode::VerifyFull;
        profile.mysql_cert_file = "client.pem".into();
        profile.mysql_key_file = "key.pem".into();
        let mut cmd = Command::new("mysqldump");
        let op = Operation::Dump(Dump {
            scope: Scope::Data,
            ..Default::default()
        });
        let pass = Path::new("login.cnf");
        configure(
            &mut cmd,
            &profile,
            op,
            &[],
            pass,
            Some(Path::new("roots.pem")),
        )
        .unwrap();
        let args = cmd
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        for required in [
            "--ssl-mode=VERIFY_IDENTITY",
            "--ssl-ca=roots.pem",
            "--ssl-cert=client.pem",
            "--ssl-key=key.pem",
            "--no-create-info",
            "--skip-triggers",
            "--single-transaction",
            "--hex-blob",
        ] {
            assert!(args.contains(&required));
        }
        assert!(!args.contains(&"--events") && !args.contains(&"--routines"));
        profile.read_only = true;
        assert!(configure(&mut cmd, &profile, Operation::Restore, &[], pass, None).is_err());
        assert!(
            configure(
                &mut cmd,
                &profile,
                op,
                &["--all-databases".into()],
                pass,
                Some(Path::new("roots.pem"))
            )
            .is_err()
        );
        profile.database = "--all-databases".into();
        assert!(configure(&mut cmd, &profile, op, &[], pass, None).is_err());
    }

    /// Dedicated, initially empty disposable database only.
    #[test]
    #[ignore = "requires DBEAR_MYSQL_BIN, DBEAR_MYSQL_PORT, DBEAR_MYSQL_PASSWORD, DBEAR_MYSQL_TLS_DIR and dbear_cert REQUIRE X509"]
    fn mysql_official_tools_mutual_tls() {
        use mysql::prelude::Queryable;
        let mut profile = profile();
        profile.port = env::var("DBEAR_MYSQL_PORT").unwrap().parse().unwrap();
        let bin = PathBuf::from(env::var_os("DBEAR_MYSQL_BIN").unwrap());
        let pw = env::var("DBEAR_MYSQL_PASSWORD").unwrap();
        let dir = PathBuf::from(env::var_os("DBEAR_MYSQL_TLS_DIR").unwrap());
        let pem = |file: &str| dir.join(file).display().to_string();
        profile.user = "dbear_cert".into();
        profile.tls = TlsMode::VerifyFull;
        profile.ca_file = pem("ca.pem");
        profile.mysql_cert_file = pem("client-cert.pem");
        profile.mysql_key_file = pem("client-key.pem");
        let mut db = super::super::connect(
            &profile,
            super::super::options(&profile, pw.clone()).unwrap(),
        )
        .unwrap()
        .0;
        let table = format!("dbear_tls_{}", std::process::id());
        db.query_drop(format!("CREATE TABLE {table}(id INT PRIMARY KEY)"))
            .unwrap();
        db.query_drop(format!("INSERT INTO {table} VALUES (42)"))
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tls.sql");
        let (_tx, stop) = mpsc::channel();
        run(
            &profile,
            &pw,
            &bin,
            &path,
            Operation::Dump(Dump::default()),
            std::slice::from_ref(&table),
            &stop,
        )
        .unwrap();
        db.query_drop(format!("DROP TABLE {table}")).unwrap();
        run(&profile, &pw, &bin, &path, Operation::Restore, &[], &stop).unwrap();
        assert_eq!(
            db.query_first::<i32, _>(format!("SELECT id FROM {table}"))
                .unwrap(),
            Some(42)
        );
        db.query_drop(format!("DROP TABLE {table}")).unwrap();
    }

    /// Dedicated, initially empty disposable database only.
    #[test]
    #[ignore = "requires DBEAR_MYSQL_BIN, DBEAR_MYSQL_PORT and DBEAR_MYSQL_PASSWORD"]
    fn mysql_official_tools_round_trip() {
        use mysql::prelude::Queryable;
        let mut profile = profile();
        profile.port = env::var("DBEAR_MYSQL_PORT").unwrap().parse().unwrap();
        let bin = PathBuf::from(env::var_os("DBEAR_MYSQL_BIN").unwrap());
        let pw = env::var("DBEAR_MYSQL_PASSWORD").unwrap();
        let mut db = super::super::connect(
            &profile,
            super::super::options(&profile, pw.clone()).unwrap(),
        )
        .unwrap()
        .0;
        let empty: Option<String> = db.query_first("SHOW TABLES").unwrap();
        assert!(empty.is_none(), "requires empty dbear_backup");
        db.query_drop("CREATE TABLE test_backup(id INT PRIMARY KEY, nome VARCHAR(50), bytes BLOB)")
            .unwrap();
        db.query_drop("INSERT INTO test_backup VALUES (1,'ação 🐻',X'005CFF')")
            .unwrap();
        db.query_drop("CREATE PROCEDURE read_backup() BEGIN SELECT 1; SELECT 2; END")
            .unwrap();
        db.query_drop("CREATE VIEW view_backup AS SELECT id,nome FROM test_backup")
            .unwrap();
        db.query_drop("CREATE TRIGGER backup_tr BEFORE INSERT ON test_backup FOR EACH ROW SET NEW.id = NEW.id + 1").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ação.sql");
        let (_tx, stop) = mpsc::channel();
        let selected = dir.path().join("selected.sql");
        run(
            &profile,
            &pw,
            &bin,
            &selected,
            Operation::Dump(Dump::default()),
            &["test_backup".into()],
            &stop,
        )
        .unwrap();
        let subset = std::fs::read_to_string(&selected).unwrap();
        assert!(subset.contains("test_backup") && subset.contains("backup_tr"));
        assert!(!subset.contains("view_backup") && !subset.contains("read_backup"));
        run(
            &profile,
            &pw,
            &bin,
            &selected,
            Operation::Dump(Dump::default()),
            &["missing_table".into()],
            &stop,
        )
        .unwrap_err();
        assert_eq!(std::fs::read_to_string(&selected).unwrap(), subset);
        run(
            &profile,
            &pw,
            &bin,
            &path,
            Operation::Dump(Dump::default()),
            &[],
            &stop,
        )
        .unwrap();
        db.query_drop("DROP VIEW view_backup").unwrap();
        db.query_drop("DROP TABLE test_backup").unwrap();
        db.query_drop("DROP PROCEDURE read_backup").unwrap();
        run(&profile, &pw, &bin, &path, Operation::Restore, &[], &stop).unwrap();
        db.query_drop("CALL read_backup()").unwrap();
        db.query_drop("INSERT INTO test_backup (id) VALUES (10)")
            .unwrap();
        let values: Vec<(i32, Option<String>)> =
            db.query("SELECT * FROM view_backup ORDER BY id").unwrap();
        assert_eq!(values, [(1, Some("ação 🐻".into())), (11, None)]);
        assert_eq!(
            db.query_first::<String, _>("SELECT HEX(bytes) FROM test_backup WHERE id=1")
                .unwrap()
                .unwrap(),
            "005CFF"
        );
        db.query_drop("DROP VIEW view_backup").unwrap();
        db.query_drop("DROP TABLE test_backup").unwrap();
        db.query_drop("DROP PROCEDURE read_backup").unwrap();
    }
}

//! Logical backups use a separate libpq connection. A command is never sent
//! through the editor or retried automatically, including after cancellation.
use base64::prelude::*;
use database::{Profile, TlsMode};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use std::{
    env,
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

mod inventory;
use inventory::{Plan, check_cancelled};
pub use inventory::{Review, ReviewJob, Selection};

#[derive(Clone, Copy, PartialEq)]
pub enum Scope {
    All,
    Schema,
    Data,
}

#[derive(Clone, Copy)]
pub enum Operation {
    Dump(Scope),
    Restore { clean: bool, ownership: bool },
}

impl Operation {
    pub fn tool(self) -> &'static str {
        match self {
            Self::Dump(_) => "pg_dump",
            Self::Restore { .. } => "pg_restore",
        }
    }

    pub fn executable(self, dir: &Path) -> PathBuf {
        dir.join(format!("{}{}", self.tool(), env::consts::EXE_SUFFIX))
    }

    pub fn find_bin(self, server_major: u32) -> Option<PathBuf> {
        let mut dirs = Vec::new();
        if let Ok(exe) = env::current_exe()
            && let Some(dir) = exe.parent()
        {
            dirs.push(dir.join("pgsql").join("bin"));
        }
        #[cfg(windows)]
        if let Some(root) = env::var_os("ProgramFiles") {
            let pg = PathBuf::from(root).join("PostgreSQL");
            dirs.push(pg.join(server_major.to_string()).join("bin"));
            if let Ok(entries) = pg.read_dir() {
                let mut versions: Vec<u32> = entries
                    .flatten()
                    .filter_map(|e| e.file_name().to_str()?.parse().ok())
                    .filter(|v| *v > server_major)
                    .collect();
                versions.sort_unstable();
                dirs.extend(
                    versions
                        .into_iter()
                        .map(|v| pg.join(v.to_string()).join("bin")),
                );
            }
        }
        #[cfg(target_os = "linux")]
        {
            dirs.push(PathBuf::from(format!(
                "/usr/lib/postgresql/{server_major}/bin"
            )));
            dirs.push(PathBuf::from(format!("/usr/pgsql-{server_major}/bin")));
        }
        #[cfg(target_os = "macos")]
        {
            dirs.push(PathBuf::from(format!(
                "/Library/PostgreSQL/{server_major}/bin"
            )));
            dirs.push(PathBuf::from(format!(
                "/Applications/Postgres.app/Contents/Versions/{server_major}/bin"
            )));
            for prefix in ["/opt/homebrew", "/usr/local"] {
                dirs.push(PathBuf::from(format!(
                    "{prefix}/opt/postgresql@{server_major}/bin"
                )));
                dirs.push(PathBuf::from(format!("{prefix}/opt/libpq/bin")));
            }
        }
        if let Some(path) = env::var_os("PATH") {
            dirs.extend(env::split_paths(&path));
        }
        dirs.into_iter()
            .find(|d| d.is_absolute() && self.executable(d).is_file())
    }
}

pub struct Job {
    stop: Sender<()>,
    result: Receiver<Result<String, String>>,
}

impl Job {
    pub fn start(
        profile: Profile,
        password: String,
        bin_dir: PathBuf,
        file: PathBuf,
        operation: Operation,
    ) -> Result<Self, String> {
        let password = Zeroizing::new(password);
        Self::start_with_password(profile, move || Ok(password), bin_dir, file, operation)
    }

    pub fn start_with_password(
        profile: Profile,
        password: impl FnOnce() -> Result<Zeroizing<String>, String> + Send + 'static,
        bin_dir: PathBuf,
        file: PathBuf,
        operation: Operation,
    ) -> Result<Self, String> {
        let selection = Selection::from_schema(&profile.schema);
        let plan = Plan::new(profile, bin_dir, file, operation, selection);
        Self::spawn(plan, password, None)
    }

    pub fn start_reviewed(
        profile: Profile,
        password: impl FnOnce() -> Result<Zeroizing<String>, String> + Send + 'static,
        review: Review,
    ) -> Result<Self, String> {
        if review.plan.profile != profile {
            return Err("O destino mudou. Revise a operação novamente.".into());
        }
        Self::spawn(review.plan.clone(), password, Some(review))
    }

    fn spawn(
        plan: Plan,
        password: impl FnOnce() -> Result<Zeroizing<String>, String> + Send + 'static,
        review: Option<Review>,
    ) -> Result<Self, String> {
        let (stop, cancel) = mpsc::channel();
        let (send, result) = mpsc::channel();
        thread::Builder::new()
            .name(plan.operation.tool().into())
            .spawn(move || {
                let outcome = password().and_then(|pw| run(&plan, &pw, review, cancel));
                let _ = send.send(outcome);
            })
            .map_err(|e| format!("Falha ao iniciar a operação. {e}"))?;
        Ok(Self { stop, result })
    }

    pub fn cancel(&self) {
        let _ = self.stop.send(());
    }

    pub fn poll(&mut self) -> Option<Result<String, String>> {
        match self.result.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(
                "Operação interrompida. Confira o resultado antes de repetir.".into(),
            )),
        }
    }
}

fn file_error(error: io::Error) -> String {
    format!("Falha ao acessar os arquivos da operação. {error}")
}

// libpq reads a private temporary password file, never an argument, an
// inherited PGPASSWORD or the user's default pgpass. Keep it until child exit.
fn passfile(password: &str) -> Result<NamedTempFile, String> {
    if password.contains(['\n', '\r', '\0']) {
        return Err(
            "A senha contém caracteres incompatíveis com o arquivo de senhas do PostgreSQL.".into(),
        );
    }
    #[cfg(windows)]
    let mut file = {
        let local = env::var_os("LOCALAPPDATA").ok_or("Pasta privada do usuário indisponível.")?;
        NamedTempFile::new_in(local).map_err(file_error)?
    };
    #[cfg(not(windows))]
    let mut file = NamedTempFile::new().map_err(file_error)?;
    if !password.is_empty() {
        let mut line = Zeroizing::new(String::with_capacity(9 + 2 * password.len()));
        line.push_str("*:*:*:*:");
        for ch in password.chars() {
            if matches!(ch, '\\' | ':') {
                line.push('\\');
            }
            line.push(ch);
        }
        line.push('\n');
        file.write_all(line.as_bytes()).map_err(file_error)?;
    }
    Ok(file)
}

// libpq uses OpenSSL, which may not use the Windows trust store. Supply the
// same native roots and optional PEM as the interactive connection.
fn ca_bundle(profile: &Profile) -> Result<NamedTempFile, String> {
    let mut roots = rustls_native_certs::load_native_certs().certs;
    roots.extend(super::tls::additional_certs(profile.ca_file.trim())?);
    if roots.is_empty() {
        return Err("Nenhuma CA TLS disponível. Informe um certificado PEM.".into());
    }
    let mut file = NamedTempFile::new().map_err(file_error)?;
    let mut pem = Vec::new();
    for root in roots {
        pem.extend_from_slice(b"-----BEGIN CERTIFICATE-----\n");
        for line in BASE64_STANDARD.encode(root).as_bytes().chunks(64) {
            pem.extend_from_slice(line);
            pem.push(b'\n');
        }
        pem.extend_from_slice(b"-----END CERTIFICATE-----\n");
    }
    file.write_all(&pem).map_err(file_error)?;
    Ok(file)
}

fn tool(dir: &Path, operation: Operation) -> Result<Command, String> {
    if !dir.is_absolute() || !operation.executable(dir).is_file() {
        return Err(format!(
            "Selecione a pasta bin do PostgreSQL que contém {}.",
            operation.tool()
        ));
    }
    let mut cmd = Command::new(operation.executable(dir));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    for (name, _) in env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("PG")
        {
            cmd.env_remove(name);
        }
    }
    cmd.env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    Ok(cmd)
}

fn command(
    profile: &Profile,
    dir: &Path,
    operation: Operation,
    selection: &Selection,
) -> Result<Command, String> {
    if profile.engine != database::Engine::PostgreSql {
        return Err("Os utilitários PostgreSQL exigem um perfil PostgreSQL.".into());
    }
    if profile.read_only && matches!(operation, Operation::Restore { .. }) {
        return Err("Perfil de consulta. A restauração está desativada.".into());
    }
    let host = profile.host.trim();
    if host.is_empty()
        || host.contains([',', '/', '\\'])
        || profile.port == 0
        || profile.user.trim().is_empty()
        || profile.database.trim().is_empty()
    {
        return Err("Confira o host, a porta, o banco e o usuário do perfil.".into());
    }
    let mut cmd = tool(dir, operation)?;
    let mode = match profile.tls {
        TlsMode::VerifyFull => "verify-full",
        TlsMode::Require => "require",
        TlsMode::Disable => "disable",
    };
    // An ASCII URI preserves UTF-8 even with the Windows ANSI argv and keeps
    // names containing '=' or '?' from overriding any connection parameter.
    let uri = format!(
        "postgresql:///{}?user={}&host={}&port={}",
        utf8_percent_encode(&profile.database, NON_ALPHANUMERIC),
        utf8_percent_encode(&profile.user, NON_ALPHANUMERIC),
        utf8_percent_encode(host, NON_ALPHANUMERIC),
        profile.port,
    );
    cmd.env("PGSSLMODE", mode)
        .env("PGSSLCERTMODE", "disable")
        .env("PGGSSENCMODE", "disable")
        .env("PGAPPNAME", "DBear")
        .env("PGCONNECT_TIMEOUT", "12")
        .arg(format!("--dbname={uri}"))
        .args(["--no-password", "--format=custom"])
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    selection.apply(&mut cmd, operation)?;
    match operation {
        Operation::Dump(Scope::Schema) => {
            cmd.arg("--schema-only");
        }
        Operation::Dump(Scope::Data) => {
            cmd.arg("--data-only");
        }
        Operation::Dump(Scope::All) => {}
        Operation::Restore { clean, ownership } => {
            cmd.args(["--single-transaction", "--exit-on-error"]);
            if !ownership {
                cmd.args(["--no-owner", "--no-privileges"]);
            }
            if clean {
                cmd.args(["--clean", "--if-exists"]);
            }
        }
    }
    Ok(cmd)
}

fn check_archive(file: &mut File) -> Result<(), String> {
    let mut signature = [0; 5];
    file.rewind().map_err(file_error)?;
    if file.read_exact(&mut signature).is_err() || &signature != b"PGDMP" {
        return Err("Arquivo inválido. Selecione um backup no formato personalizado do pg_dump (.backup ou .dump).".into());
    }
    file.rewind().map_err(file_error)
}

fn run(
    plan: &Plan,
    password: &str,
    review: Option<Review>,
    cancel: Receiver<()>,
) -> Result<String, String> {
    let profile = &plan.profile;
    let path = &plan.file;
    let operation = plan.operation;
    let mut cmd = command(profile, &plan.bin, operation, &plan.selection)?;
    check_cancelled(&cancel)?;
    let archive = plan.validate(password, review, &cancel)?;
    // Use file handles for both directions. No shell, path encoding in the
    // utility or full backup in memory. Never truncate the previous backup.
    let staged = match operation {
        Operation::Dump(_) => {
            let dir = path.parent().ok_or("Escolha o destino do backup.")?;
            let tmp = NamedTempFile::new_in(dir).map_err(file_error)?;
            cmd.stdout(tmp.as_file().try_clone().map_err(file_error)?);
            Some(tmp)
        }
        Operation::Restore { .. } => {
            let file = &archive.as_ref().ok_or("Inventário indisponível.")?.file;
            cmd.stdin(file.try_clone().map_err(file_error)?);
            None
        }
    };
    let pass = passfile(password)?;
    cmd.env("PGPASSFILE", pass.path());
    let ca = (profile.tls == TlsMode::VerifyFull)
        .then(|| ca_bundle(profile))
        .transpose()?;
    if let Some(ca) = &ca {
        cmd.env("PGSSLROOTCERT", ca.path());
    }
    let start = std::time::Instant::now();
    let detail = execute(cmd, &cancel, operation.tool(), staged.is_none())?;
    drop(pass);
    let amount = if let Some(mut tmp) = staged {
        check_archive(tmp.as_file_mut())?;
        let entries = plan.inspect(tmp.as_file_mut(), &cancel)?;
        tmp.as_file().sync_all().map_err(file_error)?;
        check_cancelled(&cancel)?;
        tmp.persist(path).map_err(|e| file_error(e.error))?;
        format!(
            "Arquivo gerado e inventário lido · {} entradas. A recuperação ainda requer um ensaio.",
            entries.len()
        )
    } else {
        let entries = archive
            .ok_or("Resultado desconhecido. Confira o destino.")?
            .entries;
        plan.verify(password, &entries, &cancel)
            .unwrap_or_else(|e| format!("Processo concluído. Conferência incompleta. {e}"))
    };
    Ok(format!(
        "{} · {:.1} s\n{amount}\n{detail}",
        plan.selection.label(),
        start.elapsed().as_secs_f32()
    ))
}

fn execute(
    mut cmd: Command,
    cancel: &Receiver<()>,
    operation: &str,
    writing: bool,
) -> Result<String, String> {
    let mut log = tempfile::tempfile().map_err(file_error)?;
    cmd.stderr(log.try_clone().map_err(file_error)?);
    check_cancelled(cancel)?;
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Não foi possível executar {operation}. {e}"))?;
    drop(cmd);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "Falha ao acompanhar {operation}. Confira o resultado. {e}"
                ));
            }
        }
        if !matches!(
            cancel.recv_timeout(Duration::from_millis(100)),
            Err(RecvTimeoutError::Timeout)
        ) && child.kill().is_ok()
        {
            let _ = child.wait();
            return Err(if !writing {
                "Backup cancelado. O destino foi preservado."
            } else {
                "Restauração interrompida. Resultado desconhecido. Confira o banco antes de tentar novamente."
            }
            .into());
        }
    };
    log.rewind().map_err(file_error)?;
    let mut bytes = Vec::new();
    log.take(16 * 1024)
        .read_to_end(&mut bytes)
        .map_err(file_error)?;
    let detail = String::from_utf8_lossy(&bytes).trim().to_owned();
    if !status.success() {
        let warning = if writing {
            " Confira o destino antes de repetir."
        } else {
            ""
        };
        return Err(format!(
            "Falha no {operation} ({status}).{warning}\n{detail}"
        ));
    }
    Ok(detail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_quotes_the_profile_and_requires_explicit_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile {
            host: "localhost".into(),
            database: "b?sslmode=disable".into(),
            user: "joão".into(),
            ..Default::default()
        };
        let restore = Operation::Restore {
            clean: false,
            ownership: false,
        };
        File::create(restore.executable(dir.path())).unwrap();
        let cmd = command(&profile, dir.path(), restore, &Selection::Database).unwrap();
        let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert!(args.contains(
            &"--dbname=postgresql:///b%3Fsslmode%3Ddisable?user=jo%C3%A3o&host=localhost&port=5432"
        ));
        for required in [
            "--single-transaction",
            "--no-privileges",
            "--no-owner",
            "--no-password",
        ] {
            assert!(args.contains(&required));
        }
        assert!(!args.contains(&"--clean"));
        let vars: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(key, value)| Some((key.to_str()?, value?.to_str()?)))
            .collect();
        assert_eq!(vars["PGSSLMODE"], "verify-full");
        assert!(!vars.contains_key("PGPASSWORD"));
        assert!(!vars.contains_key("PGHOSTADDR"));
    }

    #[test]
    fn password_file_is_escaped_and_removed() {
        let file = passfile(r"a:b\c").unwrap();
        let path = file.path().to_owned();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "*:*:*:*:a\\:b\\\\c\n"
        );
        drop(file);
        assert!(!path.exists());
        assert!(passfile("a\nb").is_err());
    }

    #[test]
    fn refuses_sql_scripts_and_truncated_headers() {
        for input in ["SELECT 1;", "", "PGDM"] {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(input.as_bytes()).unwrap();
            assert!(check_archive(&mut file).is_err());
        }
    }
}

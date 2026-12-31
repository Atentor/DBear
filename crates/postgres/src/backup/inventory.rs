//! Never feed a backup to a server during review. pg_restore reads the TOC
//! through a pinned file handle, including for paths outside the local ANSI code page.
use super::*;
use std::{collections::BTreeMap, time::SystemTime};
use tokio_postgres::{Client, NoTls, Socket, tls::MakeTlsConnect};
mod catalog;
#[cfg(test)]
mod tests;

const RESTORE: Operation = Operation::Restore {
    clean: false,
    ownership: false,
};
const MAX_ITEMS: usize = 100_000;
const MAX_TOC: usize = 24 * 1024 * 1024;
const MAX_TEXT: usize = 96 * 1024;
const MAX_PREVIEW: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selection {
    Database,
    Schemas(Vec<String>),
    Tables { schema: String, names: Vec<String> },
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

impl Selection {
    pub(super) fn from_schema(schema: &str) -> Self {
        if schema.is_empty() {
            Self::Database
        } else {
            Self::Schemas(vec![schema.into()])
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::Database => "Banco inteiro · sem papéis e tablespaces globais".into(),
            Self::Schemas(names) => format!("Schemas · {}", names.join(", ")),
            Self::Tables { schema, names } => format!("Tabelas em {schema} · {}", names.join(", ")),
        }
    }
    fn schemas(&self) -> &[String] {
        match self {
            Self::Database => &[],
            Self::Schemas(names) => names,
            Self::Tables { schema, .. } => std::slice::from_ref(schema),
        }
    }
    fn tables(&self) -> &[String] {
        match self {
            Self::Tables { names, .. } => names,
            _ => &[],
        }
    }
    pub(super) fn apply(&self, cmd: &mut Command, operation: Operation) -> Result<(), String> {
        if matches!(self, Self::Database) {
            return Ok(());
        }
        let names = self.schemas();
        let tables = self.tables();
        if names.is_empty()
            || matches!(self, Self::Tables { .. }) && tables.is_empty()
            || names.len() + tables.len() > 128
            || names
                .iter()
                .chain(tables)
                .any(|n| n.is_empty() || n.len() > 128 || n.contains(['\0', '\r', '\n']))
        {
            return Err("Informe de 1 a 128 nomes de objetos válidos, um por linha.".into());
        }
        // --strict-names is deliberately used on each filtered invocation,
        // including when running without the desktop review.
        cmd.arg("--strict-names");
        match (operation, self) {
            (Operation::Dump(_), Self::Tables { schema, names }) => {
                for name in names {
                    cmd.arg(format!("--table={}.{}", quoted(schema), quoted(name)));
                }
            }
            (Operation::Dump(_), _) => {
                for name in names {
                    cmd.arg(format!("--schema={}", quoted(name)));
                }
            }
            (Operation::Restore { .. }, _) => {
                for name in names {
                    cmd.arg(format!("--schema={name}"));
                }
                for name in tables {
                    cmd.arg(format!("--table={name}"));
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(super) struct Plan {
    pub(super) profile: Profile,
    pub(super) bin: PathBuf,
    pub(super) file: PathBuf,
    pub(super) operation: Operation,
    pub(super) selection: Selection,
}

pub(super) struct Archive {
    pub file: File,
    pub entries: Vec<String>,
    length: u64,
    modified: SystemTime,
}

pub struct Review {
    pub(super) plan: Plan,
    pub summary: String,
    pub preview: String,
    archive: Option<Archive>,
    identity: String,
    existing: Vec<(String, u32)>,
}

pub struct ReviewJob {
    stop: Sender<()>,
    result: Receiver<Result<Review, String>>,
}

impl ReviewJob {
    pub fn start(
        profile: Profile,
        password: impl FnOnce() -> Result<Zeroizing<String>, String> + Send + 'static,
        bin: PathBuf,
        file: PathBuf,
        operation: Operation,
        selection: Selection,
        preview: bool,
    ) -> Result<Self, String> {
        let plan = Plan::new(profile, bin, file, operation, selection);
        let (stop, cancel) = mpsc::channel();
        let (send, result) = mpsc::channel();
        thread::Builder::new()
            .name("pg-backup-review".into())
            .spawn(move || {
                let outcome = password().and_then(|pw| plan.review(&pw, preview, &cancel));
                let _ = send.send(outcome);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { stop, result })
    }

    pub fn poll(&self) -> Option<Result<Review, String>> {
        match self.result.try_recv() {
            Ok(v) => Some(v),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("A revisão foi interrompida.".into()))
            }
        }
    }

    pub fn cancel(&self) {
        let _ = self.stop.send(());
    }
}

pub(super) fn check_cancelled(cancel: &Receiver<()>) -> Result<(), String> {
    if matches!(cancel.try_recv(), Err(mpsc::TryRecvError::Empty)) {
        Ok(())
    } else {
        Err("Backup cancelado antes de aplicar a operação.".into())
    }
}

fn output(
    mut cmd: Command,
    cancel: &Receiver<()>,
    label: &str,
    limit: usize,
) -> Result<String, String> {
    let mut out = tempfile::tempfile().map_err(file_error)?;
    cmd.stdout(out.try_clone().map_err(file_error)?);
    execute(cmd, cancel, label, false)?;
    out.rewind().map_err(file_error)?;
    let mut bytes = Vec::new();
    out.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(file_error)?;
    if bytes.len() > limit {
        if limit != MAX_PREVIEW {
            return Err("O inventário excede 24 MiB. Reduza a seleção.".into());
        }
        bytes.truncate(limit);
        bytes.extend_from_slice("\n… Prévia limitada a 256 KiB.".as_bytes());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_entries(contents: &str) -> Result<Vec<String>, String> {
    let entries: Vec<_> = contents
        .lines()
        .filter_map(|line| {
            let (id, entry) = line.trim().split_once(';')?;
            id.parse::<u32>().ok()?;
            let (_, entry) = entry.trim_start().split_once(' ')?;
            let (_, entry) = entry.trim_start().split_once(' ')?;
            let description = entry.trim_start();
            if description.is_empty()
                || ["ENCODING ", "STDSTRINGS ", "SEARCHPATH "]
                    .iter()
                    .any(|prefix| description.starts_with(prefix))
            {
                return None;
            }
            Some(description.to_owned())
        })
        .collect();
    if entries.is_empty() {
        return Err(
            "Seleção vazia. O arquivo não contém objetos restauráveis para esse filtro.".into(),
        );
    }
    if entries.len() > MAX_ITEMS {
        return Err("Mais de 100.000 entradas. Reduza o escopo para revisar o inventário.".into());
    }
    Ok(entries)
}

fn short_list<'a>(list: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for value in list {
        if out.len() + value.len() > MAX_TEXT {
            out.push_str("… Exibição parcial.\n");
            break;
        }
        out.push_str(value);
        out.push('\n');
    }
    out
}

impl Plan {
    pub(super) fn new(
        profile: Profile,
        bin: PathBuf,
        file: PathBuf,
        operation: Operation,
        selection: Selection,
    ) -> Self {
        Self {
            profile,
            bin,
            file,
            operation,
            selection,
        }
    }

    fn read_archive(
        &self,
        file: &mut File,
        preview: bool,
        cancel: &Receiver<()>,
    ) -> Result<String, String> {
        check_archive(file)?;
        let mut cmd = tool(&self.bin, RESTORE)?;
        cmd.args(["--format=custom", "--no-password"]);
        if preview {
            cmd.args(["--schema-only", "--file=-"]);
            if let Operation::Restore { clean, ownership } = self.operation {
                if clean {
                    cmd.args(["--clean", "--if-exists"]);
                }
                if !ownership {
                    cmd.args(["--no-owner", "--no-privileges"]);
                }
            }
        } else {
            cmd.arg("--list");
            if let Operation::Restore {
                ownership: false, ..
            } = self.operation
            {
                cmd.arg("--no-privileges");
            }
        }
        self.selection.apply(&mut cmd, RESTORE)?;
        cmd.stdin(file.try_clone().map_err(file_error)?);
        let text = output(
            cmd,
            cancel,
            "pg_restore",
            if preview { MAX_PREVIEW } else { MAX_TOC },
        )?;
        file.rewind().map_err(file_error)?;
        Ok(text)
    }

    pub(super) fn inspect(
        &self,
        file: &mut File,
        cancel: &Receiver<()>,
    ) -> Result<Vec<String>, String> {
        parse_entries(&self.read_archive(file, false, cancel)?)
    }

    fn open_archive(&self, cancel: &Receiver<()>) -> Result<Option<Archive>, String> {
        if matches!(self.operation, Operation::Dump(_)) {
            return Ok(None);
        }
        let mut file = File::open(&self.file).map_err(file_error)?;
        let metadata = file.metadata().map_err(file_error)?;
        let entries = self.inspect(&mut file, cancel)?;
        Ok(Some(Archive {
            file,
            entries,
            length: metadata.len(),
            modified: metadata.modified().map_err(file_error)?,
        }))
    }

    fn version(
        &self,
        operation: Operation,
        cancel: &Receiver<()>,
    ) -> Result<(u32, String), String> {
        let mut cmd = tool(&self.bin, operation)?;
        cmd.arg("--version");
        let text = output(cmd, cancel, operation.tool(), 4096)?;
        let major = text
            .split_whitespace()
            .find_map(|s| s.split('.').next()?.parse::<u32>().ok())
            .ok_or_else(|| format!("Versão de {} desconhecida.", operation.tool()))?;
        Ok((major, text.trim().to_owned()))
    }

    fn identity(&self, snapshot: &Snapshot, cancel: &Receiver<()>) -> Result<String, String> {
        let (restore, mut version) = self.version(RESTORE, cancel)?;
        if matches!(self.operation, Operation::Dump(_)) {
            let (dump, text) = self.version(self.operation, cancel)?;
            if dump < snapshot.major || restore < dump {
                return Err(format!(
                    "Utilitários incompatíveis. Servidor {}, pg_dump {dump}, pg_restore {restore}.",
                    snapshot.major
                ));
            }
            version = format!("{text} · {version}");
        }
        Ok(format!("{version}\n{}", snapshot.identity))
    }

    fn review(
        self,
        password: &str,
        preview: bool,
        cancel: &Receiver<()>,
    ) -> Result<Review, String> {
        command(&self.profile, &self.bin, self.operation, &self.selection)?;
        let mut archive = self.open_archive(cancel)?;
        let snapshot = self.snapshot(password, cancel, None)?;
        let identity = self.identity(&snapshot, cancel)?;
        let existing = snapshot.existing(archive.as_ref());
        let mut summary = format!(
            "{}\n{identity}\n{} objetos catalogados · {} dependências externas visíveis.\n{}",
            self.selection.label(),
            snapshot.objects.len(),
            snapshot.dependencies.len(),
            short_list(snapshot.dependencies.iter().map(String::as_str))
        );
        let preview = if let Some(archive) = &mut archive {
            summary.push_str(&format!(
                "{} entradas selecionadas · {} objetos já presentes no destino.\n{}",
                archive.entries.len(),
                existing.len(),
                short_list(archive.entries.iter().map(String::as_str))
            ));
            if !existing.is_empty() {
                summary.push_str("Objetos já presentes\n");
                summary.push_str(&short_list(existing.iter().map(|(n, _)| n.as_str())));
            }
            if preview {
                self.read_archive(&mut archive.file, true, cancel)?
            } else {
                String::new()
            }
        } else {
            summary.push_str(&short_list(snapshot.objects.keys().map(String::as_str)));
            String::new()
        };
        Ok(Review {
            plan: self,
            summary,
            preview,
            archive,
            identity,
            existing,
        })
    }

    pub(super) fn validate(
        &self,
        password: &str,
        review: Option<Review>,
        cancel: &Receiver<()>,
    ) -> Result<Option<Archive>, String> {
        let Some(mut review) = review else {
            return self.open_archive(cancel);
        };
        if let Some(archive) = &mut review.archive {
            let metadata = archive.file.metadata().map_err(file_error)?;
            if metadata.len() != archive.length
                || metadata.modified().map_err(file_error)? != archive.modified
                || self.inspect(&mut archive.file, cancel)? != archive.entries
            {
                return Err("O arquivo mudou depois da revisão. Revise novamente.".into());
            }
        }
        let snapshot = self.snapshot(password, cancel, None)?;
        if self.identity(&snapshot, cancel)? != review.identity
            || snapshot.existing(review.archive.as_ref()) != review.existing
        {
            return Err(
                "O servidor, os utilitários ou os objetos mudaram. Revise a operação novamente."
                    .into(),
            );
        }
        Ok(review.archive)
    }

    pub(super) fn verify(
        &self,
        password: &str,
        entries: &[String],
        cancel: &Receiver<()>,
    ) -> Result<String, String> {
        let snapshot = self.snapshot(password, cancel, Some(entries))?;
        let mut checked = 0;
        let mut issues = Vec::new();
        let ownership = matches!(
            self.operation,
            Operation::Restore {
                ownership: true,
                ..
            }
        );
        for entry in entries {
            if !verifiable(entry) {
                continue;
            }
            checked += 1;
            match snapshot.lookup(entry) {
                None => issues.push(format!("Ausente ou não identificado · {entry}")),
                Some((object, owner)) => {
                    if !object.valid {
                        issues.push(format!("Inválido ou não validado · {entry}"));
                    }
                    if ownership && !owner.is_empty() && owner != "-" && owner != object.owner {
                        issues.push(format!("Proprietário diferente · {entry}"));
                    }
                }
            }
        }
        let status = if checked == 0 {
            "Sem objetos comparáveis no catálogo."
        } else if issues.is_empty() {
            "Inventário verificado no escopo indicado."
        } else {
            "Conferência incompleta. Há divergências."
        };
        Ok(format!(
            "Processo concluído. {status}\n{} entradas, {checked} conferidas por nome, {} divergências. {} amostras de leitura de até uma linha, {} não vazias.\n{}A conferência não compara todo o conteúdo ou as ACLs. Valide as permissões e os dados de referência antes de liberar.",
            entries.len(),
            issues.len(),
            snapshot.samples,
            snapshot.nonempty,
            short_list(issues.iter().map(String::as_str))
        ))
    }
}

fn verifiable(entry: &str) -> bool {
    [
        "TABLE ",
        "VIEW ",
        "MATERIALIZED VIEW ",
        "SEQUENCE ",
        "INDEX ",
        "CONSTRAINT ",
        "FK CONSTRAINT ",
    ]
    .iter()
    .any(|p| entry.starts_with(p))
        && !["TABLE ATTACH ", "INDEX ATTACH ", "SEQUENCE OWNED BY "]
            .iter()
            .any(|p| entry.starts_with(p))
}

struct Object {
    oid: u32,
    owner: String,
    valid: bool,
    table: Option<(String, String)>,
}

#[derive(Default)]
struct Snapshot {
    identity: String,
    major: u32,
    dependencies: Vec<String>,
    objects: BTreeMap<String, Object>,
    samples: usize,
    nonempty: usize,
}

impl Snapshot {
    fn lookup<'a>(&self, entry: &'a str) -> Option<(&Object, &'a str)> {
        let mut normalized = entry;
        for (prefix, kind) in [
            ("TABLE DATA ", "TABLE "),
            ("SEQUENCE SET ", "SEQUENCE "),
            ("MATERIALIZED VIEW DATA ", "MATERIALIZED VIEW "),
        ] {
            if let Some(rest) = entry.strip_prefix(prefix) {
                let key = format!("{kind}{rest}");
                return self.find(&key).map(|(object, offset)| {
                    (object, &entry[offset + prefix.len() - kind.len()..])
                });
            }
        }
        normalized = normalized.trim_end();
        self.find(normalized)
            .map(|(object, offset)| (object, &normalized[offset..]))
    }

    // TOC labels may contain whitespace. Match against server-supplied identifiers;
    // never interpolate a label from a dump into a SQL command.
    fn find(&self, entry: &str) -> Option<(&Object, usize)> {
        entry
            .rmatch_indices(' ')
            .find_map(|(i, _)| self.objects.get(&entry[..i]).map(|o| (o, i + 1)))
    }

    fn existing(&self, archive: Option<&Archive>) -> Vec<(String, u32)> {
        let Some(archive) = archive else {
            return self
                .objects
                .iter()
                .map(|(name, obj)| (name.clone(), obj.oid))
                .collect();
        };
        archive
            .entries
            .iter()
            .filter_map(|entry| self.lookup(entry).map(|(obj, _)| (entry.clone(), obj.oid)))
            .collect()
    }
}

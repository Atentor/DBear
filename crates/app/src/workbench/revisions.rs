//! Compare two committed versions of the current file. No checkout, index
//! writes, text conversion, user diff programs or partial-clone fetches.
use super::{heading, sql_preview};
use crate::model::preferences::Job;
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
const LIMIT: u64 = 1024 * 1024;
const REPO_ERROR: &str =
    "Não foi possível ler as revisões. Confira a instalação do Git e o repositório local.";

fn read(path: &Path, args: &[&str]) -> Result<String, String> {
    let file = path.file_name().ok_or(REPO_ERROR)?;
    let parent = path.parent().ok_or(REPO_ERROR)?;
    let mut cmd = Command::new("git");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_EXTERNAL_DIFF",
        "GIT_CONFIG_COUNT",
    ] {
        cmd.env_remove(name);
    }
    let mut process = cmd
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(parent)
        .args([
            "--no-pager",
            "--no-optional-locks",
            "--no-replace-objects",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "log.showSignature=false",
            "-c",
            "color.ui=false",
        ])
        .args(args)
        .arg("--")
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| REPO_ERROR)?;
    let mut bytes = vec![];
    let read = process
        .stdout
        .take()
        .unwrap()
        .take(LIMIT + 1)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > LIMIT as usize {
        let _ = process.kill();
        let _ = process.wait();
        return Err("A comparação não pôde ser lida dentro do limite de 1 MiB.".into());
    }
    if !process.wait().is_ok_and(|s| s.success()) {
        return Err(REPO_ERROR.into());
    }
    String::from_utf8(bytes).map_err(|_| "O histórico precisa estar em UTF-8.".into())
}
fn list(path: &Path) -> Result<Vec<(String, String)>, String> {
    let text = read(
        path,
        &[
            "log",
            "--no-show-signature",
            "--format=%H %cs",
            "--no-notes",
            "--max-count=60",
        ],
    )?;
    let mut rows = vec![];
    for line in text.lines() {
        let (hash, date) = line.split_once(' ').ok_or(REPO_ERROR)?;
        if !matches!(hash.len(), 40 | 64) || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(REPO_ERROR.into());
        }
        rows.push((hash.into(), format!("{date} · {}", &hash[..10])));
    }
    if rows.len() < 2 {
        return Err("O arquivo precisa de duas revisões no histórico deste caminho.".into());
    }
    Ok(rows)
}
fn diff(path: &Path, a: &str, b: &str) -> Result<String, String> {
    read(
        path,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--unified=4",
            a,
            b,
        ],
    )
}

pub(super) struct Revisions {
    path: PathBuf,
    pending: Option<Job<Vec<(String, String)>>>,
    changes: Option<Job<String>>,
    rows: Vec<(String, String)>,
    left: usize,
    right: usize,
    output: Option<Result<String, String>>,
}
impl Revisions {
    pub(super) fn open(ctx: &egui::Context, path: PathBuf) -> Self {
        let source = path.clone();
        Self {
            path,
            pending: Some(Job::start(ctx, move || list(&source))),
            changes: None,
            rows: vec![],
            left: 1,
            right: 0,
            output: None,
        }
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui, height: f32) {
        heading(ui, "Revisões Git");
        ui.weak(format!(
            "{} · até 60 revisões locais deste caminho. O rascunho atual fica fora da comparação.",
            self.path.display()
        ));
        if let Some(result) = self.pending.as_ref().and_then(Job::poll) {
            self.pending = None;
            match result {
                Ok(rows) => self.rows = rows,
                Err(e) => self.output = Some(Err(e)),
            }
        }
        if let Some(result) = self.changes.as_ref().and_then(Job::poll) {
            self.changes = None;
            self.output = Some(result);
        }
        if self.pending.is_some() || self.changes.is_some() {
            ui::busy(ui);
            return;
        }
        if !self.rows.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for (label, index) in [("De", &mut self.left), ("Para", &mut self.right)] {
                    ui.label(label);
                    egui::ComboBox::from_id_salt(label)
                        .selected_text(&self.rows[*index].1)
                        .show_ui(ui, |ui| {
                            for (i, (_, caption)) in self.rows.iter().enumerate() {
                                if ui.selectable_value(index, i, caption).changed() {
                                    self.output = None;
                                }
                            }
                        });
                }
                if ui
                    .add_enabled(self.left != self.right, egui::Button::new("Comparar"))
                    .clicked()
                {
                    let path = self.path.clone();
                    let a = self.rows[self.left].0.clone();
                    let b = self.rows[self.right].0.clone();
                    self.output = None;
                    self.changes = Some(Job::start(ui.ctx(), move || diff(&path, &a, &b)));
                }
            });
        }
        match &self.output {
            Some(Err(e)) => {
                ui.colored_label(ui::palette(ui).warning, e);
            }
            Some(Ok(s)) if s.is_empty() => {
                ui.label("Conteúdo idêntico.");
            }
            Some(Ok(s)) => sql_preview(ui, s, (height - 76.).max(68.)),
            None => {}
        }
    }
}

#[test]
#[ignore = "Requires local Git checkout with two revisions of README.md"]
fn read_only_history_and_blob_diff() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md");
    let revisions = list(&path).unwrap();
    let changes = diff(&path, &revisions[1].0, &revisions[0].0).unwrap();
    assert!(changes.contains("README.md"));
}

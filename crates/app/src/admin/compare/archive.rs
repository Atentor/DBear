//! Opt-in offline comparisons. An archive carries neither a live session nor an executable task.
use super::{Comparison, Report, Row, Snapshot};
use database::WorkspaceContext;
use serde::{Deserialize, Serialize};
use settings::WorkspaceFile;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    time::SystemTime,
};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Capture {
    dbear_comparison: u8,
    title: String,
    at: SystemTime,
    owner: WorkspaceContext,
    report: Option<Report>,
    partial: bool,
    columns: Vec<String>,
    rows: Vec<Row>,
}

const MAX_ARCHIVE: usize = 20 * 1024 * 1024;
const BAD_FILE: &str = "Captura incompatível, incompleta ou acima do limite.";

impl Capture {
    fn save(snapshot: Snapshot, path: PathBuf) -> Result<(), String> {
        let capture = Self {
            dbear_comparison: 1,
            title: snapshot.title,
            at: snapshot.at,
            owner: snapshot.context.workspace().clone(),
            report: snapshot.report,
            partial: snapshot.partial,
            columns: snapshot.columns,
            rows: snapshot.rows,
        };
        capture.validate()?;
        let bytes = Zeroizing::new(serde_json::to_vec(&capture).map_err(|_| BAD_FILE)?);
        if bytes.len() > MAX_ARCHIVE {
            return Err(BAD_FILE.into());
        }
        WorkspaceFile::at(path)
            .write(&bytes)
            .map_err(|e| format!("Falha ao salvar a captura. {e}"))
    }
    fn validate(&self) -> Result<(), String> {
        if self.dbear_comparison != 1
            || self.title.len() > 16384
            || self.columns.len() > 4096
            || self.report.is_some_and(Report::restricted)
            || !super::within_limits(&self.columns, &self.rows)
            || self.rows.iter().any(|row| row.len() != self.columns.len())
        {
            return Err(BAD_FILE.into());
        }
        Ok(())
    }
    fn load(path: PathBuf) -> Result<Snapshot, String> {
        let bytes = Zeroizing::new(
            WorkspaceFile::at(path)
                .read_protected_limited(MAX_ARCHIVE + 65536)
                .map_err(|_| "Arquivo inválido ou protegido por outro usuário do Windows.")?,
        );
        if bytes.len() > MAX_ARCHIVE {
            return Err(BAD_FILE.into());
        }
        let data: Self = serde_json::from_slice(&bytes).map_err(|_| BAD_FILE)?;
        data.validate()?;
        Ok(Snapshot {
            title: data.title,
            at: data.at,
            engine: data.owner.engine,
            context: data.owner.into(),
            id: u64::MAX,
            offline: true,
            report: data.report,
            partial: data.partial,
            columns: data.columns,
            rows: data.rows,
        })
    }
}
enum Response {
    Saved,
    Loaded(Box<Snapshot>, bool),
}
#[derive(Default)]
pub(super) struct Storage {
    pending: Option<Receiver<Result<Response, String>>>,
    message: Option<Result<String, String>>,
}
impl Storage {
    fn run(
        &mut self,
        ctx: &egui::Context,
        job: impl FnOnce() -> Result<Response, String> + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.pending = Some(rx);
        self.message = None;
        if std::thread::Builder::new()
            .name("dbear-comparison".into())
            .spawn(move || {
                let _ = tx.send(job());
                ctx.request_repaint();
            })
            .is_err()
        {
            self.pending = None;
            self.message = Some(Err("Não foi possível iniciar a leitura ou gravação.".into()));
        }
    }
    fn dialog() -> rfd::FileDialog {
        rfd::FileDialog::new().add_filter("Captura protegida do DBear", &["dbearcmp"])
    }
}
impl Comparison {
    pub(super) fn archive_buttons(
        &mut self,
        ui: &mut egui::Ui,
        source: &mut Option<Snapshot>,
    ) -> bool {
        if let Some(rx) = &self.storage.pending {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => {
                    ui.spinner();
                    ui.label("Processando captura protegida…");
                    return true;
                }
                Err(_) => Err("Falha ao processar a captura.".into()),
            };
            self.storage.pending = None;
            self.storage.message = Some(result.map(|response| match response {
                Response::Saved => "Captura protegida salva.".into(),
                Response::Loaded(data, is_source) => {
                    if is_source {
                        *source = Some(*data);
                    } else {
                        self.keys = super::default_keys(Some(&data));
                        self.target = Ok(*data);
                    }
                    self.result = Ok(vec![]);
                    self.compared = false;
                    self.selected.clear();
                    "Captura carregada.".into()
                }
            }));
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(source.is_some(), egui::Button::new("Salvar origem…"))
                .on_hover_text(
                    "Arquivo protegido para este usuário do Windows. Inclui os valores da captura.",
                )
                .clicked()
                && let Some(path) = Storage::dialog()
                    .set_file_name("origem.dbearcmp")
                    .save_file()
                && let Some(snapshot) = source.clone()
            {
                self.storage.run(ui.ctx(), move || {
                    Capture::save(snapshot, path).map(|_| Response::Saved)
                });
            }
            for (label, is_source) in [("Abrir origem…", true), ("Abrir destino…", false)] {
                if ui.button(label).clicked()
                    && let Some(path) = Storage::dialog().pick_file()
                {
                    self.storage.run(ui.ctx(), move || {
                        Capture::load(path).map(|s| Response::Loaded(Box::new(s), is_source))
                    });
                }
            }
            if let Some(message) = &self.storage.message {
                match message {
                    Ok(ok) => ui.weak(ok),
                    Err(e) => ui.colored_label(ui::palette(ui).warning, e),
                };
            }
        });
        self.storage.pending.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protected_roundtrip_never_grants_a_session_or_ddl() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("test.dbearcmp");
        let original = Snapshot {
            title: "sensitive-test-value".into(),
            at: SystemTime::now(),
            engine: database::Engine::PostgreSql,
            context: WorkspaceContext::default().into(),
            id: 1,
            offline: false,
            report: Some(Report::Structure),
            partial: false,
            columns: ["t", "c", "type", "null", "default"]
                .map(String::from)
                .to_vec(),
            rows: vec![vec![
                Some("a".into()),
                Some("c".into()),
                Some("text".into()),
                Some("Y".into()),
                None,
            ]],
        };
        Capture::save(original.clone(), path.clone()).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains(&original.title));
        let mut restored = Capture::load(path.clone()).unwrap();
        assert!(restored.offline && !restored.context.same_session(&original.context));
        assert_eq!(restored.rows, original.rows);
        restored.rows[0][1] = Some("d".into());
        let differences = super::super::diff(&original, &restored, &[0, 1].into()).unwrap();
        assert_eq!(differences.len(), 2);
        assert!(differences.iter().all(|d| d.ddl.is_none()));
        std::fs::write(&path, b"{}").unwrap();
        assert!(Capture::load(path.clone()).is_err());
        let mut invalid = original;
        invalid.rows[0].clear();
        assert!(Capture::save(invalid, path).is_err());
    }
}

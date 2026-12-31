//! Read-only contract for locally delivered telemetry. No commands or URLs are accepted.
use crate::model::preferences::Job;
use database::WorkspaceContext;
use serde::Deserialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    source: String,
    host: String,
    port: u16,
    database: String,
    collected_unix: u64,
    checks: Vec<Check>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Check {
    name: String,
    ok: bool,
    detail: String,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn read_status(path: &Path, scope: &WorkspaceContext) -> Result<Status, String> {
    const LIMIT: u64 = 256 * 1024;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Err("Selecione um arquivo JSON regular.".into());
    }
    let mut buf = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    if buf.len() > LIMIT as usize {
        return Err("O arquivo de indicadores excede 256 KiB.".into());
    }
    let status: Status = serde_json::from_slice(&buf).map_err(|e| e.to_string())?;
    if !scope.host.eq_ignore_ascii_case(&status.host)
        || scope.port != status.port
        || scope.database != status.database
    {
        return Err("Host, porta ou banco do arquivo não correspondem à sessão.".into());
    }
    if status.collected_unix > now() + 60
        || status.source.is_empty()
        || status.checks.is_empty()
        || status.checks.len() > 128
    {
        return Err(
            "Confira a origem, o relógio da coleta e a quantidade de indicadores (1 a 128).".into(),
        );
    }
    Ok(status)
}

#[derive(Default)]
pub(super) struct Operations {
    file: Option<PathBuf>,
    loading: Option<Job<Status>>,
    last: Option<Instant>,
    status: Option<Result<Status, String>>,
    blocked: usize,
    stale: u64,
}
impl Operations {
    fn reload(&mut self, ui: &egui::Ui, scope: &WorkspaceContext) {
        let Some(path) = self.file.clone() else {
            return;
        };
        let scope = scope.clone();
        self.loading = Some(Job::start(ui.ctx(), move || read_status(&path, &scope)));
    }
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        scope: &WorkspaceContext,
        blocked: Option<u64>,
    ) {
        let p = ui::palette(ui);
        if self.stale == 0 {
            self.stale = 300;
            self.blocked = 1;
        }
        if let Some(value) = self.loading.as_ref().and_then(Job::poll) {
            self.loading = None;
            self.status = Some(value);
            self.last = Some(Instant::now());
        }
        if self.file.is_some() {
            if self.loading.is_none()
                && self
                    .last
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(30))
            {
                self.reload(ui, scope);
            }
            ui.ctx().request_repaint_after(Duration::from_secs(1));
        }
        if blocked.is_some_and(|n| n >= self.blocked as u64) {
            ui.colored_label(
                p.danger,
                "Alerta de bloqueios na última coleta · consulte Sessões.",
            );
        }
        match &self.status {
            Some(Err(e)) => {
                ui.colored_label(p.danger, format!("Falha nos indicadores externos · {e}"));
            }
            Some(Ok(s)) => {
                let seconds = now().saturating_sub(s.collected_unix);
                let failed = s.checks.iter().filter(|i| !i.ok).count();
                let color = if failed > 0 {
                    p.danger
                } else if seconds > self.stale {
                    p.warning
                } else {
                    p.muted
                };
                ui.colored_label(
                    color,
                    format!(
                        "{} · há {seconds} s · {failed} falhas{}",
                        s.source,
                        if seconds > self.stale {
                            " · coleta atrasada"
                        } else {
                            ""
                        }
                    ),
                );
            }
            None => {}
        }
        ui.collapsing("Alertas e monitoramento externo",|ui|{
            ui.small("Alertas visuais apenas enquanto este painel estiver ativo. Agendadores no servidor continuam independentes da IDE.");
            ui.horizontal_wrapped(|ui|{
                ui.label("Sessões bloqueadas ≥");
                ui.add(egui::DragValue::new(&mut self.blocked).range(1..=100_000));
                ui.label("Atraso máximo");
                ui.add(egui::DragValue::new(&mut self.stale).range(1..=604_800).suffix(" s"));
                if self.loading.is_some(){ui::busy(ui);}
                else if ui.button("Ler indicadores JSON…").clicked() && let Some(path)=rfd::FileDialog::new().add_filter("JSON",&["json"]).pick_file(){
                    self.file=Some(path);
                    self.status=None;
                    self.reload(ui,scope);
                }
                if self.file.is_some() && ui.button("Desvincular").clicked(){*self=Self::default();}
            });
            if let Some(file)=&self.file{
                ui.small(format!("Fonte local · {} · releitura a cada 30 s",file.display()));
            }
            if let Some(Ok(s))=&self.status{
                egui::ScrollArea::vertical().max_height(98.).show(ui,|ui|{
                    for check in &s.checks{
                        ui.colored_label(if check.ok{p.muted}else{p.danger},format!("{} · {} · {}",check.name,if check.ok{"OK"}else{"Falha"},check.detail));
                    }
                });
            }
        });
    }
}

#[test]
fn telemetry_matches_destination_and_rejects_commands() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let good = r#"{"source":"coletor","host":"a","port":5432,"database":"b","collected_unix":123,"checks":[{"name":"WAL","ok":true,"detail":"1"}]}"#;
    std::fs::write(file.path(), good).unwrap();
    let mut scope = WorkspaceContext {
        host: "a".into(),
        database: "b".into(),
        port: 5432,
        ..Default::default()
    };
    assert!(read_status(file.path(), &scope).is_ok());
    scope.port = 1;
    assert!(read_status(file.path(), &scope).is_err());
    scope.port = 5432;
    std::fs::write(
        file.path(),
        good.replace("\"ok\":true", "\"ok\":true,\"command\":\"x\""),
    )
    .unwrap();
    assert!(read_status(file.path(), &scope).is_err());
}

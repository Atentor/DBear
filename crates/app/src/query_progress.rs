//! Per-execution state only. Never persist SQL, rows or timing data here.
use super::milliseconds;
use database::{FirstPage, PageDelivery, QueryResult, ResultSet};
use std::{
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

pub(crate) struct QueryProgress {
    requested: Instant,
    wait: Duration,
    receiver: Option<Receiver<FirstPage>>,
    preview: Option<ResultSet>,
    provider_page: Option<Duration>,
    first: Option<Duration>,
    first_frame: Option<Duration>,
    finished: Option<Duration>,
    ready: Option<Duration>,
    initial_elapsed: Duration,
}

impl QueryProgress {
    pub(super) fn new(requested: Instant) -> Self {
        Self {
            requested,
            wait: Duration::ZERO,
            receiver: None,
            preview: None,
            provider_page: None,
            first: None,
            first_frame: None,
            finished: None,
            ready: None,
            initial_elapsed: Duration::ZERO,
        }
    }

    pub(super) fn delivery(&mut self, ctx: egui::Context, defer_lobs: bool) -> PageDelivery {
        self.wait = self.requested.elapsed();
        let (delivery, receiver) =
            PageDelivery::new(Box::new(move || ctx.request_repaint()), defer_lobs);
        self.receiver = Some(receiver);
        delivery
    }

    pub(super) fn poll(&mut self) {
        if let Some(receiver) = &self.receiver
            && let Ok(page) = receiver.try_recv()
        {
            self.receiver = None;
            self.first = Some(self.requested.elapsed());
            self.provider_page = Some(self.wait + page.elapsed);
            self.preview = Some(page.set);
        }
    }

    pub(crate) fn preview(&self) -> Option<&ResultSet> {
        self.preview.as_ref()
    }

    pub(super) fn clear_preview(&mut self) {
        self.receiver = None;
        self.preview = None;
    }

    pub(super) fn finish(&mut self, result: &QueryResult) {
        // Both messages can arrive between UI passes. Consume the timestamp
        // even when the definitive result wins the race to the screen.
        self.poll();
        self.clear_preview();
        let elapsed = self.requested.elapsed();
        if !result.sets.is_empty() {
            self.first.get_or_insert(elapsed);
        }
        self.finished = Some(elapsed);
        self.initial_elapsed = result.elapsed;
    }

    pub(super) fn session_ready(&mut self) {
        // The user can queue a new command on this tab before the previous
        // transaction check returns. Never assign its time to the new run.
        if self.finished.is_some() {
            self.ready = Some(self.requested.elapsed());
        }
    }

    pub(crate) fn elapsed(&self) -> Option<Duration> {
        self.first.or(self.finished)
    }

    // A hidden tab can receive results long before its first paint. This
    // measures the grid's egui pass on the CPU, not presentation on the GPU.
    pub(crate) fn grid_drawn(&mut self, ui: &egui::Ui) {
        if self.first_frame.is_none()
            && ui.is_visible()
            && !ui.is_sizing_pass()
            && !ui.ctx().will_discard()
        {
            self.first_frame = Some(self.requested.elapsed());
        }
    }

    pub(crate) fn details(&self, total: Duration) -> String {
        let mut lines = vec![
            "Tempo desde o início da execução".to_owned(),
            format!("Fila e conexão  ·  {}", milliseconds(self.wait)),
        ];
        if let Some(page) = self.provider_page {
            lines.push(format!(
                "Primeira página no driver  ·  {}",
                milliseconds(page)
            ));
        }
        if let Some(first) = self.first {
            lines.push(format!(
                "Primeira página na IDE  ·  {}",
                milliseconds(first)
            ));
        }
        if let Some(frame) = self.first_frame {
            lines.push(format!(
                "Primeiro desenho da grade (CPU)  ·  {}",
                milliseconds(frame)
            ));
        }
        if let Some(finished) = self.finished {
            let label = if self.first.is_some() {
                "Grade com metadados"
            } else {
                "Comando concluído"
            };
            lines.push(format!("{label}  ·  {}", milliseconds(finished)));
            lines.push(match self.ready {
                Some(t) => format!("Sessão livre  ·  {}", milliseconds(t)),
                None => "Verificando a sessão…".to_owned(),
            });
            if total > self.initial_elapsed {
                lines.push(format!(
                    "Tempo adicional dos lotes seguintes  ·  {}",
                    milliseconds(total - self.initial_elapsed)
                ));
            }
        }
        lines.join("\n")
    }
}

//! Synthetic native benchmark. No profiles, workspace files or SQL connections.
#![allow(dead_code)] // The desktop shares modules with this isolated test.
#[path = "../src/backup.rs"]
mod backup;
#[path = "../src/brand.rs"]
mod brand;
#[path = "../src/designer/mod.rs"]
mod designer;
#[path = "../src/desktop.rs"]
mod desktop;
#[path = "../src/diagram.rs"]
mod diagram;
#[path = "../src/home.rs"]
mod home;
#[path = "../src/model.rs"]
mod model;
#[path = "../src/object.rs"]
mod object;
#[path = "../src/provider.rs"]
mod provider;
#[path = "../src/session_monitor.rs"]
mod session_monitor;
#[path = "../src/sessions.rs"]
mod sessions;
#[path = "../src/workspace.rs"]
mod workspace;
use model::{App, Dialog, Output};
use std::time::{Duration, Instant};

struct Bench {
    app: App,
    start: Instant,
    phase: usize,
    samples: Vec<f32>,
    since: Instant,
    repeat: usize,
    first: bool,
}

impl eframe::App for Bench {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        const PHASES: [&str; 4] = ["idle", "tabs", "dialogs", "query_wait"];
        let elapsed = self.since.elapsed();
        if self.repeat == 0 {
            return;
        }
        if std::mem::take(&mut self.first) {
            println!(
                "first_ui_ms={:.2}",
                self.start.elapsed().as_secs_f64() * 1000.
            );
        }
        if elapsed >= Duration::from_secs(if self.phase == 0 { 7 } else { 4 }) {
            let samples = &mut self.samples;
            samples.sort_by(f32::total_cmp);
            println!(
                "{} frames={} p50_cpu_ms={:.3} p95_cpu_ms={:.3}",
                PHASES[self.phase],
                samples.len(),
                samples[samples.len() / 2],
                samples[samples.len() * 95 / 100]
            );
            samples.clear();
            self.since = Instant::now();
            self.phase += 1;
            if self.phase == PHASES.len() {
                self.repeat -= 1;
                if self.repeat == 0 {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    self.phase = 0;
                    return;
                }
                self.phase = 0;
                self.app.tab_mut().unwrap().output = Output::Idle;
            }
            if self.phase == 3 {
                self.app.dialog = None;
                self.app.tab_mut().unwrap().output = Output::Running(Instant::now());
            }
        }
        self.samples
            .push(frame.info().cpu_usage.unwrap_or_default() * 1000.);
        match self.phase {
            1 => {
                self.app.cycle_tabs(false);
                ui.ctx().request_repaint();
            }
            2 => {
                if self.app.active.is_none() {
                    self.app.cycle_tabs(false);
                }
                self.app.dialog = (self.samples.len() % 12 < 6).then_some(Dialog::Shortcuts);
                ui.ctx().request_repaint();
            }
            _ => ui.ctx().request_repaint_after(Duration::from_secs(1)),
        }
        self.app.poll();
        self.app.shell(ui);
    }
}

fn main() -> eframe::Result {
    let start = Instant::now();
    let options = eframe::NativeOptions {
        renderer: std::env::args()
            .nth(1)
            .unwrap_or_else(|| "wgpu".into())
            .parse()
            .expect("wgpu / glow"),
        viewport: egui::ViewportBuilder::default()
            .with_icon(brand::window_icon())
            .with_active(false)
            .with_inner_size([1280., 790.]),
        ..Default::default()
    };
    eframe::run_native(
        "DBear Performance",
        options,
        Box::new(move |cc| {
            let mut settings = settings::Settings::default();
            if std::env::args().nth(3).as_deref() == Some("legacy") {
                settings.performance = settings::Performance::Legacy;
            }
            let mut app = App::new(&cc.egui_ctx, Ok(settings));
            app.settings_writer = None;
            for i in 0..200 {
                app.new_tab(None, format!("select {i} as id;"), None);
            }
            app.activate(None);
            Ok(Box::new(Bench {
                app,
                start,
                phase: 0,
                samples: Vec::new(),
                since: Instant::now(),
                first: true,
                repeat: std::env::args()
                    .nth(2)
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1)
                    .max(1),
            }))
        }),
    )
}

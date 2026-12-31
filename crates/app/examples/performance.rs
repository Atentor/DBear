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
#[path = "../src/invalid_objects.rs"]
mod invalid_objects;
#[path = "../src/model.rs"]
mod model;
#[path = "../src/native.rs"]
mod native;
#[path = "../src/object.rs"]
mod object;
#[cfg(all(windows, target_arch = "x86_64"))]
#[path = "../src/oracle_client.rs"]
mod oracle_client;
#[path = "../src/oracle_object_editor.rs"]
mod oracle_object_editor;
#[path = "../src/provider.rs"]
mod provider;
#[path = "../src/session_monitor.rs"]
mod session_monitor;
#[path = "../src/sessions.rs"]
mod sessions;
#[path = "../src/ui_diagnostics.rs"]
mod ui_diagnostics;
#[path = "../src/workspace.rs"]
mod workspace;
use model::{App, Dialog, Output};
use std::time::{Duration, Instant};

struct Bench {
    app: App,
    start: Instant,
    frame_start: Instant,
    phase: usize,
    samples: Vec<f32>,
    since: Instant,
    repeat: usize,
    first: bool,
}

impl native::Application for Bench {
    fn app(&mut self) -> &mut App {
        &mut self.app
    }

    fn raw_input_hook(&mut self, _: &egui::Context, _: &mut egui::RawInput) {
        self.frame_start = Instant::now();
    }

    fn frame_finished(&mut self) {
        if self.repeat > 0 {
            self.samples
                .push(self.frame_start.elapsed().as_secs_f32() * 1000.);
        }
    }

    fn logic(&mut self, ctx: &egui::Context) {
        const PHASES: [&str; 4] = ["idle", "tabs", "dialogs", "query_wait"];
        // Advance the synthetic workload only once if egui repeats layout.
        if self.repeat == 0 || ctx.current_pass_index() > 0 {
            return;
        }
        if std::mem::take(&mut self.first) {
            println!(
                "first_ui_ms={:.2}",
                self.start.elapsed().as_secs_f64() * 1000.
            );
        }
        if !self.samples.is_empty()
            && self.since.elapsed() >= Duration::from_secs(if self.phase == 0 { 7 } else { 4 })
        {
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
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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
        match self.phase {
            1 => {
                self.app.cycle_tabs(false);
                ctx.request_repaint();
            }
            2 => {
                if self.app.active.is_none() {
                    self.app.cycle_tabs(false);
                }
                self.app.dialog = (self.samples.len() % 12 < 6).then_some(Dialog::GettingStarted);
                ctx.request_repaint();
            }
            _ => ctx.request_repaint_after(Duration::from_secs(1)),
        }
        self.app.poll();
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        if self.repeat > 0 {
            self.app.shell(ui);
        }
    }
}

fn main() -> native::Result {
    let start = Instant::now();
    let repeat = std::env::args()
        .nth(1)
        .map(|arg| arg.parse::<usize>())
        .transpose()?
        .unwrap_or(1)
        .max(1);
    let viewport = egui::ViewportBuilder::default()
        .with_title("DBear Performance")
        .with_icon(brand::window_icon())
        .with_active(false)
        .with_inner_size([1280., 790.]);
    native::run(viewport, move |ctx| {
        let mut app = App::new(ctx, Ok(settings::Settings::default()));
        app.settings_writer = None;
        for i in 0..200 {
            app.new_tab(None, format!("select {i} as id;"), None);
        }
        app.activate(None);
        Bench {
            app,
            start,
            frame_start: start,
            phase: 0,
            samples: Vec::new(),
            since: Instant::now(),
            first: true,
            repeat,
        }
    })
}

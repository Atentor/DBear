//! Opt-in desktop check. Use a disposable PostgreSQL server on loopback.
#[path = "../src/desktop.rs"]
mod desktop;
#[path = "../src/home.rs"]
mod home;
#[path = "../src/model.rs"]
mod model;
#[path = "../src/workspace.rs"]
mod workspace;
use egui::{Context, Event, Key, Modifiers, ViewportCommand};
use model::{App, Dialog, Output};
use std::{env, time::Instant};

struct Smoke {
    app: App,
    tick: u32,
    start: Instant,
    small: bool,
}
fn screenshot(ctx: &Context, file: &str) {
    let folder = if env::var_os("DBADMIN_SMALL").is_some() {
        "target/smoke-small"
    } else {
        "target/smoke"
    };
    std::fs::create_dir_all(folder).unwrap();
    let path = format!("{folder}/{file}.png");
    ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::ScreenshotCallback::new(
        move |im| {
            let pixels: Vec<_> = im.pixels().iter().flat_map(|p| p.to_array()).collect();
            image::save_buffer(
                &path,
                &pixels,
                im.resolution()[0] as u32,
                im.resolution()[1] as u32,
                image::ColorType::Rgba8,
            )
            .unwrap();
            println!("Captured {path}");
        },
    )));
}

impl eframe::App for Smoke {
    fn raw_input_hook(&mut self, _: &Context, raw: &mut egui::RawInput) {
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let press = match self.tick {
            7 => Some((Key::N, ctrl | Modifiers::SHIFT)),
            18 => Some((Key::Enter, Modifiers::NONE)),
            40 | 65 | 100 => Some((Key::Enter, ctrl)),
            76 => Some((Key::Period, ctrl)),
            _ => None,
        };
        if let Some((key, modifiers)) = press {
            for pressed in [true, false] {
                raw.events.push(Event::Key {
                    key,
                    physical_key: None,
                    modifiers,
                    pressed,
                    repeat: false,
                });
            }
        }
    }
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        assert!(self.start.elapsed().as_secs() < 25);
        match self.tick {
            5 => screenshot(&ctx, "start"),
            10 => {
                let Some(Dialog::Login(login)) = &mut self.app.dialog else {
                    panic!("Ctrl Shift N")
                };
                login.form = ui::ConnectionForm::new(
                    database::Profile {
                        port: env::var("PGPORT").unwrap().parse().unwrap(),
                        ..Default::default()
                    },
                    false,
                );
                let form = &mut login.form;
                form.profile.name = "Loja local".into();
                form.profile.host = "127.0.0.1".into();
                form.profile.database = env::var("PGDATABASE").unwrap();
                form.profile.user = env::var("PGUSER").unwrap();
                form.profile.tls = database::TlsMode::Disable;
                form.password = env::var("PGPASSWORD").unwrap();
                form.remember = false;
            }

            16 => screenshot(&ctx, "login"),
            36 => {
                if let Some(Dialog::Login(l)) = &self.app.dialog {
                    panic!("login result {:?}", l.form.status);
                }
                let live = self.app.connections[0].live.as_ref().unwrap();
                assert!(!live.catalog.schemas.is_empty());
                let sql = "SELECT id, nome, cidade, ativo\nFROM (VALUES\n    (1, 'Ana Beatriz', 'São Paulo', true),\n    (2, 'João Nunes', NULL, true)\n) AS clientes(id, nome, cidade, ativo)\nWHERE ativo = true\nORDER BY nome;";
                self.app
                    .new_tab(Some("clientes".into()), sql.into(), self.app.selected);
            }
            51 => {
                match &self.app.tab().unwrap().output {
                    Output::Finished(r) => {
                        assert_eq!(r.sets[0].rows.len(), 2);
                        assert_eq!(r.sets[0].rows[0][2].as_deref(), Some("São Paulo"));
                        assert!(r.sets[0].rows[1][2].is_none());
                    }
                    Output::Error(e) => panic!("{e}"),
                    _ => panic!("Ctrl Enter"),
                }
                screenshot(&ctx, "result");
            }
            55 => {
                self.app.dark = true;
                theme::apply(&ctx, true);
            }
            61 => screenshot(&ctx, "dark"),
            63 => self
                .app
                .new_tab(None, "SELECT pg_sleep(12);".into(), self.app.selected),
            72 => {
                assert!(self.app.tab().unwrap().running());
                screenshot(&ctx, "running");
            }
            94 => {
                assert!(
                    matches!(&self.app.tab().unwrap().output,Output::Error(e) if e.contains("57014"))
                );
                screenshot(&ctx, "cancelled");
            }
            98 => self
                .app
                .new_tab(None, "SELECT 123;".into(), self.app.selected),
            111 => {
                assert!(
                    matches!(&self.app.tab().unwrap().output,Output::Finished(r) if r.sets[0].rows[0][0].as_deref()==Some("123"))
                );
                println!("OK UI native on PostgreSQL, small={}", self.small);
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => {}
        }
        self.app.ui(ui, frame);
        // Poll the real server without assuming a fixed login or query latency.
        let waiting = match self.tick {
            35 => self
                .app
                .connections
                .first()
                .and_then(|c| c.live.as_ref())
                .is_none_or(|live| live.loading),
            50 | 93 | 110 => self.app.tab().is_some_and(|tab| tab.running()),
            _ => false,
        };
        if let Some(Dialog::Login(l)) = &self.app.dialog
            && let Some(Err(error)) = &l.form.status
        {
            panic!("login failed: {error}");
        }
        if !waiting {
            self.tick += 1;
        }
        ctx.request_repaint_after_secs(0.035);
    }
}
fn main() -> eframe::Result {
    assert_eq!(
        env::var("PGHOST").as_deref(),
        Ok("127.0.0.1"),
        "Use PostgreSQL de teste em 127.0.0.1"
    );
    assert_eq!(env::var("PGSSLMODE").as_deref(), Ok("disable"));
    let small = env::var_os("DBADMIN_SMALL").is_some();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_active(false)
            .with_inner_size(if small { [800., 550.] } else { [1260., 790.] }),
        ..Default::default()
    };
    eframe::run_native(
        "Teste RestGO DBAdmin",
        options,
        Box::new(move |cc| {
            let app = App::new(&cc.egui_ctx, Ok(settings::Settings::default()));
            Ok(Box::new(Smoke {
                app,
                tick: 0,
                start: Instant::now(),
                small,
            }))
        }),
    )
}

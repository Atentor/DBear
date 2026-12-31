//! Opt-in desktop check. Use disposable database servers on loopback.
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
#[path = "smoke/oracle.rs"]
mod oracle;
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
#[allow(dead_code)]
#[path = "../src/ui_diagnostics.rs"]
mod ui_diagnostics;
#[path = "../src/workspace.rs"]
mod workspace;
use egui::{Context, Event, Key, Modifiers, ViewportCommand};
use model::{App, Dialog, Output};
use std::{
    env,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Instant,
};

// Isolate the smoke check from the user's settings and clean up the one
// temporary Windows credential even when an assertion fails.
static PROFILE: Mutex<Option<database::Profile>> = Mutex::new(None);

// Fixture cleanup is synchronous so that the next assertion can read the vault.
impl App {
    fn forget_password(&mut self, id: model::Id) -> Result<(), String> {
        let profile = &mut self
            .connections
            .iter_mut()
            .find(|c| c.id == id)
            .unwrap()
            .profile;
        settings::credentials::delete(profile)?;
        profile.credential_id = None;
        Ok(())
    }
}
fn test_app(ctx: &Context) -> App {
    let profiles = PROFILE.lock().unwrap().clone().into_iter().collect();
    let mut app = App::new(
        ctx,
        Ok(settings::Settings {
            dark: false,
            setup_completed: true,
            profiles,
            ..Default::default()
        }),
    );
    app.settings_writer = Some(|settings| {
        *PROFILE.lock().unwrap() = settings.profiles.first().cloned();
        Ok(())
    });
    app.start_setup_if_needed();
    assert!(app.dialog.is_none());
    app
}

// Simulate reopening the workspace while retaining the actual native window.
fn reset_app(app: &mut App, ctx: &Context) {
    let mut next = test_app(ctx);
    next.pointer = app.pointer.clone();
    *app = next;
}

struct Smoke {
    app: App,
    tick: u32,
    start: Instant,
    small: bool,
    check_vault: bool,
    menus: bool,
    tls: database::TlsMode,
    click_next: Option<egui::Pos2>,
}
impl Drop for Smoke {
    fn drop(&mut self) {
        if let Some(profile) = PROFILE.lock().unwrap().take() {
            let _ = settings::credentials::delete(&profile);
        }
    }
}
static PENDING_SCREENSHOTS: AtomicUsize = AtomicUsize::new(0);

fn screenshot(ctx: &Context, file: &str) {
    let folder = if env::var_os("DBADMIN_SMALL").is_some() {
        "target/smoke-small"
    } else if env::var_os("DBADMIN_MAXIMIZED").is_some() {
        "target/smoke-maximized"
    } else {
        "target/smoke"
    };
    std::fs::create_dir_all(folder).unwrap();
    let path = format!("{folder}/{file}.png");
    PENDING_SCREENSHOTS.fetch_add(1, Ordering::Relaxed);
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
            PENDING_SCREENSHOTS.fetch_sub(1, Ordering::Relaxed);
        },
    )));
}

// Find the rightmost matching label so the editor wins over the table grid.
// The default selector moves when the primary-key hint wraps in a narrow pane.
fn editor_label(ctx: &Context, label: &str) -> egui::Pos2 {
    visible_label(ctx, label, |_| true).unwrap_or_else(|| panic!("expected visible label {label}"))
}

fn visible_label(
    ctx: &Context,
    label: &str,
    region: impl Fn(egui::Pos2) -> bool,
) -> Option<egui::Pos2> {
    let layers = ctx.memory(|m| m.layer_ids().collect::<Vec<_>>());
    ctx.graphics(|g| {
        layers
            .into_iter()
            .chain([egui::LayerId::background()])
            .filter_map(|id| g.get(id))
            .flat_map(|layer| layer.all_entries())
            .filter_map(|entry| {
                let egui::Shape::Text(t) = &entry.shape else {
                    return None;
                };
                let pos = t.pos + t.galley.size() * 0.5;
                (t.galley.text().starts_with(label) && entry.clip_rect.contains(pos) && region(pos))
                    .then_some(pos)
            })
            .max_by(|a, b| a.x.total_cmp(&b.x))
    })
}

impl native::Application for Smoke {
    fn app(&mut self) -> &mut App {
        &mut self.app
    }

    fn raw_input_hook(&mut self, ctx: &Context, raw: &mut egui::RawInput) {
        // Keep independent click pairs separated even on a fast renderer.
        raw.time = Some(ctx.input(|i| i.time) + 0.06);
        // Simulate keyboard focus in the inactive smoke-test window.
        if self.tick >= 200 {
            raw.focused = true;
        }
        let click = match self.tick {
            710 | 726 => Some((
                502.,
                if self.small { 398. } else { 528. },
                egui::PointerButton::Primary,
            )),
            614 | 615 => Some((
                478.,
                if self.small { 421. } else { 551. },
                egui::PointerButton::Primary,
            )),
            625 => Some((
                478.,
                if self.small { 467. } else { 597. },
                egui::PointerButton::Primary,
            )),
            629 => Some((
                if self.small { 414. } else { 535. },
                if self.small { 369. } else { 499. },
                egui::PointerButton::Primary,
            )),
            202 => Some((101., 157., egui::PointerButton::Secondary)),
            273 => Some((101., 237., egui::PointerButton::Secondary)),
            316 | 344 | 365 | 381 => Some((140., 237., egui::PointerButton::Primary)),
            525 | 526 => Some((140., 277., egui::PointerButton::Primary)),
            533 | 534 => Some((140., 237., egui::PointerButton::Primary)),
            _ => self
                .click_next
                .take()
                .map(|pos| (pos.x, pos.y, egui::PointerButton::Primary)),
        };
        if self.tick == 234 {
            raw.events.push(Event::PointerMoved(egui::pos2(170., 198.)));
        }
        if let Some((x, y, button)) = click {
            let pos = egui::pos2(x, y);
            raw.events.push(Event::PointerMoved(pos));
            for pressed in [true, false] {
                raw.events.push(Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
        }
        if self.small && matches!(self.tick, 517 | 518 | 1000 | 1001 | 1008 | 1009) {
            // Scroll the compact inspector to DDL, or the column form to its lower fields.
            let pos = if self.tick <= 518 {
                egui::pos2(348., 485.)
            } else {
                egui::pos2(758., 359.)
            };
            raw.events.push(Event::PointerMoved(pos));
            raw.events.extend(
                [
                    (egui::TouchPhase::Start, egui::Vec2::ZERO),
                    (egui::TouchPhase::Move, egui::vec2(0., -12.)),
                ]
                .map(|(phase, delta)| Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    source: egui::MouseWheelSource::Wheel,
                    delta,
                    modifiers: Modifiers::NONE,
                    phase,
                }),
            );
        }
        if self.check_vault && matches!(self.tick, 30 | 115) {
            let dialog = ctx
                .memory(|m| m.area_rect(egui::Id::unique("connect")))
                .unwrap();
            let pos = dialog.left_bottom() + egui::vec2(48., -26.);
            raw.events.push(Event::PointerMoved(pos));
            for pressed in [true, false] {
                raw.events.push(Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
        }
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        let name = match self.tick {
            1204 => "select * from tb",
            1216 => " join tb",
            1224 => " on a.",
            1232 => "ti",
            1240 => " = b.titulo limit 0",
            987 => "teste_id",
            995 => "int8",
            953 => "observacao",
            324 => "cadastro_clientes",
            390 => "dbadmin_menu_renamed",
            804 | 865 => "cadastro_formulario",
            824 => "descricao",
            844 => "idx_cadastro_descricao",
            889 => "banco_formulario",
            _ => "",
        };
        if !name.is_empty() {
            raw.events.push(Event::Text(name.into()));
        }
        if self.tick == 619 {
            raw.events.push(Event::Text("Teclado novo".into()));
        }
        if self.tick == 632 {
            raw.events.push(Event::Paste("Headset\t30".into()));
        }
        let press = match self.tick {
            1212 | 1236 => Some((Key::Tab, Modifiers::NONE)),
            1220 => Some((Key::Enter, Modifiers::NONE)),
            949 => Some((Key::F2, Modifiers::NONE)),
            968 => Some((Key::Delete, Modifiers::NONE)),
            956 | 971 | 1011 | 1025 => Some((Key::S, ctrl)),
            621 => Some((Key::Enter, Modifiers::NONE)),
            999 if !self.small => Some((Key::Enter, Modifiers::NONE)),
            626 => Some((Key::Delete, Modifiers::NONE)),
            637 | 401 | 811 | 833 | 850 | 870 | 895 => Some((Key::S, ctrl)),
            7 => Some((Key::N, ctrl | Modifiers::SHIFT)),
            18 => Some((Key::Enter, Modifiers::NONE)),
            34 | 125 if self.check_vault => Some((Key::Enter, Modifiers::NONE)),
            40 | 65 | 100 | 155 => Some((Key::Enter, ctrl)),
            149 => Some((Key::F5, Modifiers::NONE)),
            152 => Some((Key::N, ctrl)),
            76 => Some((Key::Period, ctrl)),
            265 | 267 | 338 | 360 | 563 => Some((Key::Escape, Modifiers::NONE)),
            319 | 384 => Some((Key::F2, Modifiers::NONE)),
            347 => Some((Key::Delete, Modifiers::NONE)),
            368 => Some((Key::F4, Modifiers::NONE)),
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

    fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        assert!(
            self.start.elapsed().as_secs()
                < if env::var_os("DBADMIN_TEST_TOOLS").is_some() {
                    200
                } else {
                    25
                },
            "Timeout at smoke step {}",
            self.tick
        );
        match self.tick {
            5 => screenshot(&ctx, "start"),
            9 => screenshot(&ctx, "new-connection"),
            12 => {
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
                form.remember = self.check_vault;
                form.remember_password = self.check_vault;
            }

            16 => screenshot(&ctx, "login"),
            25 if self.check_vault => screenshot(&ctx, "hba"),
            27 if self.check_vault => {
                let Some(Dialog::Login(login)) = &mut self.app.dialog else {
                    panic!("HBA rejection expected")
                };
                assert!(
                    matches!(&login.form.status,Some(Err(e)) if e.contains("[28000]") && e.contains("no encryption"))
                );
                assert!(PROFILE.lock().unwrap().is_none());
                login.form.status = None;
                login.form.profile.tls = self.tls;
                if self.tls == database::TlsMode::VerifyFull {
                    login.form.profile.ca_file = env::var("PGSSLROOTCERT").unwrap();
                }
            }
            29 if self.check_vault => screenshot(&ctx, "tls"),
            33 if self.check_vault => {
                let Some(Dialog::Login(login)) = &self.app.dialog else {
                    panic!("Testar closed the connection dialog");
                };
                let Some(Ok(message)) = &login.form.status else {
                    panic!("connection test failed");
                };
                assert!(
                    message.contains(" ms.") && message.contains("Conectar para salvar"),
                    "{message}"
                );
                assert!(PROFILE.lock().unwrap().is_none());
                screenshot(&ctx, "connection-time");
            }
            36 if env::var("DBEAR_TEST_ADMIN").as_deref() == Ok("1") => {
                self.app
                    .open_admin(self.app.selected.expect("connected profile"));
                self.tick = 1400;
            }
            1406 => screenshot(&ctx, "central-dba"),
            1410 => {
                self.app.dark = true;
                theme::apply(&ctx, true);
            }
            1415 => screenshot(&ctx, "central-dba-dark"),
            1420 => self.app.dialog = Some(Dialog::Fleet),
            1425 => screenshot(&ctx, "inventory"),
            1430 => {
                self.app.dialog = None;
                self.app.start_comparison();
            }
            1435 => screenshot(&ctx, "compare"),
            1440 if env::var("DBEAR_TEST_ADMIN_TABLE").as_deref() == Ok("1") => {
                self.app.dialog = None;
                theme::apply(&ctx, false);
                self.app.dark = false;
                if self.small {
                    self.click_next = Some(egui::pos2(350., 88.));
                }
            }
            1456 => screenshot(&ctx, "central-tables"),
            1463 => screenshot(&ctx, "central-maintenance"),
            1478 => screenshot(&ctx, "central-indexes"),
            1490 => {
                let tab = self.app.tab().unwrap();
                let o = tab.object.as_ref().expect("index inspector");
                assert_eq!(o.spec.title, "pedidos_cliente_idx");
                self.app.open_admin(tab.connection.unwrap());
            }
            1494 => {
                screenshot(&ctx, "central-return");
                assert_eq!(
                    self.app.tabs.iter().filter(|t| t.object.is_some()).count(),
                    1
                );
            }
            1504 => {
                let tab = self.app.tab().unwrap();
                assert_eq!(
                    tab.object.as_ref().expect("table inspector").spec.title,
                    "pedidos"
                );
                assert_eq!(
                    self.app.tabs.iter().filter(|t| t.object.is_some()).count(),
                    2
                );
                self.app.open_admin(tab.connection.unwrap());
            }
            1440 | 1508 => {
                println!("OK Central DBA, inventário e captura");
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            // A disposable database with public.tbvideos(id integer, titulo text).
            36 if env::var("DBADMIN_TEST_COMPLETION").as_deref() == Ok("1") => {
                self.app.dark = true;
                theme::apply(&ctx, true);
                self.app.new_tab(None, String::new(), self.app.selected);
                self.tick = 1200;
            }
            1208 => screenshot(&ctx, "completion-table"),
            1228 => screenshot(&ctx, "completion-columns"),
            1244 => {
                assert_eq!(
                    self.app.tab().unwrap().editor.text,
                    "select * from tbvideos a join tbvideos b on a.titulo = b.titulo limit 0"
                );
                self.app.execute(false);
            }
            1248 => {
                let tab = self.app.tab().unwrap();
                match &tab.output {
                    Output::Finished(r) => assert_eq!(r.sets[0].columns.len(), 4),
                    Output::Error(e) => panic!("{e}"),
                    _ => panic!("Expected completed SQL to run"),
                }
                self.app.close_tab(tab.id, true);
                println!("OK native SQL completion, aliases, columns and execution");
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            36 => {
                if let Some(Dialog::Login(l)) = &self.app.dialog {
                    panic!("login result {:?}", l.form.status);
                }
                let live = self.app.connections[0].live.as_ref().unwrap();
                assert!(!live.info.schema.is_empty());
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
            52 if self.app.dialog.is_none() => {
                assert!(
                    self.app.connections[0].utility_password().unwrap()
                        == env::var("PGPASSWORD").unwrap()
                );
                self.app.postgres_bin = env::var_os("DBADMIN_PG_BIN").map(Into::into);
                self.app.object_action(&ctx, 0, explorer::Action::Backup);
                if env::var_os("DBADMIN_TEST_TOOLS").is_some() {
                    screenshot(&ctx, "tools-progress");
                }
            }
            53 => {
                assert!(matches!(&self.app.dialog, Some(Dialog::Backup(d)) if !d.running()));
                screenshot(&ctx, "backup");
            }
            55 => {
                self.app.dialog = None;
                self.app.dark = true;
                theme::apply(&ctx, true);
                if let Some(column) = self.app.connections[0]
                    .live
                    .as_ref()
                    .unwrap()
                    .catalog
                    .schemas
                    .iter()
                    .flat_map(|s| &s.objects)
                    .find(|o| o.kind == database::ObjectKind::Table)
                    .and_then(|o| o.columns.last())
                {
                    let name = column.name.clone();
                    *self.app.filter_mut() = name;
                }
            }
            57 if !self.app.filter().is_empty() => screenshot(&ctx, "tree-search"),
            58 if self.app.dialog.is_none() => {
                self.app.object_action(&ctx, 0, explorer::Action::Restore)
            }
            59 => {
                self.app.filter_mut().clear();
                assert!(matches!(&self.app.dialog, Some(Dialog::Backup(d)) if !d.running()));
                screenshot(&ctx, "restore");
            }
            61 => {
                self.app.dialog = None;
                screenshot(&ctx, "dark");
            }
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
                if env::var("DBADMIN_TEST_VERBOSE").as_deref() == Ok("1") {
                    let catalog = &self.app.connections[0].live.as_ref().unwrap().catalog;
                    let spec =
                        explorer::ObjectSpec::created(catalog, "TABLE", "public", "dbear_verbose")
                            .unwrap();
                    self.app.start_tool(
                        0,
                        "Analisar",
                        "ANALYZE VERBOSE public.dbear_verbose;".into(),
                        Some(spec),
                    );
                    self.tick = 1100;
                } else if env::var("DBADMIN_TEST_DESIGN").as_deref() == Ok("1") {
                    self.tick = 800;
                    let spec = explorer::Design::new("TABLE", Some("public"), None);
                    self.app
                        .object_action(&ctx, 0, explorer::Action::Design(Box::new(spec)));
                } else if env::var("DBADMIN_TEST_FK").as_deref() == Ok("1") {
                    self.tick = 700;
                    self.app.new_tab(
                        Some("Pedidos".into()),
                        "SELECT cliente_id, id, descricao, ativo\nFROM public.pedidos".into(),
                        self.app.selected,
                    );
                    self.app.execute(true);
                } else if self.menus {
                    self.menus = false;
                    self.tick = 600;
                    self.app.new_tab(Some("Produtos".into()),"CREATE TEMP TABLE produtos (id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY, nome text NOT NULL, estoque integer, ativo boolean DEFAULT true, categoria text, atualizado timestamp DEFAULT now());
                    INSERT INTO produtos (nome, estoque, categoria) VALUES ('Teclado', 10, 'Acessórios'), ('Mouse', 4, 'Acessórios'), ('Monitor', 0, NULL), ('Cabo HDMI', 12, 'Cabos');".into(),self.app.selected);
                    self.app.execute(true);
                } else if self.check_vault {
                    reset_app(&mut self.app, &ctx);
                    assert!(self.app.connections[0].profile.credential_id.is_some());
                    self.app.login(Some(0));
                } else {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            1103 => self.app.save_design(true),
            1107 => {
                let tab = self.app.tab().unwrap();
                assert!(tab.design.is_none());
                assert!(
                    tab.maintenance_log
                        .as_ref()
                        .unwrap()
                        .1
                        .contains("dbear_verbose")
                );
                screenshot(&ctx, "verbose");
            }
            1130 => ctx.send_viewport_cmd(ViewportCommand::Close),
            806 => {
                let t = self.app.tab().unwrap();
                assert!(t.dirty() && t.design.is_some() && self.app.dialog.is_none());
                let id = t.id;
                self.app.activate(None);
                self.app.activate(Some(id));
            }
            808 => screenshot(&ctx, "create-table"),
            811 => self.app.activate(None),
            817 => {
                assert!(
                    self.app.active.is_none(),
                    "a operação em segundo plano não pode tomar o foco"
                );
                let t = self.app.tabs.last().unwrap();
                assert_eq!(t.name, "cadastro_formulario");
                assert!(t.design.is_none() && t.object.is_some());
                self.app.activate(Some(t.id));
            }
            879 | 909 | 919 | 929 => self.app.revert_design(),
            820 | 840 | 860 | 885 | 902 | 912 | 922 | 984 => {
                assert!(
                    self.app.dialog.is_none(),
                    "previous form still open at {}",
                    self.tick
                );
                let catalog = &self.app.connections[0].live.as_ref().unwrap().catalog;
                let parent = catalog
                    .schemas
                    .iter()
                    .find(|s| s.name == "public")
                    .unwrap()
                    .objects
                    .iter()
                    .find(|o| o.name == "cadastro_formulario")
                    .expect("new table");
                let kind = match self.tick {
                    820 | 984 => {
                        assert_eq!(self.app.tab().unwrap().name, "cadastro_formulario");
                        assert_eq!(parent.columns.len(), 2);
                        assert!(parent.columns[0].primary_key);
                        "COLUMN"
                    }
                    840 => {
                        assert_eq!(parent.columns[2].name, "descricao");
                        "INDEX"
                    }
                    860 => {
                        assert_eq!(
                            self.app
                                .tab()
                                .unwrap()
                                .object
                                .as_ref()
                                .unwrap()
                                .page_label(),
                            "Índices"
                        );
                        assert!(
                            parent.sections["Índices"]
                                .contains(&"idx_cadastro_descricao".to_string())
                        );
                        "TABLE"
                    }
                    885 => "DATABASE",
                    902 => "FOREIGN KEY",
                    912 => "TRIGGER",
                    _ => "CONSTRAINT",
                };
                let mut spec = explorer::Design::new(
                    kind,
                    (kind != "DATABASE").then_some("public"),
                    (!matches!(kind, "DATABASE" | "TABLE")).then_some(parent),
                );
                if kind == "INDEX" {
                    spec.column = Some(parent.columns[2].clone());
                }
                self.app
                    .object_action(&ctx, 0, explorer::Action::Design(Box::new(spec)));
            }
            823 => screenshot(&ctx, "create-column"),
            847 => screenshot(&ctx, "create-index"),
            877 => {
                assert!(self.app.dialog.is_none());
                assert!(
                    self.app
                        .tab()
                        .is_some_and(|t| t.design.is_some() && t.dirty())
                );
                screenshot(&ctx, "create-error");
            }
            892 => screenshot(&ctx, "create-database"),
            906 => screenshot(&ctx, "create-fk"),
            916 => screenshot(&ctx, "create-trigger"),
            926 => screenshot(&ctx, "create-constraint"),
            932 => {
                assert!(self.app.dialog.is_none());
                assert_eq!(
                    self.app.tabs.iter().filter(|t| t.object.is_some()).count(),
                    1
                );
                assert!(
                    !self
                        .app
                        .history
                        .iter()
                        .any(|entry| entry.sql.contains("cadastro_formulario"))
                );
                println!(
                    "OK designer, catalog update, table tab reuse, error recovery and no SQL editor"
                );
                let spec = self
                    .app
                    .tab()
                    .unwrap()
                    .object
                    .as_ref()
                    .unwrap()
                    .spec
                    .clone();
                self.app.open_object(0, spec, Some("Colunas"));
            }
            937 => screenshot(&ctx, "table-properties"),
            942 => {
                let t = self.app.tab().unwrap();
                assert!(
                    self.app.dialog.is_none()
                        && t.design
                            .as_ref()
                            .is_some_and(|d| d.title() == "Editar coluna")
                );
                assert_eq!(t.name, "cadastro_formulario");
                screenshot(&ctx, "edit-column");
            }
            944 => self.app.revert_design(),
            955 => {
                assert!(
                    self.app
                        .tab()
                        .unwrap()
                        .design
                        .as_ref()
                        .is_some_and(|d| d.title() == "Renomear")
                );
                screenshot(&ctx, "rename-column");
            }
            964 | 983 => {
                let tab = self.app.tab().unwrap();
                assert_eq!(tab.name, "cadastro_formulario");
                let Output::Finished(r) = &tab.output else {
                    panic!("expected section after save")
                };
                if self.tick == 964 {
                    assert_eq!(r.sets[0].rows[2][0].as_deref(), Some("observacao"));
                    assert!(self.app.confirmation.is_some());
                } else {
                    assert_eq!(r.sets[0].rows.len(), 2);
                    assert_eq!(r.sets[0].rows[0][0].as_deref(), Some("id"));
                    assert_eq!(r.sets[0].rows[1][0].as_deref(), Some("nome"));
                    assert!(tab.design.is_none());
                    println!("OK inline edit, F2, confirmed delete and refreshed parent tab");
                }
            }
            997 => screenshot(&ctx, "type-search"),
            1010 => screenshot(&ctx, "invalid-bigint"),
            1023 => screenshot(&ctx, "create-identity"),
            1033 => {
                let tab = self.app.tab().unwrap();
                assert!(tab.design.is_none());
                let Output::Finished(result) = &tab.output else {
                    panic!("expected refreshed columns")
                };
                let column = &result.sets[0].rows[2];
                assert_eq!(column[0].as_deref(), Some("teste_id"));
                assert_eq!(column[1].as_deref(), Some("bigint"));
                assert_eq!(column[2].as_deref(), Some("Não"));
                assert_eq!(column[5].as_deref(), Some("BY DEFAULT"));
                println!(
                    "OK int8 search, rejected empty bigint and saved identity alongside existing PK"
                );
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            973 => {
                assert_eq!(self.app.tab().unwrap().grid.selected_row(), Some(2));
                assert!(
                    self.app
                        .tab()
                        .unwrap()
                        .design
                        .as_ref()
                        .is_some_and(|d| d.title() == "Excluir")
                );
                assert!(!self.app.connections[0].live.as_ref().unwrap().busy());
                screenshot(&ctx, "drop-column");
            }
            706 => {
                let Output::Finished(result) = &self.app.tab().unwrap().output else {
                    panic!("Pedidos")
                };
                let keys = &result.sets[0].column_keys;
                assert_eq!(keys[0].references[0].table, "clientes");
                assert!(keys[1].primary);
                screenshot(&ctx, "grid-keys");
            }
            718 | 734 => {
                let tab = self.app.tab().unwrap();
                assert_eq!(tab.name, "clientes");
                assert_eq!(tab.object.as_ref().unwrap().page_label(), "Colunas");
                assert!(matches!(tab.output, Output::Finished(_)));
                assert_eq!(
                    self.app.tabs.iter().filter(|t| t.object.is_some()).count(),
                    1
                );
                if self.tick == 718 {
                    let source = self
                        .app
                        .tabs
                        .iter()
                        .find(|t| t.name == "Pedidos")
                        .unwrap()
                        .id;
                    self.app.activate(Some(source));
                } else {
                    println!("OK FK header opened and reused the referenced table tab");
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
            604 => {
                self.app.tab_mut().unwrap().editor.text =
                    "SELECT *\nFROM pg_temp.produtos\nORDER BY id;".into();
                self.app.execute(true);
            }
            610 => {
                assert!(
                    matches!(&self.app.tab().unwrap().output,Output::Finished(r) if matches!(r.grid,Some(Ok(_))))
                );
                screenshot(&ctx, "grid");
            }
            618 => screenshot(&ctx, "grid-edit"),
            635 => screenshot(&ctx, "grid-pending"),
            628 => {
                let tab = self.app.tab().unwrap();
                assert!(tab.grid.dirty());
                assert!(
                    matches!(&tab.output,Output::Finished(r) if r.sets[0].rows[0][1].as_deref()==Some("Teclado novo"))
                );
            }
            644 => screenshot(&ctx, "grid-confirm"),
            654 => screenshot(&ctx, "grid-saved"),
            657 => {
                assert!(!self.app.tab().unwrap().grid.dirty());
                self.app.execute(true);
            }
            663 => {
                let tab = self.app.tab().unwrap();
                assert!(
                    matches!(&tab.output,Output::Finished(r) if r.sets[0].rows[0][1].as_deref()==Some("Teclado novo"))
                );
                let Output::Finished(result) = &tab.output else {
                    unreachable!()
                };
                let rows = &result.sets[0].rows;
                assert_eq!(rows.len(), 4);
                assert_eq!(rows[2][1].as_deref(), Some("Cabo HDMI"));
                assert_eq!(rows[3][1].as_deref(), Some("Headset"));
                assert_eq!(rows[3][2].as_deref(), Some("30"));
                assert_eq!(rows[3][3].as_deref(), Some("t"));
                self.app.close_tab(tab.id, true);
                println!(
                    "OK editable SQL results, double click, save confirmation and database read-back"
                );
                self.tick = 200;
            }
            230 => screenshot(&ctx, "database-menu"),
            263 => screenshot(&ctx, "create-menu"),
            301 => screenshot(&ctx, "table-menu"),
            310 => {
                let tab = self.app.tab().unwrap();
                assert!(
                    tab.editor.text.contains("count(*)"),
                    "Contar linhas: {}",
                    tab.name
                );
                assert!(matches!(&tab.output,Output::Finished(r) if r.sets[0].rows.len()==1));
                self.app.close_tab(tab.id, false);
            }
            322 | 387 => {
                let t = self.app.tab().unwrap();
                assert!(
                    self.app.dialog.is_none()
                        && t.design.as_ref().is_some_and(|f| f.title() == "Renomear")
                );
                if self.tick == 387 {
                    assert_eq!(t.name, "000_dbadmin_menu_probe");
                }
            }
            336 => screenshot(&ctx, "rename"),
            353 => {
                let t = self.app.tab().unwrap();
                assert!(
                    self.app.dialog.is_none()
                        && t.design.as_ref().is_some_and(|f| f.title() == "Excluir")
                );
                screenshot(&ctx, "confirm-drop");
            }
            373 => {
                let tab = self.app.tab().unwrap();
                let o = tab
                    .object
                    .as_ref()
                    .expect("F4 should open an object inspector");
                assert_eq!(o.page_label(), "Colunas");
                assert!(matches!(&tab.output,Output::Finished(r) if !r.sets[0].rows.is_empty()));
                screenshot(&ctx, "object-properties");
                self.tick = 497;
            }
            504 | 510 | 516 | 522 | 537 => {
                let tab = self.app.tab().unwrap();
                let o = tab.object.as_ref().unwrap();
                let (page, file) = match self.tick {
                    504 => ("Dados", "object-data"),
                    510 => ("Diagrama", "object-diagram"),
                    516 => ("Colunas", "object-columns"),
                    _ => ("DDL", "object-ddl"),
                };
                assert_eq!(o.page_label(), page);
                assert!(matches!(&tab.output, Output::Finished(result) if !result.sets.is_empty()));
                assert_eq!(
                    self.app.tabs.iter().filter(|t| t.object.is_some()).count(),
                    if self.tick == 537 { 2 } else { 1 }
                );
                if self.tick < 529 {
                    screenshot(&ctx, file);
                }
            }
            539 => {
                let editor = self.app.tab().unwrap();
                let source = self
                    .app
                    .tabs
                    .iter()
                    .find(|t| t.object.as_ref().is_some_and(|o| o.page_label() == "DDL"))
                    .unwrap();
                let Output::Finished(result) = &source.output else {
                    panic!("missing DDL")
                };
                let ddl = result.sets[0].rows[0][0].as_deref().unwrap();
                assert!(ddl.contains("CREATE ") && ddl.ends_with(';'));
                assert_eq!(editor.editor.text, ddl);
                assert!(editor.object.is_none() && !editor.running());
                assert_eq!(editor.connection, source.connection);
                let original = source.id;
                self.app.close_tab(editor.id, true);
                self.app.activate(Some(original));
                println!("OK full DDL opened in SQL editor without execution");
            }
            529 => {
                let tab = self.app.tab().unwrap();
                let o = tab.object.as_ref().unwrap();
                assert_eq!(o.page_label(), "Geral");
                assert!(o.spec.path.contains("Colunas"));
                assert!(matches!(tab.output, Output::Finished(_)));
                screenshot(&ctx, "object-column");
            }
            561 => screenshot(&ctx, "object-menu"),
            567 => {
                let tab = self.app.tab().unwrap();
                assert_eq!(tab.object.as_ref().unwrap().page_label(), "DDL");
                self.app.close_tab(tab.id, false);
                let tab = self.app.tab().unwrap();
                assert_eq!(tab.object.as_ref().unwrap().page_label(), "Geral");
                self.app.close_tab(tab.id, false);
                println!("OK table, column, data, diagram, DDL and tab reuse");
                self.tick = 373;
                assert!(
                    !self
                        .app
                        .history
                        .iter()
                        .any(|entry| entry.sql.starts_with("DROP ")
                            || entry.sql.starts_with("ALTER "))
                );
                println!("OK object menus, count, F2, Delete, cancel and F4");
                let id = self.app.selected.unwrap();
                self.app.object_action(
                    &ctx,
                    id,
                    explorer::Action::Editor {
                        title: "DDL".into(),
                        sql: "BEGIN; CREATE TABLE public.\"000_dbadmin_menu_probe\" (id int);"
                            .into(),
                        ddl: true,
                    },
                );
                self.app.execute(true);
            }
            380 => {
                assert!(matches!(
                    &self.app.tab().unwrap().output,
                    Output::Finished(_)
                ));
                assert!(
                    self.app.connections[0]
                        .live
                        .as_ref()
                        .unwrap()
                        .catalog
                        .schemas[0]
                        .objects
                        .iter()
                        .any(|o| o.name == "000_dbadmin_menu_probe")
                );
            }
            408 => {
                assert!(self.app.dialog.is_none());
                assert!(
                    self.app.connections[0]
                        .live
                        .as_ref()
                        .unwrap()
                        .catalog
                        .schemas[0]
                        .objects
                        .iter()
                        .any(|o| o.name == "dbadmin_menu_renamed")
                );
                assert_eq!(self.app.tab().unwrap().name, "dbadmin_menu_renamed");
                self.app.close_tab(self.app.active.unwrap(), false);
                assert!(self.app.tab().unwrap().sql_tab());
                self.app.tab_mut().unwrap().editor.text = "ROLLBACK;".into();
                self.app.execute(true);
            }
            414 => {
                assert!(
                    !self.app.connections[0]
                        .live
                        .as_ref()
                        .unwrap()
                        .catalog
                        .schemas[0]
                        .objects
                        .iter()
                        .any(|o| o.name == "dbadmin_menu_renamed")
                );
                self.app.close_tab(self.app.active.unwrap(), true);
                println!("OK confirmed rename, automatic refresh and rollback");
                self.tick = 110;
            }
            121 if self.check_vault => {
                let Some(Dialog::Login(login)) = &self.app.dialog else {
                    panic!("Login expected")
                };
                assert!(login.form.remember_password && login.form.using_saved_password());
                assert_eq!(login.form.profile.tls, self.tls);
                assert!(
                    matches!(&login.form.status, Some(Ok(message)) if message.ends_with(" ms."))
                );
                assert_eq!(
                    PROFILE.lock().unwrap().as_ref(),
                    Some(&self.app.connections[0].profile)
                );
                screenshot(&ctx, "saved-login");
            }
            136 if self.check_vault => {
                assert!(self.app.connections[0].live.is_some());
                // A restored draft must stay offline even with a working vault entry.
                let dir = tempfile::tempdir().unwrap();
                let file = settings::WorkspaceFile::at(dir.path().join("workspace.dat"));
                self.app
                    .resume_workspace(model::recovery::Workspace::open(file.clone()));
                self.app.new_tab(None, String::new(), Some(0));
                self.app.tab_mut().unwrap().editor.text = "SELECT 136;".into();
                self.app.flush_workspace().unwrap();
                let size = self.app.layout.size;
                reset_app(&mut self.app, &ctx);
                let saved = model::recovery::Workspace::open(file).unwrap();
                assert_eq!(saved.layout().size, size);
                self.app.resume_workspace(Ok(saved));
                let draft = self.app.tab().unwrap();
                assert_eq!(draft.editor.text, "SELECT 136;");
                assert!(draft.dirty() && draft.connection == Some(0));
                assert!(self.app.connections[0].connecting.is_none() && self.app.dialog.is_none());
                reset_app(&mut self.app, &ctx);
                assert_eq!(self.app.selected, Some(0));
                assert!(self.app.connections[0].connecting.is_none());
            }
            146 if self.check_vault => {
                let c = &self.app.connections[0];
                assert!(c.open && !c.live.as_ref().unwrap().catalog.schemas.is_empty());
                assert!(self.app.dialog.is_none() && self.app.tabs.is_empty());
                screenshot(&ctx, "auto-connect");
            }
            148 if self.check_vault => reset_app(&mut self.app, &ctx),
            151 if self.check_vault => {
                assert!(self.app.connections[0].live.is_some());
                reset_app(&mut self.app, &ctx);
            }
            154 if self.check_vault => {
                assert!(self.app.dialog.is_none());
                assert_eq!(self.app.tab().unwrap().connection, Some(0));
                self.app.connections[0].live = None;
                self.app.tab_mut().unwrap().editor.text = "SELECT 321;".into();
            }
            155 if self.check_vault => {
                assert!(matches!(
                    self.app.tab().unwrap().output,
                    Output::Waiting { .. }
                ));
                self.app.execute(true);
                self.app.new_tab(None, "SELECT 987;".into(), Some(0));
            }
            158 if self.check_vault => {
                assert!(
                    matches!(&self.app.tabs[0].output,Output::Finished(r) if r.sets[0].rows[0][0].as_deref()==Some("321"))
                );
                assert!(matches!(self.app.tab().unwrap().output, Output::Idle));
                assert_eq!(self.app.history.len(), 1);
                self.app.connections[0].live = None;
                self.app.execute(true);
                self.app.cancel();
            }
            161 if self.check_vault => {
                assert!(self.app.dialog.is_none());
                assert_eq!(self.app.history.len(), 1);
                assert!(matches!(self.app.tab().unwrap().output, Output::Idle));
                // End only this disposable client session, after a command was sent.
                self.app.tab_mut().unwrap().editor.text =
                    "SELECT pg_terminate_backend(pg_backend_pid());".into();
                self.app.execute(true);
            }
            164 if self.check_vault => {
                assert!(self.app.connections[0].connecting.is_none());
                assert!(matches!(self.app.tab().unwrap().output, Output::Error(_)));
                assert_eq!(self.app.history.len(), 2);
                self.app.tab_mut().unwrap().editor.text = "SELECT 42;".into();
                self.app.execute(true);
            }
            167 if self.check_vault => {
                assert!(
                    matches!(&self.app.tab().unwrap().output,Output::Finished(r) if r.sets[0].rows[0][0].as_deref()==Some("42"))
                );
                assert_eq!(self.app.history.len(), 3);
                let old = self.app.connections[0].profile.clone();
                self.app.forget_password(0).unwrap();
                assert!(settings::credentials::load(&old).is_err());
                self.app.persist();
                assert!(
                    PROFILE
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .credential_id
                        .is_none()
                );
                let profile = &mut self.app.connections[0].profile;
                profile.credential_id =
                    Some(settings::credentials::save(profile, "invalid-smoke-password").unwrap());
                self.app.persist();
                reset_app(&mut self.app, &ctx);
                self.app.new_tab(None, "SELECT 77;".into(), Some(0));
                self.app.execute(true);
            }
            170 if self.check_vault => {
                assert!(matches!(&self.app.dialog, Some(Dialog::Login(l))
                    if matches!(&l.form.status, Some(Err(e)) if e.contains("28P01"))));
                assert!(self.app.history.is_empty());
                assert!(matches!(self.app.tab().unwrap().output, Output::Error(_)));
                self.app.forget_password(0).unwrap();
                self.app.persist();
                println!(
                    "OK HBA, saved TLS login, explorer, F5, new tab, offline query, cancellation, session loss, failed login and vault removal"
                );
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => {}
        }
        // Scripted coordinates are relative to the workspace content.
        self.app.workspace_ui(ui);
        match self.tick {
            53 | 59 => {
                let restore = self.tick == 59;
                for label in [
                    if restore {
                        "Arquivo de origem"
                    } else {
                        "Arquivo de destino"
                    },
                    "Escopo da operação",
                    "Utilitários PostgreSQL",
                    if restore {
                        "Opções de restauração"
                    } else {
                        "Conteúdo do backup"
                    },
                    "Cancelar",
                    if restore {
                        "Revisar restauração"
                    } else {
                        "Revisar backup"
                    },
                ] {
                    editor_label(&ctx, label);
                }
                if restore {
                    editor_label(&ctx, "Excluir antes de recriar os objetos do backup");
                }
            }
            1445 => {
                self.click_next = Some(editor_label(&ctx, "Tabelas e estatísticas"));
            }
            1451 => self.click_next = Some(editor_label(&ctx, "pedidos")),
            1459 => self.click_next = Some(editor_label(&ctx, "Manutenção")),
            1467 => {
                self.click_next = Some(editor_label(
                    &ctx,
                    if self.small {
                        "Vínculos"
                    } else {
                        "Relacionados"
                    },
                ))
            }
            1471 => self.click_next = Some(editor_label(&ctx, "Índices")),
            1480 => self.click_next = Some(editor_label(&ctx, "pedidos_cliente")),
            1497 | 1498 => {
                // Double-click the table name in that same index row.
                let index =
                    visible_label(&ctx, "pedidos_cliente", |p| p.y > 190.).expect("index row");
                self.click_next = Some(
                    visible_label(&ctx, "pedidos", |p| {
                        p.x > index.x + 32. && (p.y - index.y).abs() < 4.
                    })
                    .expect("linked table name"),
                );
            }
            1494 => {
                editor_label(&ctx, "pedidos_cliente");
                editor_label(&ctx, "Igual (Aa)");
            }
            1484 => {
                self.click_next = Some(editor_label(
                    &ctx,
                    if self.small { "Abrir" } else { "Abrir objeto" },
                ))
            }
            141 if self.check_vault => self.click_next = Some(editor_label(&ctx, "Loja local")),
            302 => self.click_next = Some(editor_label(&ctx, "Contar linhas")),
            500 | 506 | 512 | 539 => {
                let icon = match self.tick {
                    500 => theme::Icon::Table2,
                    506 => theme::Icon::Network,
                    512 => theme::Icon::ListTree,
                    _ => theme::Icon::Ellipsis,
                };
                let row = editor_label(&ctx, "Abrir script").y;
                self.click_next = Some(
                    visible_label(&ctx, &char::from(icon).to_string(), |p| {
                        (row - p.y).abs() < 3.
                    })
                    .expect("visible object inspector tab"),
                );
            }
            518 if self.small => {
                self.click_next =
                    visible_label(&ctx, &char::from(theme::Icon::FileCode).to_string(), |p| {
                        p.y > 170.
                    })
            }
            518 if !self.small => self.click_next = Some(editor_label(&ctx, "DDL")),
            537 => self.click_next = Some(editor_label(&ctx, "Abrir script")),
            647 => self.click_next = Some(editor_label(&ctx, "Salvar")),
            825 => self.click_next = Some(editor_label(&ctx, "Prévia SQL")),
            828 => {
                editor_label(&ctx, "ALTER TABLE");
                screenshot(&ctx, "create-column-sql");
            }
            831 => self.click_next = Some(editor_label(&ctx, "Formulário")),
            937 | 938 => self.click_next = Some(editor_label(&ctx, "nome")),
            946 => self.click_next = Some(editor_label(&ctx, "descricao")),
            965 => self.click_next = Some(editor_label(&ctx, "observacao")),
            974 => self.click_next = Some(editor_label(&ctx, "Excluir")),
            991 => self.click_next = Some(editor_label(&ctx, "text")),
            993 => screenshot(&ctx, "type-picker"),
            997 if self.small => self.click_next = Some(editor_label(&ctx, "bigint  ·  int8")),
            // Try to add a second PK. The checkbox should stay disabled.
            1000 if !self.small => self.click_next = Some(editor_label(&ctx, "Chave primária")),
            1004 => self.click_next = Some(editor_label(&ctx, "Sem padrão")),
            1006 | 1014 => self.click_next = Some(editor_label(&ctx, "Valor fixo")),
            1010 => {
                editor_label(&ctx, "Informe um inteiro para bigint");
            }
            1011 => {
                // Ctrl+S must be blocked locally before PostgreSQL receives a command.
                assert!(self.app.tab().unwrap().design.is_some());
                assert!(!self.app.connections[0].live.as_ref().unwrap().busy());
            }
            1018 => self.click_next = Some(editor_label(&ctx, "Identidade · se omitido")),
            _ => {}
        }
        // Poll the real server without assuming a fixed login or query latency.
        let waiting = match self.tick {
            1403 => visible_label(&ctx, "Ativas", |_| true).is_none(),
            1449 => visible_label(&ctx, "pedidos", |p| p.x > 335.).is_none(),
            1476 => visible_label(&ctx, "pedidos_cliente", |p| p.x > 335.).is_none(),
            1489 | 1503 => self
                .app
                .tab()
                .is_none_or(|t| t.object.is_none() || t.running()),
            1408 | 1417 | 1427 | 1437 | 1457 | 1465 | 1479 | 1495 => {
                PENDING_SCREENSHOTS.load(Ordering::Relaxed) != 0
            }
            518 if self.small => self.click_next.is_none(),
            52 | 58 if env::var_os("DBADMIN_TEST_TOOLS").is_some() => {
                matches!(&self.app.dialog, Some(Dialog::Backup(d)) if d.preparing_tools())
            }
            1246 => {
                self.app.tab().unwrap().running()
                    || PENDING_SCREENSHOTS.load(Ordering::Relaxed) != 0
            }
            538 => self
                .app
                .tab()
                .and_then(|tab| tab.object.as_ref())
                .is_some_and(|obj| {
                    self.app.connections[0]
                        .live
                        .as_ref()
                        .is_some_and(|live| live.reading_object_script(&obj.spec))
                }),
            816 => self.app.tabs.last().is_some_and(|t| t.running()),
            936 | 963 | 982 => self.app.tab().is_some_and(|t| t.running()),
            819 | 839 | 859 | 876 | 901 | 1032 | 1102 | 1105 => {
                self.app.connections[0].live.as_ref().unwrap().busy()
                    || self.app.tab().is_some_and(|t| t.running())
            }
            23 | 31 | 116 if self.check_vault => {
                matches!(&self.app.dialog,Some(Dialog::Login(l)) if l.form.status.is_none())
            }
            35 | 135 | 145 | 150 | 153 | 160 => self
                .app
                .connections
                .first()
                .and_then(|c| c.live.as_ref())
                .is_none_or(|live| live.loading),
            157 => self.app.tabs[0].running(),
            908 | 918 | 928 => self.app.tab().is_some_and(|t| t.running()),
            379 | 407 | 413 => self.app.connections[0].live.as_ref().unwrap().busy(),
            163 => self.app.connections[0].live.is_some(),
            50 | 93 | 110 | 166 | 169 | 309 | 372 | 503 | 509 | 515 | 521 | 528 | 536 | 603
            | 609 | 653 | 662 | 705 | 717 | 733 => self.app.tab().is_some_and(|tab| tab.running()),
            _ => false,
        };
        if let Some(Dialog::Login(l)) = &self.app.dialog
            && let Some(Err(error)) = &l.form.status
            && !(self.check_vault && self.tick < 27 && error.contains("[28000]"))
            && !(self.check_vault && self.tick >= 167 && error.contains("[28P01]"))
        {
            panic!("login failed: {error}");
        }
        if !waiting {
            self.tick += 1;
        }
        ctx.request_repaint_after_secs(0.035);
    }
}
fn main() -> native::Result {
    if env::var("DBEAR_TEST_ORACLE").as_deref() == Ok("1")
        || env::var_os("DBEAR_TEST_OCI").is_some()
    {
        return oracle::run();
    }
    assert_eq!(
        env::var("PGHOST").as_deref(),
        Ok("127.0.0.1"),
        "Use PostgreSQL de teste em 127.0.0.1"
    );
    let check_vault = cfg!(windows) && env::var("DBADMIN_TEST_VAULT").as_deref() == Ok("1");
    let tls = match (check_vault, env::var("PGSSLMODE").as_deref()) {
        (true, Ok("verify-full")) => database::TlsMode::VerifyFull,
        (true, Ok("require")) => database::TlsMode::Require,
        (false, Ok("disable")) => database::TlsMode::Disable,
        _ => panic!("Use require or verify-full for the vault test, disable otherwise"),
    };
    let small = env::var_os("DBADMIN_SMALL").is_some();
    let viewport = egui::ViewportBuilder::default()
        .with_title("Teste DBear")
        .with_icon(brand::window_icon())
        .with_active(false)
        .with_maximized(!small && env::var_os("DBADMIN_MAXIMIZED").is_some())
        .with_inner_size(if small { [800., 550.] } else { [1260., 790.] });
    native::run(viewport, move |ctx| Smoke {
        app: test_app(ctx),
        tick: 0,
        start: Instant::now(),
        small,
        menus: env::var("DBADMIN_TEST_MENUS").as_deref() == Ok("1"),
        check_vault,
        tls,
        click_next: None,
    })
}

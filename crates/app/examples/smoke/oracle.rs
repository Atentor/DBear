use super::*;
use database::{Engine, Profile, TlsMode};

fn approve_ddl(app: &mut App) {
    let Some(Dialog::ConfirmWrite {
        tab,
        connection,
        sql,
        script,
        warning,
        ..
    }) = app.dialog.take()
    else {
        panic!("DDL Oracle deve pedir confirmação");
    };
    assert!(warning.contains("Oracle"));
    app.execute_checked(script, Some((tab, connection, &sql)));
}

struct OracleSmoke {
    app: App,
    tick: u32,
    start: Instant,
    name: String,
    check_vault: bool,
    client_dir: Option<String>,
    sid: bool,
}

impl Drop for OracleSmoke {
    fn drop(&mut self) {
        if let Some(profile) = PROFILE.lock().unwrap().take() {
            let _ = settings::credentials::delete(&profile);
        }
    }
}

impl native::Application for OracleSmoke {
    fn app(&mut self) -> &mut App {
        &mut self.app
    }

    fn raw_input_hook(&mut self, ctx: &Context, raw: &mut egui::RawInput) {
        raw.focused = true;
        // A prefilled profile puts keyboard focus on the password near the bottom.
        // Scroll to the driver options so the small viewport exercises both ends.
        if (4..=6).contains(&self.tick) {
            raw.events
                .push(Event::PointerMoved(ctx.content_rect().center()));
            raw.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                source: egui::MouseWheelSource::Unknown,
                delta: egui::vec2(0., 1000.),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
            });
        }
        if self.tick == 9 {
            for pressed in [true, false] {
                raw.events.push(Event::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                });
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let app = &mut self.app;
        let legacy = self.client_dir.is_some();
        let prefix = if legacy { "oracle-oci" } else { "oracle" };
        let capture = |name: &str| screenshot(&ctx, &format!("{prefix}-{name}"));
        let check_profile = |profile: &Profile| {
            assert_eq!(profile.engine, Engine::Oracle);
            assert_eq!(profile.oracle_legacy, legacy);
            assert_eq!(profile.oracle_sid, self.sid);
            assert_eq!(
                profile.oracle_client_dir,
                self.client_dir.as_deref().unwrap_or_default()
            );
        };
        app.workspace_ui(ui);
        ctx.request_repaint_after_secs(0.04);
        assert!(
            self.start.elapsed().as_secs() < 120,
            "smoke tick {}",
            self.tick
        );
        if let Some(Dialog::Login(l)) = &app.dialog
            && let Some(Err(e)) = &l.form.status
        {
            panic!("Oracle login failed: {e}");
        }
        if let Some(Output::Error(e)) = app.tab().map(|t| &t.output) {
            panic!("Oracle smoke failed: {e}");
        }
        let busy = app.tab().is_some_and(|t| t.running())
            || app
                .connections
                .iter()
                .any(|c| c.live.as_ref().is_some_and(|l| l.busy() || l.loading));
        if self.tick >= 11 && (app.connections.is_empty() || busy) {
            return;
        }
        match self.tick {
            2 => {
                app.login(None);
                let Some(Dialog::Login(l)) = &mut app.dialog else {
                    unreachable!()
                };
                l.form = ui::ConnectionForm::new(
                    Profile {
                        name: "Oracle local".into(),
                        engine: Engine::Oracle,
                        host: "127.0.0.1".into(),
                        port: env::var("ORACLE_PORT").unwrap().parse().unwrap(),
                        user: env::var("ORACLE_USER").unwrap(),
                        database: env::var("ORACLE_SERVICE").unwrap(),
                        oracle_legacy: legacy,
                        oracle_sid: self.sid,
                        oracle_client_dir: self.client_dir.clone().unwrap_or_default(),
                        tls: TlsMode::Disable,
                        ..Profile::default()
                    },
                    false,
                );
                l.form.password = env::var("ORACLE_PASSWORD").unwrap();
                l.form.remember = self.check_vault;
                l.form.remember_password = self.check_vault;
            }
            7 => {
                editor_label(&ctx, if legacy { "Legado (OCI)" } else { "Nativo" });
                editor_label(&ctx, if self.sid { "SID" } else { "Service Name" });
                if legacy {
                    editor_label(&ctx, "Conectar por TCP sem TCPS");
                }
                editor_label(&ctx, "Testar");
                editor_label(&ctx, "Conectar");
                capture("profile");
            }
            12 => {
                check_profile(&app.connections[0].profile);
                let live = app.connections[0].live.as_ref().unwrap();
                assert_eq!(live.catalog.oracle_legacy, legacy);
                assert!(
                    !live.catalog.default_schema.is_empty(),
                    "Catalog failed: {:?}",
                    app.notice
                );
                println!(
                    "OK Oracle login and catalog in {:.2?}",
                    self.start.elapsed()
                );
                let name = &self.name;
                app.new_tab(None, format!("CREATE TABLE {name} (id NUMBER PRIMARY KEY, produto VARCHAR2(80), valor NUMBER(10,2));\nINSERT INTO {name} VALUES (1,'Caderno',35.90);\nINSERT INTO {name} VALUES (2,'Caneta',4.70);\nCOMMIT;"),Some(0));
                app.tab_mut().unwrap().refresh_after_success = true;
                app.execute(true);
                approve_ddl(app);
            }
            15 => {
                // The catalog now loads groups on viewport demand. Show the
                // tables branch before navigating to the newly created object.
                let conn = &mut app.connections[0];
                conn.open = true;
                let live = conn.live.as_ref().unwrap();
                let root = egui::Id::unique("server");
                let db = root.with(("db", live.info.database.as_str()));
                let schema = egui::Id::unique(("schema", live.catalog.default_schema.as_str()));
                let path = [
                    root,
                    root.with("dbs"),
                    db,
                    db.with("schemas"),
                    schema,
                    schema.with(database::ObjectKind::Table),
                ];
                conn.tree.restore_expansion(
                    path.windows(2)
                        .map(|p| (p[1].value(), p[0].value()))
                        .collect(),
                );
                app.new_tab(Some("Produtos".into()),format!("BEGIN\n    DBMS_OUTPUT.PUT_LINE('Catálogo de produtos');\nEND;\n/\n\nSELECT id, produto, valor\nFROM {}\nORDER BY id;",self.name),Some(0));
                app.execute(true);
            }
            18 => {
                let Output::Finished(result) = &app.tab().unwrap().output else {
                    panic!()
                };
                assert!(result.notices.contains("Catálogo de produtos"));
                assert_eq!(result.sets[0].rows.len(), 2);
                capture("sql");
            }
            19 if !legacy => {
                app.new_tab(
                    Some("LOBs".into()),
                    format!(
                        "SELECT id, TO_CLOB(produto) AS descricao FROM {} ORDER BY id",
                        self.name
                    ),
                    Some(0),
                );
                app.tab_mut().unwrap().defer_lobs = true;
                app.execute(false);
            }
            20 if !legacy => {
                let tab = app.tab_mut().unwrap();
                assert!(matches!(&tab.output, Output::Finished(r) if r.pending_lobs.is_some()));
                capture("lobs");
                tab.fetch = Some(crate::model::Fetch::Lobs);
            }
            21 | 27 | 33 => {
                if self.tick == 21 && !legacy {
                    assert!(matches!(&app.tab().unwrap().output, Output::Finished(r)
                        if r.pending_lobs.is_none() && r.sets[0].rows[1][1].as_deref() == Some("Caneta")));
                }
                let catalog = &app.connections[0].live.as_ref().unwrap().catalog;
                if !catalog.loaded(&database::CatalogScope::Group(
                    catalog.default_schema.clone(),
                    database::ObjectKind::Table,
                )) {
                    return;
                }
                let object = catalog
                    .schemas
                    .iter()
                    .find(|s| s.name == catalog.default_schema)
                    .unwrap()
                    .objects
                    .iter()
                    .find(|o| o.name == self.name)
                    .unwrap();
                let spec = explorer::ObjectSpec::relation(catalog, object.oid).unwrap();
                app.open_object(
                    0,
                    spec,
                    Some(match self.tick {
                        21 => "Dados",
                        27 => "DDL",
                        _ => "Diagrama",
                    }),
                );
            }
            24 => {
                let Output::Finished(result) = &app.tab().unwrap().output else {
                    panic!()
                };
                assert_eq!(result.sets[0].rows.len(), 2);
                assert!(matches!(result.grid, Some(Ok(_))), "{:?}", result.grid);
                capture("data");
            }
            30 => {
                let Output::Finished(result) = &app.tab().unwrap().output else {
                    panic!()
                };
                assert!(
                    result.sets[0].rows[0][0]
                        .as_deref()
                        .unwrap()
                        .contains("CREATE TABLE")
                );
                capture("ddl");
            }
            36 => capture("diagram"),
            38 => app.open_backup(0, false),
            42 | 46 => {
                assert!(matches!(&app.dialog, Some(Dialog::DataPump(d)) if !d.running()));
                for label in [
                    "Arquivo no servidor",
                    "Diretório Oracle",
                    "Arquivo (.dmp)",
                    "Escopo da operação",
                    "Tabelas específicas",
                    "Revisar",
                    "Cancelar",
                ] {
                    editor_label(&ctx, label);
                }
                if self.tick == 46 {
                    editor_label(&ctx, "Remapear schema ou tablespace");
                    capture("pump-restore");
                } else {
                    capture("pump");
                }
            }
            43 => {
                app.dialog = None;
                app.open_backup(0, true);
            }
            49 => {
                app.dialog = None;
                app.new_tab(None, format!("DROP TABLE {} PURGE", self.name), Some(0));
                app.execute(true);
                approve_ddl(app);
            }
            52 if PENDING_SCREENSHOTS.load(Ordering::Relaxed) > 0 => return,
            52 if self.check_vault => {
                reset_app(app, &ctx);
                let profile = &app.connections[0].profile;
                check_profile(profile);
                assert!(profile.credential_id.is_some());
                settings::credentials::check(profile).unwrap();
                let mut other = profile.clone();
                other.engine = Engine::PostgreSql;
                assert!(settings::credentials::load(&other).is_err());
                other = profile.clone();
                other.oracle_sid = !other.oracle_sid;
                assert!(settings::credentials::load(&other).is_err());
                other = profile.clone();
                other.oracle_legacy = !other.oracle_legacy;
                assert!(settings::credentials::load(&other).is_err());
                if legacy {
                    other = profile.clone();
                    other.oracle_client_dir.clear();
                    assert!(settings::credentials::load(&other).is_err());
                }
                app.new_tab(None, "SELECT 321 FROM dual".into(), Some(0));
                app.execute(true);
            }
            52 => ctx.send_viewport_cmd(ViewportCommand::Close),
            // Closing now checks transactions asynchronously. While it waits,
            // only a vault run has submitted the SELECT from step 52.
            54 if self.check_vault => {
                let Output::Finished(result) = &app.tab().unwrap().output else {
                    panic!("Oracle automatic reconnect did not complete");
                };
                assert_eq!(result.sets[0].rows[0][0].as_deref(), Some("321"));
                let old = app.connections[0].profile.clone();
                app.forget_password(0).unwrap();
                assert!(settings::credentials::check(&old).is_err());
                println!("OK Oracle vault, provider isolation, automatic reconnection and removal");
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            _ => {}
        }
        self.tick += 1;
    }
}

pub(super) fn run() -> native::Result {
    assert_eq!(
        env::var("ORACLE_HOST").as_deref(),
        Ok("127.0.0.1"),
        "Use Oracle descartável em loopback"
    );
    let small = env::var_os("DBADMIN_SMALL").is_some();
    let client_dir = env::var_os("DBEAR_TEST_OCI").map(|dir| {
        assert!(
            std::path::Path::new(&dir).is_absolute(),
            "DBEAR_TEST_OCI deve conter o caminho absoluto do Instant Client"
        );
        dir.into_string().expect("Caminho UTF-8 do Instant Client")
    });
    let viewport = egui::ViewportBuilder::default()
        .with_title("DBear · Oracle")
        .with_active(false)
        .with_inner_size(if small { [800., 550.] } else { [1260., 790.] });
    native::run(viewport, move |ctx| OracleSmoke {
        app: test_app(ctx),
        tick: 0,
        start: Instant::now(),
        check_vault: cfg!(windows) && env::var("DBADMIN_TEST_VAULT").as_deref() == Ok("1"),
        client_dir,
        sid: env::var("ORACLE_SID").as_deref() == Ok("1"),
        name: format!("PRODUTOS_{}", std::process::id()),
    })
}

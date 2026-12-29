use super::*;
use crate::model::{ChooseAction, Dialog, Output};
use database::{Catalog, Engine, QueryResult};
use settings::Settings;
use std::fs;

fn profiles() -> Vec<Profile> {
    vec![
        Profile {
            name: "Vendas".into(),
            database: "prod".into(),
            ..Default::default()
        },
        Profile {
            name: "Compras".into(),
            engine: Engine::Oracle,
            database: "XE".into(),
            oracle_sid: true,
            ..Default::default()
        },
    ]
}

fn launch(file: &WorkspaceFile, profiles: Vec<Profile>) -> App {
    let settings = Settings {
        profiles,
        ..Default::default()
    };
    let mut app = App::new(&egui::Context::default(), Ok(settings));
    app.resume_workspace(Workspace::open(file.clone()));
    app
}

fn frame(app: &mut App) {
    let ctx = app.ctx.clone();
    ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Default::default(),
                egui::vec2(1280., 820.),
            )),
            ..Default::default()
        },
        |ui| app.shell(ui),
    )
    .drop_without_applying_deltas();
}

#[test]
fn restart_preserves_layout_order_dirty_buffers_selection_and_targets_without_login() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, profiles());
    assert!(app.tabs.is_empty() && app.notice.is_none());
    let script = dir.path().join("produção.sql");
    fs::write(&script, "SELECT 1;").unwrap();
    app.new_tab(Some("produção.sql".into()), "SELECT 1;".into(), Some(0));
    let tab = app.tab_mut().unwrap();
    tab.path = Some(script.clone());
    tab.editor.text = "SELECT 'edição';".into();
    tab.editor.restore_selection([14, 8]);
    tab.collapsed = true;
    tab.messages = true;
    tab.refresh_after_success = true;
    let active = tab.id;
    app.new_tab(None, "SELECT 2 FROM dual".into(), Some(1));
    app.push_tab("Sessões · Compras".into(), String::new(), Some(1), None)
        .sessions = Some(Box::default());
    app.push_tab(
        "Objetos inválidos · Compras".into(),
        String::new(),
        Some(1),
        None,
    )
    .invalid_objects = Some(Box::default());
    app.focus_tab(Some(active));
    app.selected = Some(0);
    *app.filter_mut() = "vendas".into();
    app.selected = Some(1);
    app.sidebar = false;
    *app.filter_mut() = "pedidos".into();
    app.layout.explorer_width = 371.;
    app.layout.results_height = Some(293.);
    app.layout.update_window(&egui::ViewportInfo {
        maximized: Some(false),
        inner_rect: Some(egui::Rect::from_min_size(
            Default::default(),
            egui::vec2(1024., 700.),
        )),
        ..Default::default()
    });
    app.connections[1]
        .tree
        .restore_expansion(HashMap::from([(12, 99)]));
    app.connections[0].profile.credential_id = Some("vault-reference".into());
    app.flush_workspace().unwrap();
    let encoded = String::from_utf8(file.read().unwrap().unwrap()).unwrap();
    assert!(!encoded.contains("vault-reference") && !encoded.contains("credential_id"));
    let mut reordered: Vec<_> = app.connections.iter().map(|c| c.profile.clone()).collect();
    reordered[0].credential_id = Some("new-reference".into());
    reordered.reverse();
    drop(app);
    let mut again = launch(&file, reordered);
    assert_eq!(again.layout.size, [1024., 700.]);
    assert!(!again.layout.maximized);
    assert_eq!(again.filter(), "pedidos");
    assert_eq!(again.connections[1].filter, "vendas");
    assert!(!again.sidebar);
    assert_eq!(again.selected, Some(0));
    assert_eq!(
        again.connections[0].tree.expansion(),
        &HashMap::from([(12, 99)])
    );
    assert_eq!(again.tabs.len(), 4);
    assert_eq!(again.active, Some(again.tabs[0].id));
    assert_eq!(again.tabs[1].connection, Some(0));
    assert_eq!(
        again
            .connection(again.tabs[1].connection)
            .unwrap()
            .profile
            .accent,
        Some(1)
    );
    assert!(!again.tabs[1].dirty());
    assert!(again.tabs[2].sessions.is_some());
    assert_eq!(again.tabs[2].connection, Some(0));
    assert!(again.tabs[3].invalid_objects.is_some() && !again.tabs[3].sql_tab());
    assert_eq!(again.tabs[3].connection, Some(0));
    frame(&mut again);
    let tab = again.tab().unwrap();
    assert_eq!(tab.name, "produção.sql");
    assert_eq!(tab.connection, Some(1));
    assert_eq!(
        again.connection(tab.connection).unwrap().profile.accent,
        Some(0)
    );
    assert_eq!(tab.path.as_ref(), Some(&script));
    assert_eq!(tab.editor.text, "SELECT 'edição';");
    assert_eq!(tab.editor.selection_indices(), [14, 8]);
    assert!(tab.dirty() && tab.collapsed && tab.messages && tab.refresh_after_success);
    assert!(again.dialog.is_none() && again.notice.is_none());
    assert!(
        again
            .connections
            .iter()
            .all(|c| c.connecting.is_none() && c.live.is_none())
    );
    assert_eq!(fs::read_to_string(&script).unwrap(), "SELECT 1;");
    again.save_file(false);
    crate::model::script_file::tests::wait(&mut again);
    assert!(!again.tab().unwrap().dirty());
    assert_eq!(fs::read_to_string(&script).unwrap(), "SELECT 'edição';");
    again.sidebar = true;
    again.tab_mut().unwrap().collapsed = false;
    frame(&mut again);
    assert_eq!(again.layout.explorer_width, 371.);
    assert_eq!(again.layout.results_height, Some(293.));
    again.new_tab(None, String::new(), Some(0));
    assert_eq!(again.tab().unwrap().name, "Consulta 2");
}

#[test]
fn reopening_a_file_keeps_the_draft_without_overwriting_external_edits() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let path = dir.path().join("consulta.sql");
    let mut app = launch(&file, vec![]);
    app.new_tab(None, "base".into(), None);
    app.tab_mut().unwrap().path = Some(path.clone());
    app.tab_mut().unwrap().editor.text = "rascunho".into();
    app.flush_workspace().unwrap();
    fs::write(&path, "nova versão").unwrap();
    drop(app);
    let mut again = launch(&file, vec![]);
    again.save_file(false);
    crate::model::script_file::tests::wait(&mut again);
    assert_eq!(fs::read_to_string(&path).unwrap(), "nova versão");
    assert!(again.notice.as_deref().unwrap().contains("Salvar como"));
    drop(again);
    fs::remove_file(&path).unwrap();
    let mut again = launch(&file, vec![]);
    again.save_file(false);
    crate::model::script_file::tests::wait(&mut again);
    assert!(!path.exists());
    assert_eq!(again.tab().unwrap().editor.text, "rascunho");
    assert!(again.tab().unwrap().dirty());
}

#[test]
fn temporary_and_replaced_profiles_never_retarget_tabs_or_replay_pending_work() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, profiles());
    app.connections[0].saved = false;
    app.new_tab(None, "rascunho".into(), Some(0));
    app.tab_mut().unwrap().output = Output::Waiting {
        sql: "DELETE PENDENTE".into(),
        script: true,
    };
    app.history.push(crate::model::HistoryEntry::new(
        Some(0),
        1,
        "historico local".into(),
    ));
    app.push_tab("Sessões · Compras".into(), String::new(), Some(1), None)
        .sessions = Some(Box::default());
    app.new_tab(None, "texto".into(), Some(1));
    app.tab_mut().unwrap().output = Output::Finished(QueryResult {
        notices: "resposta confidencial".into(),
        ..Default::default()
    });
    app.flush_workspace().unwrap();
    let encoded = String::from_utf8(file.read().unwrap().unwrap()).unwrap();
    for excluded in [
        "Vendas",
        "DELETE PENDENTE",
        "historico local",
        "resposta confidencial",
    ] {
        assert!(!encoded.contains(excluded));
    }
    let mut changed = profiles();
    changed[1].oracle_sid = false;
    drop(app);
    let mut again = launch(&file, changed);
    again.poll();
    assert_eq!(again.tabs.len(), 2);
    assert_eq!(again.tab().unwrap().editor.text, "texto");
    assert!(
        again
            .tabs
            .iter()
            .all(|t| t.connection.is_none() && matches!(t.output, Output::Idle))
    );
    assert!(again.history.is_empty() && again.dialog.is_none());
    assert!(again.notice.take().unwrap().contains("Perfil"));
    again.use_profile(0, ChooseAction::Tab);
    assert!(again.tab().unwrap().connection.is_none());
    again.execute(false);
    assert!(again.notice.unwrap().contains("perfil de origem"));
}

#[test]
fn oracle_object_draft_recovers_its_identity_and_loses_the_binding_with_its_profile() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, profiles());
    let object = dbear_oracle::invalid::Object {
        owner: "FINANCEIRO".into(),
        name: "CALCULAR".into(),
        kind: "FUNCTION".into(),
        id: 8123,
    };
    let context = database::OracleContext {
        schema: "FINANCEIRO".into(),
        roles: vec!["RELATORIOS".into()],
        container: Some("XEPDB1".into()),
    };
    let original =
        "CREATE OR REPLACE FUNCTION \"FINANCEIRO\".CALCULAR RETURN NUMBER IS BEGIN RETURN 1; END;";
    let draft = original.replace("RETURN 1", "RETURN 2");
    app.new_tab(Some("Editar função".into()), original.into(), Some(1));
    let tab = app.tab_mut().unwrap();
    tab.oracle_editor = Some(Box::new(OracleObjectEditor::new(
        object.clone(),
        Some(context.clone()),
    )));
    tab.editor.text.clone_from(&draft);
    tab.editor.restore_selection([5, 7]);
    app.flush_workspace().unwrap();
    drop(app);

    let mut reordered = profiles();
    reordered.reverse();
    let mut again = launch(&file, reordered.clone());
    again.poll();
    let tab = again.tab().unwrap();
    let editor = tab.oracle_editor.as_ref().unwrap();
    assert_eq!(editor.object, object);
    assert_eq!(editor.context.as_ref(), Some(&context));
    assert_eq!(tab.connection, Some(0));
    assert_eq!(tab.original.as_str(), original);
    assert_eq!(tab.editor.text, draft);
    assert_eq!(tab.editor.selection_indices(), [5, 7]);
    assert!(tab.dirty() && !tab.running());
    assert!(again.dialog.is_none() && again.connections[0].connecting.is_none());
    drop(again);

    reordered[0].user = "OUTRO".into();
    let detached = launch(&file, reordered);
    let tab = detached.tab().unwrap();
    assert!(tab.sql_tab() && tab.oracle_editor.is_none() && tab.connection.is_none());
    assert_eq!(tab.editor.text, draft);
    assert_eq!(tab.original.as_str(), original);
    assert!(tab.dirty() && !tab.running());
}

#[test]
fn object_tabs_survive_two_offline_launches_and_disappear_with_their_profile() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, profiles());
    let Some(explorer::Action::Inspect { spec, .. }) =
        explorer::Target::Schema("public").open(&Catalog::default())
    else {
        panic!()
    };
    app.open_object(0, spec, None);
    app.dialog = None;
    let expected = app.tab().unwrap().object.as_ref().unwrap().bookmark();
    app.flush_workspace().unwrap();
    drop(app);
    for _ in 0..2 {
        let mut again = launch(&file, profiles());
        frame(&mut again);
        assert_eq!(
            again.tab().unwrap().object.as_ref().unwrap().bookmark(),
            expected
        );
        assert!(again.dialog.is_none() && !again.tab().unwrap().running());
        again.filter_mut().push('x');
        again.flush_workspace().unwrap();
    }
    let missing = launch(&file, vec![profiles().remove(1)]);
    assert!(missing.tabs.is_empty() && missing.active.is_none());
}

#[test]
fn closing_a_tab_discards_it_and_home_is_a_real_selection() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, vec![]);
    app.new_tab(None, String::new(), None);
    app.tab_mut().unwrap().editor.text = "alterado".into();
    app.activate(None);
    app.flush_workspace().unwrap();
    drop(app);
    let mut again = launch(&file, vec![]);
    assert!(again.active.is_none());
    let id = again.tabs[0].id;
    again.close_tab(id, false);
    assert!(matches!(again.dialog, Some(Dialog::Discard(_))));
    again.close_tab(id, true);
    again.flush_workspace().unwrap();
    drop(again);
    assert!(launch(&file, vec![]).tabs.is_empty());
}

#[test]
fn autosave_reuses_unmodified_sql_without_aliasing_a_new_edit() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, vec![]);
    app.new_tab(None, "select 1;\n".repeat(10_000), None);
    app.flush_workspace().unwrap();
    let saved = &app.recovery.as_ref().unwrap().saved.as_ref().unwrap().tabs[0].content;
    let Content::Sql { text, .. } = saved else {
        panic!()
    };
    let base = Arc::clone(&text.0);
    assert!(Arc::ptr_eq(&base, &app.tab().unwrap().original));
    app.tab_mut().unwrap().editor.restore_selection([3, 2]);
    let moved = Snapshot::capture(&app);
    let Content::Sql { text, .. } = &moved.tabs[0].content else {
        panic!()
    };
    assert!(Arc::ptr_eq(&base, &text.0));
    app.tab_mut().unwrap().editor.text.push_str("-- mudança");
    let edited = Snapshot::capture(&app);
    let Content::Sql {
        text,
        original: Some(original),
        ..
    } = &edited.tabs[0].content
    else {
        panic!()
    };
    assert!(Arc::ptr_eq(&base, &original.0));
    assert!(!Arc::ptr_eq(&base, &text.0));
    assert!(text.0.ends_with("-- mudança"));
    app.flush_workspace().unwrap();
    drop(app);
    let restored = launch(&file, vec![]);
    let saved = &restored
        .recovery
        .as_ref()
        .unwrap()
        .saved
        .as_ref()
        .unwrap()
        .tabs[0]
        .content;
    let Content::Sql {
        original: Some(original),
        ..
    } = saved
    else {
        panic!()
    };
    let tab = restored.tab().unwrap();
    assert!(Arc::ptr_eq(&original.0, &tab.original));
    assert_eq!(tab.original.as_str(), base.as_str());
    assert!(tab.dirty() && tab.editor.text.ends_with("-- mudança"));
}

#[test]
fn a_due_snapshot_yields_to_input_but_has_a_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, vec![]);
    app.new_tab(None, "select 1".into(), None);
    app.recovery.as_mut().unwrap().next_check = Instant::now();
    app.autosave_workspace(true);
    let workspace = app.recovery.as_mut().unwrap();
    assert!(workspace.scheduled && workspace.pending.is_none());
    assert!(workspace.quiet_after.unwrap() <= workspace.next_check + MAX_DEFERRAL);
    workspace.next_check = Instant::now() - MAX_DEFERRAL;
    app.autosave_workspace(true);
    let workspace = app.recovery.as_ref().unwrap();
    assert!(workspace.pending.is_some());
    assert!(workspace.quiet_after.is_none());
}

#[test]
fn autosave_finishes_without_rearming_and_coalesces_edits_during_a_write() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, vec![]);
    let tick = |app: &mut App| {
        app.recovery.as_mut().unwrap().next_check = Instant::now();
        app.autosave_workspace(false);
    };
    app.new_tab(None, "first".into(), None);
    tick(&mut app);
    assert!(!app.recovery.as_ref().unwrap().scheduled);
    assert!(app.recovery.as_ref().unwrap().pending.is_some());
    app.tab_mut().unwrap().editor.text = "second".into();
    app.schedule_workspace();
    app.tab_mut().unwrap().editor.text = "last".into();
    app.schedule_workspace();
    let deadline = Instant::now() + Duration::from_secs(10);
    while app.recovery.as_ref().unwrap().pending.is_some() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
        tick(&mut app);
    }
    assert!(!app.recovery.as_ref().unwrap().scheduled);
    drop(app);
    assert_eq!(launch(&file, vec![]).tab().unwrap().editor.text, "last");
}

#[test]
fn autosave_does_not_rewrite_unchanged_state_and_exit_waits_for_older_writes() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, vec![]);
    let tick = |app: &mut App| {
        app.schedule_workspace();
        app.recovery.as_mut().unwrap().next_check = Instant::now();
        app.autosave_workspace(false);
    };
    app.new_tab(None, "primeiro".into(), None);
    tick(&mut app);
    let recovery = app.recovery.as_mut().unwrap();
    assert!(recovery.pending.is_some());
    recovery.finish().unwrap();
    assert!(
        String::from_utf8(file.read().unwrap().unwrap())
            .unwrap()
            .contains("primeiro")
    );
    tick(&mut app);
    assert!(app.recovery.as_ref().unwrap().pending.is_none());
    assert!(!app.recovery.as_ref().unwrap().scheduled);
    app.tab_mut().unwrap().editor.text = "parcial".into();
    tick(&mut app);
    app.tab_mut().unwrap().editor.text = "última tecla".into();
    eframe::App::on_exit(&mut app, None);
    drop(app);
    assert_eq!(
        launch(&file, vec![]).tab().unwrap().editor.text,
        "última tecla"
    );
}

#[test]
fn concurrent_process_drafts_survive_abrupt_exit() {
    const CHILD: &str = "DBEAR_RECOVERY_TEST_CHILD";
    if let Some(dir) = std::env::var_os(CHILD) {
        let file = WorkspaceFile::at(PathBuf::from(dir).join("workspace.dat"));
        let mut app = launch(&file, profiles());
        assert!(app.tabs.is_empty());
        app.new_tab(None, String::new(), Some(1));
        app.tab_mut().unwrap().editor.text = "janela dois".into();
        app.flush_workspace().unwrap();
        std::process::exit(0); // Do not run destructors.
    }
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut app = launch(&file, profiles());
    app.new_tab(None, String::new(), Some(0));
    app.tab_mut().unwrap().editor.text = "janela um".into();
    app.flush_workspace().unwrap();
    let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    assert!(
        cmd.env(CHILD, dir.path())
            .arg("concurrent_process_drafts_survive_abrupt_exit")
            .status()
            .unwrap()
            .success()
    );
    app.tab_mut().unwrap().editor.text.push('!');
    app.flush_workspace().unwrap();
    drop(app);
    for _ in 0..2 {
        let app = launch(&file, profiles());
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.tabs[0].editor.text, "janela um!");
        assert_eq!(app.tabs[1].editor.text, "janela dois");
        assert_eq!(app.tabs[1].connection, Some(1));
        assert!(app.tabs.iter().all(|t| t.dirty() && !t.running()));
        assert!(app.tabs.iter().all(|t| t.dirty_indicator(false)));
    }
}

#[test]
fn unreadable_or_incompatible_workspace_does_not_erase_existing_data() {
    let dir = tempfile::tempdir().unwrap();
    let file = WorkspaceFile::at(dir.path().join("workspace.dat"));
    let mut future = Snapshot::capture(&launch(&file, profiles()));
    future.version = VERSION + 1;
    for bytes in [serde_json::to_vec(&future).unwrap(), b"{broken".to_vec()] {
        file.write(&bytes).unwrap();
        let mut app = launch(&file, profiles());
        assert!(app.notice.is_some() && app.tabs.is_empty());
        assert_eq!(app.connections.len(), 2);
        app.new_tab(None, String::new(), Some(0));
        app.tab_mut().unwrap().editor.text = "draft".into();
        assert!(app.flush_workspace().is_err());
        assert_eq!(file.read().unwrap().unwrap(), bytes);
    }
}

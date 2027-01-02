use super::*;
use crate::model::{App, Dialog};
use database::{Catalog, DatabaseSession, Engine, QueryResult};
use settings::Settings;
use std::{cell::RefCell, collections::VecDeque, rc::Rc};

#[derive(Clone, Default)]
struct Fake {
    sent: Rc<RefCell<VecDeque<Command>>>,
    replies: Rc<RefCell<VecDeque<Event>>>,
}

impl DatabaseSession for Fake {
    fn send(&self, cmd: Command) -> Result<(), String> {
        self.sent.borrow_mut().push_back(cmd);
        Ok(())
    }
    fn send_with_autocommit(&self, cmd: Command, _: bool) -> Result<(), String> {
        self.send(cmd)
    }
    fn try_recv(&self) -> Option<Event> {
        self.replies.borrow_mut().pop_front()
    }
    fn cancel(&self) {}
}
impl Fake {
    fn push(&self, event: Event) {
        self.replies.borrow_mut().push_back(event);
    }
    fn command(&self) -> Option<Command> {
        self.sent.borrow_mut().pop_front()
    }
}
fn ready() -> (App, Fake) {
    let mut app = App::new(
        &egui::Context::default(),
        Ok(Settings {
            profiles: vec![Profile::default(), Profile::default()],
            ..Default::default()
        }),
    );
    app.sidebar = false;
    app.connections[0].connecting = Some(Session::with_catalog(Catalog::default()));
    app.poll();
    let fake = Fake::default();
    let live = app.connections[0].live.as_mut().unwrap();
    live.session = Session::fixture(Engine::PostgreSql, fake.clone());
    live.session_password = Some(Zeroizing::new("only in RAM".to_string()));
    app.new_tab(None, "SELECT 42".into(), Some(0));
    (app, fake)
}

#[test]
fn sql_server_kerberos_resume_uses_the_same_mode_without_a_password() {
    let (mut app, _) = ready();
    let c = &mut app.connections[0];
    c.profile.engine = Engine::SqlServer;
    c.profile.sql_server_auth = database::SqlServerAuth::Kerberos;
    c.profile.host = "sql.dbear.test".into();
    c.profile.port = 1433;
    assert!(c.utility_password().unwrap().is_empty());
    c.reconnect = Some(Box::new(Lost {
        profile: c.profile.clone(),
        password: None,
        refresh_catalog: false,
    }));
    assert_eq!(
        c.can_resume(),
        cfg!(any(target_os = "linux", target_os = "macos"))
    );
    for mode in [
        database::SqlServerAuth::Login,
        database::SqlServerAuth::Windows,
        database::SqlServerAuth::Entra,
    ] {
        c.profile.sql_server_auth = mode;
        assert!(!c.can_resume());
    }
}

#[test]
fn idle_disconnect_retains_only_this_login_until_explicit_disconnect() {
    let (mut app, fake) = ready();
    fake.push(Event::Disconnected("10054".into()));
    for _ in 0..4 {
        app.poll();
    }
    let c = &mut app.connections[0];
    assert!(c.live.is_none() && c.connecting.is_none());
    assert!(c.can_resume() && c.profile.credential_id.is_none());
    let profile = c.profile.clone();
    c.profile.host.push('a');
    assert!(!c.can_resume());
    c.profile = profile.clone();
    c.profile.ca_file.push('x');
    assert!(!c.can_resume());
    c.profile = profile;
    c.disconnect(&mut app.tabs);
    assert!(!c.can_resume() && c.reconnect.is_none());
    assert!(!app.connect(0));
    assert!(matches!(&app.dialog, Some(Dialog::Login(login)) if login.form.password.is_empty()));
}

#[test]
fn no_keepalive_and_one_probe_before_the_requested_sql_on_its_original_tab() {
    let (mut app, fake) = ready();
    let tab_id = app.active.unwrap();
    app.connections[0]
        .live
        .as_mut()
        .unwrap()
        .health
        .last_response = Instant::now() - Duration::from_secs(600);
    app.poll();
    assert!(fake.command().is_none());
    app.execute(false);
    assert!(matches!(fake.command(), Some(Command::Ping)));
    assert!(app.history.is_empty());
    app.new_tab(None, "SELECT 99".into(), Some(1));
    app.poll();
    assert!(fake.command().is_none());
    fake.push(Event::Pong);
    app.poll();
    assert!(matches!(fake.command(),Some(Command::Interactive{sql,..}) if sql=="SELECT 42"));
    assert_eq!(
        app.connections[0].live.as_ref().unwrap().running,
        Some(tab_id)
    );
    assert_eq!(app.tab().unwrap().connection, Some(1));
    assert_eq!(app.history.len(), 1);
    fake.push(Event::Finished(QueryResult::default()));
    app.poll();
    assert!(matches!(fake.command(), Some(Command::CheckTransaction)));
    fake.push(Event::TransactionOpen(false));
    app.poll();
    assert!(fake.command().is_none());
}

#[test]
fn failed_probe_cannot_release_waiting_sql_on_the_old_session() {
    let (mut app, fake) = ready();
    let live = app.connections[0].live.as_mut().unwrap();
    live.health.last_response = Instant::now() - IDLE;
    live.session_password = None;
    app.execute(false);
    assert!(matches!(fake.command(), Some(Command::Ping)));
    fake.push(Event::Error("probe failed".into()));
    app.poll();
    assert!(app.connections[0].live.is_none() && app.connections[0].connecting.is_none());
    assert!(app.history.is_empty() && fake.command().is_none());
    assert!(matches!(app.tab().unwrap().output, Output::Error(_)));
}

#[test]
fn cancelling_during_probe_drops_the_request_even_when_the_probe_times_out() {
    let (mut app, fake) = ready();
    app.connections[0]
        .live
        .as_mut()
        .unwrap()
        .health
        .last_response = Instant::now() - IDLE;
    app.execute(false);
    assert!(matches!(fake.command(), Some(Command::Ping)));
    app.cancel();
    app.connections[0].live.as_mut().unwrap().health.probe = Some(Instant::now() - PROBE_LIMIT);
    app.poll();
    assert!(app.history.is_empty() && fake.command().is_none());
    assert!(app.connections[0].live.is_none() && app.connections[0].connecting.is_none());
    assert!(matches!(app.tab().unwrap().output, Output::Idle));
}

#[test]
fn even_a_select_is_never_replayed_after_the_worker_accepted_it() {
    let (mut app, fake) = ready();
    app.execute(false);
    assert!(matches!(fake.command(), Some(Command::Interactive { .. })));
    fake.push(Event::Disconnected("10054".into()));
    app.poll();
    assert!(matches!(&app.tab().unwrap().output,Output::Error(e) if e.contains("reenviar")));
    assert!(app.connections[0].connecting.is_none());
    assert_eq!(app.history.len(), 1);
    assert!(fake.command().is_none());
}

#[test]
fn a_second_loss_stops_the_waiting_request_and_releases_its_state() {
    let (mut app, fake) = ready();
    let tab = app.tab_mut().unwrap();
    tab.retrying = true;
    tab.output = Output::Waiting {
        sql: "SELECT 42".into(),
        script: false,
    };
    fake.push(Event::Disconnected("interrupted".into()));
    app.poll();
    assert!(matches!(app.tab().unwrap().output, Output::Error(_)));
    assert!(app.connections[0].connecting.is_none());
    assert!(app.history.is_empty() && fake.command().is_none());
}

#[test]
fn explicit_catalog_refresh_can_cross_one_disconnect_but_cannot_loop() {
    let (mut app, fake) = ready();
    let conn = &mut app.connections[0];
    let live = conn.live.as_mut().unwrap();
    live.editor_used = true;
    let workspace = live.info.context.workspace().clone();
    app.refresh(0);
    assert!(matches!(fake.command(), Some(Command::LoadCatalog)));

    // Supply the replacement worker directly so the test never opens a socket.
    let next = Fake::default();
    let mut session = Session::fixture(Engine::PostgreSql, next.clone());
    session.manual_password = Some(Zeroizing::new("fixture".to_string()));
    app.connections[0].connecting = Some(session);
    fake.push(Event::Disconnected("10054".into()));
    app.poll();
    assert!(
        app.connections[0]
            .reconnect
            .as_ref()
            .unwrap()
            .refresh_catalog
    );
    next.push(Event::Connected(database::ServerInfo {
        version: String::new(),
        oracle_context: None,
        context: workspace.into(),
        connect_elapsed: Duration::ZERO,
    }));
    app.poll();
    assert!(matches!(next.command(), Some(Command::LoadCatalog)));
    next.push(Event::Disconnected("10054".into()));
    app.poll();
    assert!(app.connections[0].live.is_none() && app.connections[0].connecting.is_none());
    assert!(next.command().is_none() && app.history.is_empty());
}

#[test]
fn reopened_workspace_must_still_match_and_must_not_reuse_the_session() {
    let (mut app, fake) = ready();
    let before = app.connections[0]
        .live
        .as_ref()
        .unwrap()
        .info
        .context
        .clone();
    fake.push(Event::Disconnected("10054".into()));
    app.poll();
    let mut other = before.workspace().clone();
    other.schema = "other".into();
    let info = database::ServerInfo {
        version: String::new(),
        oracle_context: None,
        context: other.into(),
        connect_elapsed: Duration::ZERO,
    };
    let replacement = Fake::default();

    replacement.push(Event::Connected(info));
    app.connections[0].connecting = Some(Session::fixture(Engine::PostgreSql, replacement.clone()));
    app.execute(false);
    app.poll();
    assert!(app.connections[0].live.is_none());
    assert!(!app.connections[0].can_resume());
    assert!(replacement.command().is_none() && app.history.is_empty());
    assert!(matches!(app.tab().unwrap().output, Output::Error(_)));
}

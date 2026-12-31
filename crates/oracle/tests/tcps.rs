//! The disposable Oracle Free fixture and the existing 10G account are separate.
use database::{CatalogScope, Command, Engine, Event, Profile, TlsMode};
use dbear_oracle::Session;
use std::{
    env, thread,
    time::{Duration, Instant},
};
use zeroize::Zeroizing;

fn receive(session: &Session) -> Event {
    let deadline = Instant::now() + Duration::from_secs(22);
    loop {
        if let Some(event) = session.try_recv() {
            return event;
        }
        assert!(Instant::now() < deadline, "Oracle TCPS response timed out");
        thread::sleep(Duration::from_millis(20));
    }
}

fn login(profile: &Profile, password: &str) -> (Session, u32) {
    assert!(
        env::var_os("RSO_DEBUG_PACKETS").is_none(),
        "Disable packet logging before testing login"
    );
    let session = Session::connect(profile.clone(), password.to_owned(), || {});
    match receive(&session) {
        Event::Connected(server) => {
            let verifier = session
                .password_verifier_type()
                .expect("Missing password verifier");
            check_tcps(&session);
            println!(
                "Oracle {} over TCPS, allow_10g={}, verifier=0x{verifier:x}",
                server.version, profile.oracle_allow_10g
            );
            (session, verifier)
        }
        event => panic!("Native TCPS login failed: {event:?}"),
    }
}

fn check_tcps(session: &Session) {
    session
        .send(Command::Execute(
            "SELECT UPPER(SYS_CONTEXT('USERENV','NETWORK_PROTOCOL')), 1 FROM sys.dual".into(),
        ))
        .unwrap();
    let result = receive(session);
    let Event::Finished(ref query) = result else {
        panic!("TCPS query failed: {result:?}")
    };
    assert_eq!(query.sets[0].rows[0][0].as_deref(), Some("TCPS"));
    assert_eq!(query.sets[0].rows[0][1].as_deref(), Some("1"));
}

fn login_and_reconnect(profile: &Profile, password: &str, expected: Option<u32>) -> u32 {
    let (session, verifier) = login(profile, password);
    match expected {
        Some(code) => assert_eq!(verifier, code, "Expected 0x{code:x}, got 0x{verifier:x}"),
        None => assert!(
            matches!(verifier, 0xb152 | 0x1b25 | 0x4815),
            "Expected an 11G or 12C verifier, got 0x{verifier:x}"
        ),
    }
    session
        .send(Command::Execute(
            "SAVEPOINT dbear_tcps; ROLLBACK TO dbear_tcps; COMMIT;".into(),
        ))
        .unwrap();
    match receive(&session) {
        Event::Finished(_) => {}
        event => panic!("Transaction control failed: {event:?}"),
    }
    drop(session);

    let (session, next_verifier) = login(profile, password);
    assert_eq!(next_verifier, verifier, "Verifier changed on reconnect");
    session
        .send(Command::LoadMetadata(CatalogScope::Roots))
        .unwrap();
    match receive(&session) {
        Event::Catalog(catalog) => {
            assert_eq!(catalog.engine, Engine::Oracle);
            assert!(!catalog.oracle_legacy);
            assert!(!catalog.schemas.is_empty());
        }
        event => panic!("Failed to load the catalog: {event:?}"),
    }
    verifier
}

#[test]
#[ignore = "Requires the disposable TCPS listener from scripts/test-oracle-tcps.ps1"]
fn verifies_ca_and_server_name_and_uses_tcps() {
    let password = Zeroizing::new(env::var("DBEAR_TCPS_PASSWORD").unwrap());
    let mut profile = Profile {
        engine: Engine::Oracle,
        host: "127.0.0.1".into(),
        port: env::var("DBEAR_TCPS_PORT").unwrap().parse().unwrap(),
        database: "FREEPDB1".into(),
        user: "DBEAR_TLS".into(),
        tls: TlsMode::VerifyFull,
        ca_file: env::var("DBEAR_TCPS_CA").unwrap(),
        ..Profile::default()
    };
    assert!(!profile.oracle_allow_10g);
    let modern = login_and_reconnect(&profile, &password, None);
    let wallet = tempfile::tempdir().unwrap();
    std::fs::copy(&profile.ca_file, wallet.path().join("ewallet.pem")).unwrap();
    let wallet_profile = Profile {
        ca_file: String::new(),
        oracle_wallet_dir: wallet.path().display().to_string(),
        ..profile.clone()
    };
    login_and_reconnect(&wallet_profile, &password, Some(modern));
    profile.oracle_allow_10g = true;
    // This intentional bad password is restricted to the disposable fixture.
    let rejected = Session::connect(profile.clone(), "invalid".into(), || {});
    match receive(&rejected) {
        Event::Disconnected(message) => assert!(message.contains("ORA-01017"), "{message}"),
        event => panic!("Expected an invalid-credentials error over TCPS: {event:?}"),
    }
    assert_eq!(rejected.password_verifier_type(), None);
    login_and_reconnect(&profile, &password, Some(modern));

    // The certificate is signed by a disposable CA, with only an IPv4 SAN.
    for oracle_allow_10g in [false, true] {
        for (host, ca_file) in [
            ("127.0.0.1", String::new()),
            ("localhost", profile.ca_file.clone()),
        ] {
            let invalid = Profile {
                host: host.into(),
                ca_file,
                oracle_allow_10g,
                ..profile.clone()
            };
            let session = Session::connect(invalid, password.to_string(), || {});
            match receive(&session) {
                Event::Disconnected(message) => {
                    assert!(
                        message.to_lowercase().contains("certificate"),
                        "Unexpected error: {message}"
                    );
                    assert_eq!(session.password_verifier_type(), None);
                }
                event => panic!("An invalid certificate must fail at login: {event:?}"),
            }
        }
    }
}

#[test]
#[ignore = "Requires an existing TCPS test account that negotiates 0x939"]
fn oracle_10g_over_verified_tcps() {
    let profile = Profile {
        engine: Engine::Oracle,
        host: env::var("DBEAR_ORACLE_10G_HOST").unwrap(),
        port: env::var("DBEAR_ORACLE_10G_PORT").unwrap().parse().unwrap(),
        database: env::var("DBEAR_ORACLE_10G_SERVICE").unwrap(),
        user: env::var("DBEAR_ORACLE_10G_USER").unwrap(),
        tls: TlsMode::VerifyFull,
        ca_file: env::var_os("DBEAR_ORACLE_10G_CA")
            .map(|ca| ca.into_string().unwrap())
            .unwrap_or_default(),
        oracle_allow_10g: true,
        ..Profile::default()
    };
    let password = Zeroizing::new(
        env::var("DBEAR_ORACLE_10G_PASSWORD")
            .ok()
            .filter(|password| !password.is_empty())
            .expect("Missing test password"),
    );
    login_and_reconnect(&profile, &password, Some(0x939));
}

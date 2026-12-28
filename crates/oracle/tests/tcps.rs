//! Driven by scripts/test-oracle-tcps.ps1 with an isolated CA and Oracle Free.
use database::{Command, Engine, Event, Profile, TlsMode};
use dbear_oracle::Session;
use std::{
    env, thread,
    time::{Duration, Instant},
};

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

#[test]
#[ignore = "Requires the disposable TCPS listener from scripts/test-oracle-tcps.ps1"]
fn verifies_ca_and_server_name_and_uses_tcps() {
    let connect = |host: &str, ca_file: String| {
        let profile = Profile {
            engine: Engine::Oracle,
            host: host.into(),
            port: env::var("DBEAR_TCPS_PORT").unwrap().parse().unwrap(),
            database: "FREEPDB1".into(),
            user: "DBEAR_TLS".into(),
            tls: TlsMode::VerifyFull,
            ca_file,
            ..Profile::default()
        };
        Session::connect(profile, env::var("DBEAR_TCPS_PASSWORD").unwrap(), || {})
    };
    let ca = env::var("DBEAR_TCPS_CA").unwrap();
    let session = connect("127.0.0.1", ca.clone());
    match receive(&session) {
        Event::Connected(_) => {}
        event => panic!("Trusted CA failed: {event:?}"),
    }
    session
        .send(Command::Execute(
            "SELECT UPPER(SYS_CONTEXT('USERENV','NETWORK_PROTOCOL')) FROM dual".into(),
        ))
        .unwrap();
    let result = receive(&session);
    let Event::Finished(ref query) = result else {
        panic!("TCPS query failed: {result:?}")
    };
    assert_eq!(query.sets[0].rows[0][0].as_deref(), Some("TCPS"));

    // The certificate is signed by a disposable CA, with only an IPv4 SAN.
    for (host, path) in [("127.0.0.1", String::new()), ("localhost", ca)] {
        match receive(&connect(host, path)) {
            Event::Disconnected(message) => {
                assert!(
                    message.to_lowercase().contains("certificate"),
                    "Unexpected error: {message}"
                );
            }
            event => panic!("An invalid certificate must fail at login: {event:?}"),
        }
    }
}

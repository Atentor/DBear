//! Negative Oracle Net/TTC fixtures only. No server password proof or session is generated.
use database::{Command, Engine, Event, Profile, TlsMode};
use dbear_oracle::Session;
use std::{
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, mpsc},
    thread,
    time::{Duration, Instant},
};

const DEADLINE: Duration = Duration::from_secs(5);

trait Wire: Read + Write {}
impl<T: Read + Write> Wire for T {}

fn packet(socket: &mut dyn Wire, accepted: bool, expected_type: u8) -> Vec<u8> {
    let mut header = [0; 8];
    socket.read_exact(&mut header).unwrap();
    assert_eq!(header[4], expected_type);
    // Oracle Net switches from a 16-bit length to a 32-bit length after ACCEPT.
    let len = if accepted {
        u32::from_be_bytes(header[..4].try_into().unwrap()) as usize
    } else {
        u16::from_be_bytes(header[..2].try_into().unwrap()) as usize
    };
    assert!((8..=65535).contains(&len));
    let mut body = vec![0; len - 8];
    socket.read_exact(&mut body).unwrap();
    body
}

fn send_ttc(socket: &mut dyn Wire, body: &[u8]) {
    let mut data = ((body.len() + 10) as u32).to_be_bytes().to_vec();
    data.extend([6, 0, 0, 0, 0, 0]); // DATA header and flags
    data.extend(body);
    socket.write_all(&data).unwrap();
}

fn read_connect(socket: &mut dyn Wire) {
    let connect = packet(socket, false, 1);
    if connect.len() == 74 - 8 {
        packet(socket, false, 6); // descriptor in a separate DATA packet
    }
}

fn negotiate(socket: &mut dyn Wire, protocol: u16, fast: bool) {
    read_connect(socket);
    let mut accept = vec![0; if protocol >= 318 { 45 } else { 36 }];
    accept[1] = accept.len() as u8;
    accept[4] = 2;
    accept[8..10].copy_from_slice(&protocol.to_be_bytes());
    accept[32..36].copy_from_slice(&8192u32.to_be_bytes());
    if fast {
        accept[41..45].copy_from_slice(&0x10000000u32.to_be_bytes());
    }
    socket.write_all(&accept).unwrap();

    let first = packet(socket, true, 6);
    let types;
    let data_types = if fast {
        assert_eq!(first[2], 34); // Fast Auth groups protocol, data types and logon.
        let banner = &first[2 + 4 + 3..];
        let end = banner.iter().position(|&b| b == 0).unwrap();
        &banner[end + 1 + 6..]
    } else {
        assert_eq!(first[2], 1);
        // Protocol version, empty banner, AL32UTF8, minimal FDO and AL16UTF16.
        send_ttc(
            socket,
            &[
                1, 6, 0, 0, 105, 3, 0, 0, 0, 0, 11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 208, 0, 0,
            ],
        );
        types = packet(socket, true, 6);
        // UTC offset and end of the type list.
        send_ttc(socket, &[2, 128, 0, 0, 0, 60, 60, 60, 128, 0, 0, 0, 0, 0]);
        packet(socket, true, 6);
        &types[2..]
    };
    assert_eq!(data_types[0], 2);
    assert_eq!(data_types[7 + 4], 0xea, "TTC LOGON_TYPES");
}

fn login_failure(protocol: u16, fast: bool, verifier: u16) -> String {
    refuse(None, |socket| {
        negotiate(socket, protocol, fast);
        // TTC PARAMETER, one key, empty value and a two-byte UB4 flag.
        let mut params = b"\x08\x01\x01\x01\x0d\x0dAUTH_VFR_DATA\x00\x02".to_vec();
        params.extend(verifier.to_be_bytes());
        // Stop the parser immediately after a recognized verifier.
        params.push(0xff);
        send_ttc(socket, &params);
    })
}

// None means TCP. Some enables TCPS with the specified profile opt-in.
fn refuse(tcps: Option<bool>, reply: impl FnOnce(&mut dyn Wire)) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut profile = Profile {
        engine: Engine::Oracle,
        host: "127.0.0.1".into(),
        port: listener.local_addr().unwrap().port(),
        database: "TEST".into(),
        user: "test".into(),
        tls: TlsMode::Disable,
        ..Profile::default()
    };
    let mut ca = tempfile::NamedTempFile::new().unwrap();
    let tls = tcps.map(|allow| {
        let pair = rcgen::generate_simple_self_signed(vec![profile.host.clone()]).unwrap();
        ca.write_all(pair.cert.pem().as_bytes()).unwrap();
        profile.ca_file = ca.path().display().to_string();
        profile.tls = TlsMode::VerifyFull;
        profile.oracle_allow_10g = allow;
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![pair.cert.der().clone()],
            rustls_pki_types::PrivatePkcs8KeyDer::from(pair.signing_key.serialize_der()).into(),
        )
        .unwrap();
        rustls::ServerConnection::new(Arc::new(config)).unwrap()
    });
    listener.set_nonblocking(true).unwrap();
    let (tx, rx) = mpsc::channel();
    let session = Session::connect(profile, "unused".into(), move || {
        let _ = tx.send(());
    });
    let deadline = Instant::now() + DEADLINE;
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("Oracle Net CONNECT: {e}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket.set_read_timeout(Some(DEADLINE)).unwrap();
    socket.set_write_timeout(Some(DEADLINE)).unwrap();
    if let Some(tls) = tls {
        reply(&mut rustls::StreamOwned::new(tls, socket));
    } else {
        reply(&mut socket);
        drop(socket);
    }
    rx.recv_timeout(DEADLINE).unwrap();
    let Some(Event::Disconnected(error)) = session.try_recv() else {
        panic!("An incomplete challenge must never open a session");
    };
    assert!(session.send(Command::CheckTransaction).is_err());
    assert_eq!(session.password_verifier_type(), None);
    error
}

#[test]
fn no_login_without_a_verifier() {
    let error = refuse(None, |wire| {
        negotiate(wire, 315, false);
        send_ttc(wire, &[9, 0, 0]); // end of phase one with no parameters
    });
    assert!(
        error.contains("desafio de autenticação inválido"),
        "{error}"
    );
}

#[test]
fn tcps_requires_permission_then_rejects_an_invalid_server_proof() {
    for (protocol, fast) in [(315, false), (318, true)] {
        for allow in [false, true] {
            let error = refuse(Some(allow), |wire| {
                negotiate(wire, protocol, fast);
                let mut challenge =
                    b"\x08\x01\x04\x01\x0d\x0dAUTH_VFR_DATA\x00\x02\x09\x39".to_vec();
                for (key, value) in [
                    ("AUTH_SESSKEY", "12".repeat(32)),
                    ("AUTH_PBKDF2_CSK_SALT", "34".repeat(16)),
                    ("AUTH_PBKDF2_SDER_COUNT", "3".into()),
                ] {
                    for field in [key, &value] {
                        challenge.extend([1, field.len() as u8, field.len() as u8]);
                        challenge.extend(field.as_bytes());
                    }
                    challenge.push(0);
                }
                challenge.extend([9, 0, 0]);
                send_ttc(wire, &challenge);
                if allow {
                    let request = packet(wire, true, 6);
                    for field in ["AUTH_SESSKEY", "AUTH_PASSWORD"] {
                        assert!(request.windows(field.len()).any(|w| w == field.as_bytes()));
                    }
                    // No authenticated session is supplied. The proof is deliberately invalid.
                    let mut bad = b"\x08\x01\x01\x01\x11\x11AUTH_SVR_RESPONSE\x01\x40\x40".to_vec();
                    bad.extend([b'0'; 64]);
                    bad.extend([0, 9, 0, 0]);
                    send_ttc(wire, &bad);
                }
            });
            let expected = if allow {
                "validar a resposta"
            } else {
                "senha não foi validada"
            };
            assert!(error.contains(expected), "{error}");
        }
    }
}

#[test]
fn tcps_does_not_forward_10g_permission_to_tcp_or_another_host() {
    for (protocol, host, reason) in [
        ("TCP", "127.0.0.1", "exige TCPS"),
        ("TCPS", "localhost", "outro host"),
    ] {
        let error = refuse(Some(true), |wire| {
            read_connect(wire);
            let data = format!("(ADDRESS=(PROTOCOL={protocol})(HOST={host})(PORT=1))\0TEST");
            wire.write_all(&[0, 10, 0, 0, 5, 0, 0, 0, 0, data.len() as u8])
                .unwrap();
            wire.write_all(&[0, (10 + data.len()) as u8, 0, 0, 6, 0, 0, 0, 0, 0])
                .unwrap();
            wire.write_all(data.as_bytes()).unwrap();
        });
        assert!(error.contains(reason), "{error}");
    }
}

#[test]
fn ten_g_is_diagnosed_in_both_ttc_paths() {
    for (protocol, fast) in [(315, false), (318, false), (318, true), (319, true)] {
        let error = login_failure(protocol, fast, 0x939);
        assert!(error.contains("10G (0x939)"), "{error}");
        assert!(error.contains("senha não foi validada"), "{error}");
    }
}

#[test]
fn unknown_verifier_preserves_the_driver_error() {
    assert_eq!(
        login_failure(318, true, 0x9390),
        "not implemented: password verifier type 0x9390"
    );
}

#[test]
fn known_verifiers_reach_the_message_after_the_flag_check() {
    for verifier in [0xb152, 0x1b25, 0x4815] {
        for (protocol, fast) in [(315, false), (319, true)] {
            let error = login_failure(protocol, fast, verifier);
            assert!(
                error.contains("unknown TTC message type 255 "),
                "verifier 0x{verifier:x}, protocol {protocol}: {error}"
            );
        }
    }
}

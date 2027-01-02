use super::*;
use database::Engine;

fn profile() -> Profile {
    Profile {
        engine: Engine::SqlServer,
        sql_server_auth: SqlServerAuth::Kerberos,
        host: "sql.dbear.test".into(),
        port: 15433,
        database: "master".into(),
        ..Default::default()
    }
}

#[test]
fn sql_server_kerberos_installs_only_on_the_requested_profile() {
    let mut p = profile();
    let mut ctx = crate::config(&p, String::new())
        .unwrap()
        .to_client_context();
    assert!(ctx.integrated_security());
    assert!(ctx.password.is_empty() && ctx.user_name.is_empty() && ctx.access_token.is_none());
    assert!(!ctx.encryption_options.trust_server_certificate);
    let proof = install(&p, &mut ctx).unwrap().unwrap();
    let hook = ctx.security_context_provider.unwrap();
    let options = IntegratedAuthConfig::default();
    assert!(
        hook.create_context(&options, "other.dbear.test", p.port)
            .is_err()
    );
    assert!(hook.create_context(&options, &p.host, 1433).is_err());
    assert!(proof.verify().is_err());
    p.sql_server_auth = SqlServerAuth::Login;
    p.user = "tester".into();
    let mut ctx = crate::config(&p, String::new())
        .unwrap()
        .to_client_context();
    assert!(install(&p, &mut ctx).unwrap().is_none());
    assert!(ctx.security_context_provider.is_none());
}

#[cfg(target_os = "macos")]
#[test]
fn sql_server_kerberos_apple_gss_imports_service_principal() {
    // Exercise the framework ABI without requesting any local ticket.
    gss::Initiator::new("MSSQLSvc/sql.dbear.test:15433@DBEAR.TEST").unwrap();
}

#[cfg(feature = "kerberos-test")]
fn check_realm(cache: &str) {
    // Never exercise the local user's own credentials or realm.
    let dir = std::env::var("DBEAR_KRB5_TEST_ROOT").expect("run scripts/test-kerberos.sh");
    assert_eq!(
        std::env::var("KRB5_CONFIG").unwrap(),
        format!("{dir}/krb5.conf")
    );
    assert_eq!(
        std::env::var("KRB5CCNAME").unwrap(),
        format!("FILE:{dir}/{cache}")
    );
    assert_eq!(
        std::env::var("KRB5_KTNAME").unwrap(),
        format!("FILE:{dir}/server.keytab")
    );
    assert_eq!(
        std::env::var("KRB5_CLIENT_KTNAME").unwrap(),
        format!("FILE:{dir}/unused.keytab")
    );
}

#[cfg(feature = "kerberos-test")]
#[test]
#[ignore = "scripts/test-kerberos.sh supplies a private empty cache"]
fn sql_server_kerberos_without_ticket() {
    check_realm("empty");
    let p = profile();
    let mut ctx = crate::config(&p, String::new())
        .unwrap()
        .to_client_context();
    let proof = install(&p, &mut ctx).unwrap().unwrap();
    let hook = ctx.security_context_provider.unwrap();
    let mut client = hook
        .create_context(&IntegratedAuthConfig::default(), &p.host, p.port)
        .unwrap();
    let err = client.generate_token(None).unwrap_err().to_string();
    assert!(err.contains("kinit") && err.contains("klist"));
    assert!(proof.verify().is_err());
}

#[cfg(feature = "kerberos-test")]
#[test]
#[ignore = "scripts/test-kerberos.sh provides an isolated MIT realm and local acceptor"]
fn sql_server_kerberos_with_local_kdc() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    check_realm("cache");
    let mut p = profile();
    p.host = r"SQL.DBEAR.TEST\NAMED".into();
    p.port = 1433; // SQL Browser supplied the actual port to TDS.
    let mut ctx = crate::config(&p, String::new())
        .unwrap()
        .to_client_context();
    let proof = install(&p, &mut ctx).unwrap().unwrap();
    let hook = ctx.security_context_provider.unwrap();
    let options = IntegratedAuthConfig::default();
    let server = "sql.dbear.test";
    let mut wrong_port = hook.create_context(&options, server, 1433).unwrap();
    let error = wrong_port.generate_token(None).unwrap_err().to_string();
    assert!(error.contains("MSSQLSvc/sql.dbear.test:1433") && error.contains("kinit"));
    assert!(proof.verify().is_err());

    let mut client = hook.create_context(&options, server, 15433).unwrap();
    assert_eq!(client.spn(), "MSSQLSvc/sql.dbear.test:15433");
    let token = client.generate_token(None).unwrap();
    assert!(!token.is_complete && !token.data.is_empty());
    assert!(proof.verify().is_err());
    let mut acceptor = Command::new("/usr/bin/python3")
        .args([
            "-I",
            "-c",
            r#"
import gssapi, sys
ctx = gssapi.SecurityContext(usage='accept')
response = ctx.step(sys.stdin.buffer.read())
assert ctx.complete and response
assert ctx.mech == gssapi.MechType.kerberos
assert gssapi.RequirementFlag.mutual_authentication in ctx.actual_flags
assert ctx.delegated_creds is None
assert str(ctx.initiator_name) == 'dbearclient@DBEAR.TEST'
assert str(ctx.target_name) == 'MSSQLSvc/sql.dbear.test:15433@DBEAR.TEST'
sys.stdout.buffer.write(response)
"#,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    acceptor
        .stdin
        .take()
        .unwrap()
        .write_all(&token.data)
        .unwrap();
    let response = acceptor.wait_with_output().unwrap();
    assert!(response.status.success());
    let answer = client.generate_token(Some(&response.stdout)).unwrap();
    assert!(answer.is_complete && answer.data.is_empty() && client.is_complete());
    proof.verify().unwrap();
}

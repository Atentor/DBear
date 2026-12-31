use super::{Failure, Result};
use database::{Engine, Profile, TlsMode};
use oracledb::{Config, Connection};
use rustls_pki_types::{CertificateDer, ServerName, pem::PemObject};
use std::{fs, sync::mpsc, thread, time::Duration};
use tempfile::TempDir;

const LOGIN_TIMEOUT: Duration = Duration::from_secs(12);

pub(super) struct ClientConfig {
    config: Config,
    // Oracle reads the trust anchors from ewallet.pem when the socket opens.
    // Keep this directory alive for auxiliary (cancel) connections as well.
    _wallet: Option<TempDir>,
}

impl ClientConfig {
    pub(super) fn new(profile: &Profile, password: &str) -> Result<Self> {
        let host = profile.host.trim();
        let service = profile.database.trim();
        if profile.engine != Engine::Oracle
            || profile.oracle_legacy
            || profile.port == 0
            || profile.user.trim().is_empty()
            || service.is_empty()
            || host.is_empty()
        {
            return Err("Informe host, porta, serviço e usuário Oracle.".into());
        }
        if ServerName::try_from(host).is_err()
            || !service
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-._$#".contains(&c))
        {
            return Err("Host ou nome de serviço Oracle inválido. Use apenas o host e o nome do serviço, sem descritor de conexão.".into());
        }
        let protocol = match profile.tls {
            _ if profile.oracle_allow_10g && !profile.can_allow_oracle_10g() => {
                return Err(
                    "O verificador 10G (0x939) exige TCPS com verificação de certificado e host."
                        .into(),
                );
            }
            TlsMode::Disable => "tcp",
            TlsMode::VerifyFull => "tcps",
            TlsMode::Require => {
                return Err("Para TCPS, use a verificação de certificado e host.".into());
            }
        };
        let field = if profile.oracle_sid {
            "SID"
        } else {
            "SERVICE_NAME"
        };
        let descriptor = format!(
            "(DESCRIPTION=(ADDRESS=(PROTOCOL={protocol})(HOST={host})(PORT={}))(CONNECT_DATA=({field}={service})))",
            profile.port
        );
        let mut config = Config::default()
            .set_program("DBear")?
            .set_credentials(&profile.user, password)
            .set_allow_10g_verifier(profile.oracle_allow_10g)
            .set_transport_connect_timeout(Some(LOGIN_TIMEOUT))
            .set_connect_string(&descriptor)?;
        let mut wallet = None;
        profile.check_oracle_wallet()?;
        let wallet_dir = profile.oracle_wallet_dir.trim();
        if !wallet_dir.is_empty() {
            let file = std::path::Path::new(wallet_dir).join("ewallet.pem");
            if !file.is_file() {
                return Err("Arquivo ewallet.pem ausente na pasta Oracle Wallet.".into());
            }
            // Open the original wallet at TLS handshake. Never stage private keys.
            config = config.set_wallet_location(wallet_dir);
        }
        let path = profile.ca_file.trim();
        if profile.tls == TlsMode::VerifyFull && !path.is_empty() {
            let pem = fs::read_to_string(path)
                .map_err(|err| format!("Não foi possível abrir a CA TLS. {err}"))?;
            // This input is a public CA bundle. Never pass a client key from
            // this field to the driver or copy it into a temporary directory.
            if pem.contains("PRIVATE KEY") {
                return Err("Informe somente certificados de CA no arquivo PEM.".into());
            }
            let certs = CertificateDer::pem_slice_iter(pem.as_bytes())
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|err| format!("Arquivo PEM inválido. {err}"))?;
            if certs.is_empty() {
                return Err("O arquivo PEM não contém certificados.".into());
            }
            let dir =
                tempfile::tempdir().map_err(|err| format!("Falha ao preparar a CA. {err}"))?;
            fs::write(dir.path().join("ewallet.pem"), pem)
                .map_err(|err| format!("Falha ao preparar a CA. {err}"))?;
            config =
                config.set_wallet_location(dir.path().to_str().ok_or("Caminho da CA inválido.")?);
            wallet = Some(dir);
        }
        Ok(Self {
            config,
            _wallet: wallet,
        })
    }

    pub(super) fn open(&self, timeout: Duration) -> Result<Connection> {
        // transport_connect_timeout alone does not bound DNS or authentication.
        let config = self
            .config
            .clone()
            .set_transport_connect_timeout(Some(timeout));
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("oracle-login".into())
            .spawn(move || {
                let _ = tx.send(oracledb::connect(config));
            })
            .map_err(|err| err.to_string())?;
        let conn = rx.recv_timeout(timeout).map_err(|error| match error {
            mpsc::RecvTimeoutError::Disconnected => {
                Failure::from("A conexão Oracle foi interrompida.")
            }
            mpsc::RecvTimeoutError::Timeout => {
                Failure::from("Tempo esgotado ao conectar ao Oracle.")
            }
        })??;
        Ok(conn)
    }

    pub(super) fn login(&self, monitor: bool) -> Result<Connection> {
        let conn = self.open(LOGIN_TIMEOUT)?;
        conn.set_module(if monitor { "DBear - Sessoes" } else { "DBear" })?;
        Ok(conn)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Profile {
        Profile {
            engine: Engine::Oracle,
            host: "localhost".into(),
            port: 1521,
            database: "FREEPDB1".into(),
            user: "user".into(),
            ..Profile::default()
        }
    }

    #[test]
    fn ten_g_requires_verified_tcps_at_both_layers() {
        let mut profile = sample();
        profile.oracle_allow_10g = true;
        assert!(ClientConfig::new(&profile, "unused").is_ok());
        for mode in [TlsMode::Disable, TlsMode::Require] {
            profile.tls = mode;
            assert!(ClientConfig::new(&profile, "unused").is_err());
        }
        let config = Config::default()
            .set_credentials("test", "unused")
            .set_allow_10g_verifier(true)
            .set_connect_string("127.0.0.1:1/TEST")
            .unwrap();
        assert!(matches!(
            oracledb::connect(config),
            Err(e) if matches!(e.kind(), oracledb::ErrorKind::AuthRequiresTcps)
        ));
    }

    #[test]
    fn login_deadline_includes_a_silent_listener() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let profile = Profile {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
            tls: TlsMode::Disable,
            ..sample()
        };
        // Keep the TCP connection queued without replying to Oracle Net CONNECT.
        let config = ClientConfig::new(&profile, "unused").unwrap();
        let Err(error) = config.open(Duration::from_millis(250)) else {
            panic!("A silent listener cannot establish an Oracle session");
        };
        assert_eq!(error.to_string(), "Tempo esgotado ao conectar ao Oracle.");
        listener.set_nonblocking(true).unwrap();
        drop(listener.accept().unwrap());
    }

    #[test]
    fn tcps_is_explicit_and_not_downgraded() {
        let mut p = sample();
        let c = ClientConfig::new(&p, "secret").unwrap();
        let d = c.config.get_connect_descriptor();
        assert!(d.contains("PROTOCOL=tcps") && d.contains("SERVICE_NAME=FREEPDB1"));
        assert!(!d.contains("secret"));
        p.oracle_sid = true;
        let c = ClientConfig::new(&p, "secret").unwrap();
        assert!(c.config.get_connect_descriptor().contains("(SID=FREEPDB1)"));
        p.tls = TlsMode::Require;
        assert!(ClientConfig::new(&p, "").is_err());
        p.tls = TlsMode::Disable;
        let c = ClientConfig::new(&p, "").unwrap();
        assert!(c.config.get_connect_descriptor().contains("PROTOCOL=tcp"));
    }

    #[test]
    fn explicit_wallet_is_native_verified_and_never_copied() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Profile {
            oracle_wallet_dir: dir.path().display().to_string(),
            ..sample()
        };
        assert!(ClientConfig::new(&p, "").is_err());
        fs::write(dir.path().join("ewallet.pem"), "fixture").unwrap();
        let c = ClientConfig::new(&p, "").unwrap();
        assert!(c._wallet.is_none());
        assert_eq!(c.config.wallet_location(), dir.path().to_str());
        p.ca_file = "other.pem".into();
        assert!(ClientConfig::new(&p, "").is_err());
        p.ca_file.clear();
        p.tls = TlsMode::Disable;
        assert!(ClientConfig::new(&p, "").is_err());
    }

    #[test]
    fn reject_descriptor_injection_and_non_ca_files() {
        let mut p = sample();
        p.database = "FREE)(ADDRESS=(HOST=outro))".into();
        assert!(ClientConfig::new(&p, "").is_err());
        let f = tempfile::NamedTempFile::new().unwrap();
        let mut p = sample();
        p.ca_file = f.path().display().to_string();
        assert!(ClientConfig::new(&p, "").is_err());
        fs::write(f.path(), "-----BEGIN PRIVATE KEY-----").unwrap();
        assert!(ClientConfig::new(&p, "").is_err());
    }
}

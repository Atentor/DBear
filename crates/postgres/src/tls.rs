use rustls::pki_types::{CertificateDer, pem::PemObject};
use rustls::{ClientConfig, RootCertStore};
use tokio_postgres_rustls::MakeRustlsConnect;

/// Verification always covers both the issuing CA and the requested host.
pub(super) fn connector(ca_file: &str) -> Result<MakeRustlsConnect, String> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    if !ca_file.is_empty() {
        let certs = CertificateDer::pem_file_iter(ca_file)
            .map_err(|e| format!("Não foi possível abrir a CA TLS. {e}"))?;
        let mut found = false;
        for cert in certs {
            let cert = cert.map_err(|e| format!("Arquivo PEM inválido. {e}"))?;
            roots
                .add(cert)
                .map_err(|e| format!("CA TLS inválida. {e}"))?;
            found = true;
        }
        if !found {
            return Err("O arquivo PEM não contém certificados.".into());
        }
    }
    if roots.is_empty() {
        return Err("Nenhuma CA TLS disponível. Informe um certificado PEM.".into());
    }
    #[expect(
        deprecated,
        reason = "ring supports PostgreSQL TLS 1.2/1.3 without a CMake toolchain, but no post-quantum suites"
    )]
    let provider = rustls::crypto::ring::default_provider();
    let config = ClientConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_empty_trust_file_even_when_system_roots_exist() {
        // This source is a valid file, but it contains no PEM certificates.
        let error = super::connector(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tls.rs")).err();
        assert!(error.is_some_and(|e| e.contains("PEM")));
    }
}

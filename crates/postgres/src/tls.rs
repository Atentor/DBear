use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{self, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject};
use rustls::{
    ClientConfig, ConfigBuilder, DigitallySignedStruct, Error, RootCertStore, SignatureScheme,
    WantsVerifier,
};
use std::sync::Arc;
use tokio_postgres_rustls::MakeRustlsConnect;

fn builder() -> Result<ConfigBuilder<ClientConfig, WantsVerifier>, String> {
    #[expect(
        deprecated,
        reason = "ring supports PostgreSQL TLS 1.2/1.3 without a CMake toolchain, but no post-quantum suites"
    )]
    let provider = crypto::ring::default_provider();
    ClientConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())
}

pub(super) fn additional_certs(ca_file: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    if ca_file.is_empty() {
        return Ok(Vec::new());
    }
    let certs = CertificateDer::pem_file_iter(ca_file)
        .map_err(|e| format!("Não foi possível abrir a CA TLS. {e}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Arquivo PEM inválido. {e}"))?;
    if certs.is_empty() {
        return Err("O arquivo PEM não contém certificados.".into());
    }
    Ok(certs)
}

pub(super) fn verify_full(ca_file: &str) -> Result<MakeRustlsConnect, String> {
    let mut roots = RootCertStore::empty();
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    for cert in additional_certs(ca_file)? {
        roots
            .add(cert)
            .map_err(|e| format!("CA TLS inválida. {e}"))?;
    }
    if roots.is_empty() {
        return Err("Nenhuma CA TLS disponível. Informe um certificado PEM.".into());
    }
    let config = builder()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

/// Explicit sslmode=require. Never selected as a fallback from verify-full.
pub(super) fn require() -> Result<MakeRustlsConnect, String> {
    let builder = builder()?;
    let algorithms = builder.crypto_provider().signature_verification_algorithms;
    let config = builder
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(EncryptionOnly(algorithms)))
        .with_no_client_auth();
    Ok(MakeRustlsConnect::new(config))
}

/// TLS authenticates the handshake against the presented key. This mode makes
/// no claim that the key belongs to the requested host.
#[derive(Debug)]
struct EncryptionOnly(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for EncryptionOnly {
    fn verify_server_cert(
        &self,
        cert: &CertificateDer<'_>,
        _chain: &[CertificateDer<'_>],
        _host: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        rustls::server::ParsedCertificate::try_from(cert)?;
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        crypto::verify_tls12_signature(message, cert, signature, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        crypto::verify_tls13_signature(message, cert, signature, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_empty_trust_file_even_when_system_roots_exist() {
        // This source is a valid file, but it contains no PEM certificates.
        let error = super::verify_full(concat!(env!("CARGO_MANIFEST_DIR"), "/src/tls.rs")).err();
        assert!(error.is_some_and(|e| e.contains("PEM")));
    }
}

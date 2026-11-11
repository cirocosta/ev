//! The relay's identity: a self-signed certificate that clients pin by hash,
//! so the relay needs no domain name and no certificate authority.
use std::{io, sync::Arc};

use rustls::{
    DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, ring::default_provider},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

/// Bytes of the certificate's SHA-256 that a pin holds. The pin only guards
/// the relay hop's metadata: peers authenticate each other by key.
pub const PIN: usize = 8;

fn fail(e: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::other(e)
}

fn digest(cert: &CertificateDer<'_>) -> [u8; PIN] {
    Sha256::digest(cert)[..PIN]
        .try_into()
        .expect("a hash is longer")
}

/// A self-signed certificate and its private key.
pub struct Identity {
    pem: String,
    pin: [u8; PIN],
    config: rustls::ServerConfig,
}

impl Identity {
    pub fn generate() -> io::Result<Self> {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["ev".into()]).map_err(fail)?;
        Self::from_pem(&format!("{}{}", cert.pem(), signing_key.serialize_pem()))
    }

    /// Reads the certificate and key `to_pem` wrote.
    pub fn from_pem(pem: &str) -> io::Result<Self> {
        let cert = CertificateDer::from_pem_slice(pem.as_bytes()).map_err(fail)?;
        let key = PrivateKeyDer::from_pem_slice(pem.as_bytes()).map_err(fail)?;
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(fail)?
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .map_err(fail)?;
        Ok(Self {
            pem: pem.to_owned(),
            pin: digest(&cert),
            config,
        })
    }

    /// The certificate and the private key: keep it secret.
    #[must_use]
    pub fn to_pem(&self) -> &str {
        &self.pem
    }

    /// The first bytes of the SHA-256 of the certificate's DER.
    #[must_use]
    pub fn pin(&self) -> [u8; PIN] {
        self.pin
    }

    pub(crate) fn server_config(&self) -> rustls::ServerConfig {
        self.config.clone()
    }
}

/// Accepts the server iff its certificate hashes to `pin`, and says so when
/// it does not.
#[derive(Debug)]
struct Pinned {
    pin: [u8; PIN],
    mismatch: Arc<Notify>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        // no early exit, so the comparison time does not tell how much matched.
        let diff = digest(end_entity)
            .iter()
            .zip(&self.pin)
            .fold(0, |d, (a, b)| d | (a ^ b));
        if diff != 0 {
            self.mismatch.notify_one();
            return Err(Error::General("certificate does not match the pin".into()));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A verifier that accepts exactly the certificate `pin` names.
pub(crate) fn pinned(
    pin: [u8; PIN],
    mismatch: Arc<Notify>,
    provider: Arc<CryptoProvider>,
) -> Arc<dyn ServerCertVerifier> {
    Arc::new(Pinned {
        pin,
        mismatch,
        provider,
    })
}

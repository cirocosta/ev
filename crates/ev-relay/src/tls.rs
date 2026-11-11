//! End-to-end TLS through the relay: the server presents a self-signed
//! certificate and the client accepts exactly the one it was told of.
use std::{io, sync::Arc};

use data_encoding::HEXLOWER;
use rustls::{
    DigitallySignedStruct, Error, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, ring::default_provider},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime, pem::PemObject},
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::{TlsAcceptor, TlsConnector};

pub use tokio_rustls::TlsStream;

/// Bytes of the certificate's SHA-256 a link pins.
const FINGERPRINT: usize = 16;

fn provider() -> Arc<CryptoProvider> {
    Arc::new(default_provider())
}

fn fail(e: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::other(e)
}

/// A self-signed certificate and its private key.
pub struct Identity {
    pem: String,
    fingerprint: String,
    config: Arc<rustls::ServerConfig>,
    acceptor: TlsAcceptor,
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
        let config = rustls::ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(fail)?
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], key)
            .map_err(fail)?;
        let config = Arc::new(config);
        Ok(Self {
            pem: pem.to_owned(),
            fingerprint: HEXLOWER.encode(&Sha256::digest(&cert)[..FINGERPRINT]),
            acceptor: TlsAcceptor::from(config.clone()),
            config,
        })
    }

    /// The certificate and the private key: keep it secret.
    #[must_use]
    pub fn to_pem(&self) -> &str {
        &self.pem
    }

    /// Lowercase hex of the first 16 bytes of the SHA-256 of the certificate's
    /// DER: enough that no one can forge a match, short enough to paste.
    #[must_use]
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// The same certificate for a server that takes a `rustls` config.
    pub(crate) fn server_config(&self) -> rustls::ServerConfig {
        (*self.config).clone()
    }

    pub async fn accept<S>(&self, stream: S) -> io::Result<TlsStream<S>>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        Ok(self.acceptor.accept(stream).await?.into())
    }
}

/// Accepts the server iff its certificate hashes to `fingerprint`.
#[derive(Debug)]
struct Pinned {
    fingerprint: Vec<u8>,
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
        let seen = &Sha256::digest(end_entity)[..FINGERPRINT];
        // no early exit, so the comparison time does not tell how much matched.
        let diff = seen
            .iter()
            .zip(&self.fingerprint)
            .fold(0, |d, (a, b)| d | (a ^ b));
        let differ = seen.len() != self.fingerprint.len() || diff != 0;
        if differ {
            return Err(Error::General("certificate does not match the link".into()));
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

/// A verifier that accepts exactly the certificate `fingerprint` names.
pub(crate) fn pinned(
    fingerprint: &str,
    provider: Arc<CryptoProvider>,
) -> io::Result<Arc<dyn ServerCertVerifier>> {
    let fingerprint = HEXLOWER
        .decode(fingerprint.as_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    Ok(Arc::new(Pinned {
        fingerprint,
        provider,
    }))
}

pub async fn tls_connect<S>(stream: S, fingerprint: &str) -> io::Result<TlsStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let provider = provider();
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(fail)?
        .dangerous()
        .with_custom_certificate_verifier(pinned(fingerprint, provider)?)
        .with_no_client_auth();
    // the name is not checked; the handshake needs one.
    let name = ServerName::try_from("ev").map_err(fail)?;
    Ok(TlsConnector::from(Arc::new(config))
        .connect(name, stream)
        .await?
        .into())
}

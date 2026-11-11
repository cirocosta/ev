//! Peer-to-peer transport: an iroh endpoint that dials and accepts ev
//! streams by public key. Two endpoints meet through one relay, ours, and
//! iroh moves them to a direct path when hole punching works. No discovery
//! service and no third-party relay is configured, so no one else is
//! contacted. Anyone who knows the id and relay may connect; the bearer token
//! in the HTTP layer admits them.
use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use iroh::{
    Endpoint, EndpointAddr, RelayConfig, RelayMode, RelayUrl, SecretKey, Watcher,
    endpoint::{ConnectError, ConnectWithOptsError, Connection, RecvStream, SendStream, presets},
    tls::CaTlsConfig,
};
use iroh_relay::{
    RelayQuicConfig,
    server::{
        CertConfig, QuicConfig, RelayConfig as ServerRelayConfig, Server, ServerConfig, TlsConfig,
    },
};
use tokio::{io::Join, sync::mpsc, time::timeout};

use crate::{Identity, tls::pinned};

const ALPN: &[u8] = b"ev/1";
const CONNECT_WAIT: Duration = Duration::from_secs(15);
/// Streams that wait for `accept`; more hold their connection's reader.
const BACKLOG: usize = 16;

/// A bidirectional stream: `shutdown` half-closes the write side, which the
/// other side reads as EOF. The acceptor only sees a stream once the opener
/// has written to it.
pub type PeerStream = Join<RecvStream, SendStream>;

pub struct Peer {
    pub(crate) endpoint: Endpoint,
    relay: RelayUrl,
    incoming: Option<mpsc::Receiver<PeerStream>>,
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl Peer {
    /// Binds an endpoint that uses only the relay at `relay`. An `https://`
    /// relay must present the certificate whose fingerprint is `pin` (see
    /// `Identity::fingerprint`), whatever its name; no CA is trusted. It also
    /// answers QUIC address discovery on the UDP port equal to the URL's TCP
    /// port. `pin` does not apply to an `http://` relay. The `Minimal`
    /// preset sets just the crypto provider, and the builder starts with no
    /// address lookup, so nothing but the relay is contacted. Waits until the
    /// relay accepts the endpoint, so a link made from `id` works at once.
    pub async fn bind(
        relay: &str,
        pin: Option<&str>,
        secret: Option<[u8; 32]>,
    ) -> io::Result<Self> {
        let relay: RelayUrl = relay
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        // QAD runs only against a TLS relay.
        let quic = (relay.scheme() == "https")
            .then(|| relay.port_or_known_default().map(RelayQuicConfig::new))
            .flatten();
        let mut builder = Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Custom(
            RelayConfig::new(relay.clone(), quic).into(),
        ));
        if let Some(pin) = pin {
            let pin = pin.to_owned();
            // checked here so a bad pin fails now, not at the first handshake.
            pinned(&pin, Arc::new(rustls::crypto::ring::default_provider()))?;
            builder = builder.ca_tls_config(CaTlsConfig::custom_server_cert_verifier(Arc::new(
                move |provider| pinned(&pin, provider),
            )));
        }
        if let Some(secret) = secret {
            builder = builder.secret_key(SecretKey::from_bytes(&secret));
        }
        let endpoint = builder.bind().await.map_err(other)?;
        timeout(CONNECT_WAIT, endpoint.online())
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the relay does not answer"))?;
        Ok(Self {
            endpoint,
            relay,
            incoming: None,
        })
    }

    /// The address the relay saw this endpoint's UDP from, which is what
    /// another network sees: `None` when the relay does no address discovery
    /// (plain HTTP) or does not answer within 5 s.
    pub async fn public_addr(&self) -> Option<SocketAddr> {
        let mut report = self.endpoint.net_report();
        let report = timeout(Duration::from_secs(5), report.initialized())
            .await
            .ok()?;
        report.global_v4.map(SocketAddr::from)
    }

    /// The key to persist so the id stays the same.
    #[must_use]
    pub fn secret(&self) -> [u8; 32] {
        self.endpoint.secret_key().to_bytes()
    }

    /// The public key a link carries.
    #[must_use]
    pub fn id(&self) -> [u8; 32] {
        *self.endpoint.id().as_bytes()
    }

    /// The next stream of any incoming connection. The first call starts
    /// accepting connections; a handshake that fails is skipped.
    pub async fn accept(&mut self) -> io::Result<PeerStream> {
        let rx = self.incoming.get_or_insert_with(|| {
            self.endpoint.set_alpns(vec![ALPN.to_vec()]);
            let (tx, rx) = mpsc::channel(BACKLOG);
            tokio::spawn(accept_loop(self.endpoint.clone(), tx));
            rx
        });
        rx.recv()
            .await
            .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "endpoint closed"))
    }

    /// Connects to the server under `id` through the relay: `NotFound` when
    /// none answers in 15 s.
    pub async fn connect(&self, id: [u8; 32]) -> io::Result<PeerConnection> {
        self.connect_within(id, CONNECT_WAIT).await
    }

    pub(crate) async fn connect_within(
        &self,
        id: [u8; 32],
        wait: Duration,
    ) -> io::Result<PeerConnection> {
        let id = iroh::EndpointId::from_bytes(&id)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let addr = EndpointAddr::new(id).with_relay_url(self.relay.clone());
        match timeout(wait, self.endpoint.connect(addr, ALPN)).await {
            Ok(Ok(conn)) => Ok(PeerConnection(conn, self.endpoint.clone())),
            Ok(Err(e @ ConnectError::Connect { .. })) if is_missing(&e) => Err(not_found()),
            Ok(Err(e)) => Err(other(e)),
            Err(_) => Err(not_found()),
        }
    }
}

async fn accept_loop(endpoint: Endpoint, tx: mpsc::Sender<PeerStream>) {
    loop {
        let incoming = tokio::select! {
            incoming = endpoint.accept() => incoming,
            // the peer was dropped.
            () = tx.closed() => None,
        };
        let Some(incoming) = incoming else { return };
        tokio::spawn(serve(incoming, tx.clone()));
    }
}

/// Holds the connection open until the other side closes it.
async fn serve(incoming: iroh::endpoint::Incoming, tx: mpsc::Sender<PeerStream>) {
    let Ok(conn) = incoming.await else { return };
    while let Ok((send, recv)) = conn.accept_bi().await {
        if tx.send(tokio::io::join(recv, send)).await.is_err() {
            return;
        }
    }
}

/// One QUIC connection that carries many streams. It keeps its endpoint
/// alive, since the connection dies with the endpoint's driver.
#[derive(Clone)]
pub struct PeerConnection(Connection, #[allow(dead_code)] Endpoint);

impl PeerConnection {
    /// A new stream; it costs no handshake.
    pub async fn open(&self) -> io::Result<PeerStream> {
        let (send, recv) = self.0.open_bi().await.map_err(other)?;
        Ok(tokio::io::join(recv, send))
    }

    /// Whether traffic goes straight to the other machine, not through a relay.
    #[must_use]
    pub fn is_direct(&self) -> bool {
        self.0.paths().iter().any(|p| p.is_selected() && p.is_ip())
    }

    pub fn close(&self) {
        self.0.close(0u32.into(), b"closed");
    }
}

fn not_found() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "no server is sharing under this link",
    )
}

fn is_missing(e: &ConnectError) -> bool {
    matches!(
        e,
        ConnectError::Connect {
            source: ConnectWithOptsError::NoAddress { .. },
            ..
        }
    )
}

/// A running iroh relay server.
pub struct RelayHandle(Server);

/// Serves iroh's relay on `listen`: HTTPS on that TCP port and QUIC address
/// discovery on the same UDP port, both with `identity`'s certificate, which
/// clients pin by fingerprint, so no domain name or CA is needed. Without an
/// identity it serves plain HTTP and no address discovery, so endpoints learn
/// only their interface addresses. Either way the endpoints' own keys
/// encrypt and authenticate everything they send; TLS hides who talks to
/// whom from the network. Port 0 binds different ports for HTTPS and QUIC.
pub async fn serve_relay(
    listen: SocketAddr,
    identity: Option<&Identity>,
) -> io::Result<RelayHandle> {
    let mut config = ServerConfig::default();
    let mut relay = ServerRelayConfig::new(listen);
    if let Some(identity) = identity {
        let cert = CertConfig::Manual {
            server_config: identity.server_config(),
        };
        relay.tls = Some(TlsConfig::new(listen, cert));
        // iroh insists on a plain HTTP listener for captive-portal probes; keep
        // it on loopback.
        relay.http_bind_addr = (std::net::Ipv4Addr::LOCALHOST, 0).into();
        config.quic = Some(QuicConfig::new(listen));
    }
    config.relay = Some(relay);
    Ok(RelayHandle(Server::spawn(config).await.map_err(other)?))
}

impl RelayHandle {
    /// The relay's bound address, HTTPS when it has an identity.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.0
            .https_addr()
            .or(self.0.http_addr())
            .expect("the relay serves http")
    }

    /// The UDP address of QUIC address discovery, when it runs.
    #[must_use]
    pub fn quic_addr(&self) -> Option<SocketAddr> {
        self.0.quic_addr()
    }

    pub async fn shutdown(self) {
        let _ = self.0.shutdown().await;
    }
}

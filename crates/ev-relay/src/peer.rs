//! Peer-to-peer transport: an iroh endpoint that dials and accepts ev
//! streams by public key. Two endpoints meet through one relay, ours, and
//! iroh moves them to a direct path when hole punching works. No discovery
//! service and no third-party relay is configured, so no one else is
//! contacted. Anyone who knows the id and relay may connect; the bearer token
//! in the HTTP layer admits them.
use std::{io, net::SocketAddr, time::Duration};

use iroh::{
    Endpoint, EndpointAddr, RelayConfig, RelayMode, RelayUrl, SecretKey,
    endpoint::{ConnectError, ConnectWithOptsError, Connection, RecvStream, SendStream, presets},
};
use iroh_relay::server::{RelayConfig as ServerRelayConfig, Server, ServerConfig};
use tokio::{io::Join, sync::mpsc, time::timeout};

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
    /// Binds an endpoint that uses only the relay at `relay`. The `Minimal`
    /// preset sets just the crypto provider, and the builder starts with no
    /// address lookup, so nothing but the relay is contacted. Waits until the
    /// relay accepts the endpoint, so a link made from `id` works at once.
    pub async fn bind(relay: &str, secret: Option<[u8; 32]>) -> io::Result<Self> {
        let relay: RelayUrl = relay
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let mut builder = Endpoint::builder(presets::Minimal).relay_mode(RelayMode::Custom(
            RelayConfig::new(relay.clone(), None).into(),
        ));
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

/// Serves iroh's relay over plain HTTP on `listen`. Without TLS the hop to
/// the relay shows who talks to whom, but the endpoints' own keys still
/// encrypt and authenticate everything they send. There is no QUIC address
/// discovery, which needs a certificate: endpoints learn their own addresses
/// from their interfaces and from each other.
pub async fn serve_relay(listen: SocketAddr) -> io::Result<RelayHandle> {
    let mut config = ServerConfig::default();
    config.relay = Some(ServerRelayConfig::new(listen));
    Ok(RelayHandle(Server::spawn(config).await.map_err(other)?))
}

impl RelayHandle {
    /// The bound address; the relay URL is `http://` plus it.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.0.http_addr().expect("the relay serves http")
    }

    pub async fn shutdown(self) {
        let _ = self.0.shutdown().await;
    }
}

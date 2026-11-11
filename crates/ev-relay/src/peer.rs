//! Peer-to-peer transport: an iroh endpoint that dials and accepts ev
//! streams by public key. Two endpoints meet through one relay, ours, and
//! iroh moves them to a direct path when hole punching works. No discovery
//! service and no third-party relay is configured, so no one else is
//! contacted. Anyone who knows the id and relay may connect; the bearer token
//! in the HTTP layer admits them.
use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use iroh::{
    Endpoint, EndpointAddr, RelayConfig, RelayMode, RelayUrl, SecretKey, Watcher,
    endpoint::{
        Connection, IdleTimeout, QuicTransportConfig, RecvStream, RelayStatus, SendStream, presets,
    },
    tls::CaTlsConfig,
};
use iroh_relay::{
    RelayQuicConfig,
    server::{
        CertConfig, QuicConfig, RelayConfig as ServerRelayConfig, Server, ServerConfig, TlsConfig,
    },
};
use tokio::{
    io::Join,
    sync::{Notify, mpsc},
    time::timeout,
};

use crate::{
    Identity,
    tls::{PIN, pinned},
};

const ALPN: &[u8] = b"ev/1";
const CONNECT_WAIT: Duration = Duration::from_secs(5);
/// Streams that wait for `accept`; more hold their connection's reader.
const BACKLOG: usize = 16;
/// How often each end probes the connection and its path: iroh's lowest
/// allowed path interval is 5 s, so this is its default or lower.
const KEEP_ALIVE: Duration = Duration::from_secs(2);
/// A direct path that stays silent this long is dropped and traffic moves to
/// the relay's. Three probes fit in it, so one lost packet does not flap it.
/// iroh clamps this to 15 s.
const PATH_IDLE: Duration = Duration::from_secs(6);
/// A connection with no path at all, relay included, ends after this.
const CONNECTION_IDLE: Duration = Duration::from_secs(12);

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

/// A fresh secret key, for `Peer::bind` to keep an id across restarts.
#[must_use]
pub fn new_key() -> [u8; 32] {
    let mut key = [0; 32];
    getrandom::fill(&mut key).expect("the system has randomness");
    key
}

/// The id of the endpoint that binds with `key`.
#[must_use]
pub fn key_id(key: &[u8; 32]) -> [u8; 32] {
    *SecretKey::from_bytes(key).public().as_bytes()
}

impl Peer {
    /// Binds an endpoint that uses only the relay at `relay`, a `HOST:PORT`
    /// that must present the certificate `pin` names, whatever its name; no CA
    /// is trusted. The relay also answers QUIC address discovery on the UDP
    /// port equal to the TCP port. The `Minimal` preset sets just the crypto
    /// provider, and the builder starts with no address lookup, so nothing but
    /// the relay is contacted. Waits until the relay accepts the endpoint, so
    /// a link made from `id` works at once: `InvalidData` when the relay's
    /// certificate is not the pin's, `TimedOut` when it does not answer.
    pub async fn bind(relay: &str, pin: [u8; PIN], secret: Option<[u8; 32]>) -> io::Result<Self> {
        let relay: RelayUrl = format!("https://{relay}")
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        let quic = relay.port_or_known_default().map(RelayQuicConfig::new);
        let mismatch = Arc::new(Notify::new());
        let seen = mismatch.clone();
        // the keep-alives make a dead direct path show within PATH_IDLE; both
        // ends bind here, so both probe.
        let transport = QuicTransportConfig::builder()
            .keep_alive_interval(KEEP_ALIVE)
            .default_path_keep_alive_interval(KEEP_ALIVE)
            .default_path_max_idle_timeout(PATH_IDLE)
            .max_idle_timeout(Some(
                IdleTimeout::try_from(CONNECTION_IDLE).expect("a small timeout"),
            ))
            .build();
        let mut builder = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Custom(
                RelayConfig::new(relay.clone(), quic).into(),
            ))
            .transport_config(transport)
            .ca_tls_config(CaTlsConfig::custom_server_cert_verifier(Arc::new(
                move |provider| Ok(pinned(pin, seen.clone(), provider)),
            )));
        if let Some(secret) = secret {
            builder = builder.secret_key(SecretKey::from_bytes(&secret));
        }
        let endpoint = builder.bind().await.map_err(other)?;
        tokio::select! {
            () = endpoint.online() => {}
            () = mismatch.notified() => {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "the relay's certificate is not the pin's"));
            }
            () = tokio::time::sleep(CONNECT_WAIT) => {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "the relay does not answer"));
            }
        }
        Ok(Self {
            endpoint,
            relay,
            incoming: None,
        })
    }

    /// Completes once the connection to the relay is up, or, with `up` false,
    /// down. iroh reconnects by itself, so a caller only reports it.
    pub fn relay_is(&self, up: bool) -> impl std::future::Future<Output = ()> + Send + 'static {
        let mut status = self.endpoint.home_relay_status();
        async move {
            while status.get().iter().any(RelayStatus::is_connected) != up {
                if status.updated().await.is_err() {
                    return std::future::pending().await;
                }
            }
        }
    }

    /// Closes every connection, telling the other side.
    pub async fn close(&self) {
        self.endpoint.close().await;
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
    /// none answers in 5 s.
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
            // no address, a refusal from an endpoint that stopped sharing, a
            // handshake that fails or none that answers: no server is there.
            Ok(Err(_)) | Err(_) => Err(not_found()),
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

/// A running iroh relay server.
pub struct RelayHandle(Server);

/// Serves iroh's relay on `listen`: HTTPS on that TCP port and QUIC address
/// discovery on the same UDP port, both with `identity`'s certificate, which
/// clients pin by hash, so no domain name or CA is needed. The endpoints' own
/// keys encrypt and authenticate everything they send; TLS hides who talks
/// to whom from the network. Port 0 picks one port free for both.
pub async fn serve_relay(listen: SocketAddr, identity: &Identity) -> io::Result<RelayHandle> {
    if listen.port() != 0 {
        return spawn_relay(listen, identity).await;
    }
    // peers take the UDP port from the HTTPS one, so "any port" must be one
    // number free for both: take a free TCP port, and another when its UDP
    // twin, or the port itself by now, is taken.
    let mut last = io::Error::other("no free port");
    for _ in 0..16 {
        let port = std::net::TcpListener::bind((listen.ip(), 0))?
            .local_addr()?
            .port();
        match spawn_relay((listen.ip(), port).into(), identity).await {
            Ok(relay) => return Ok(relay),
            Err(error) => last = error,
        }
    }
    Err(last)
}

async fn spawn_relay(listen: SocketAddr, identity: &Identity) -> io::Result<RelayHandle> {
    let mut config = ServerConfig::default();
    let mut relay = ServerRelayConfig::new(listen);
    let cert = CertConfig::Manual {
        server_config: identity.server_config(),
    };
    relay.tls = Some(TlsConfig::new(listen, cert));
    // iroh insists on a plain HTTP listener for captive-portal probes; keep
    // it on loopback.
    relay.http_bind_addr = (std::net::Ipv4Addr::LOCALHOST, 0).into();
    config.quic = Some(QuicConfig::new(listen));
    config.relay = Some(relay);
    Ok(RelayHandle(Server::spawn(config).await.map_err(other)?))
}

impl RelayHandle {
    /// The relay's bound HTTPS address.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.0.https_addr().expect("the relay serves https")
    }

    /// The UDP address of QUIC address discovery.
    #[must_use]
    pub fn quic_addr(&self) -> Option<SocketAddr> {
        self.0.quic_addr()
    }

    pub async fn shutdown(self) {
        let _ = self.0.shutdown().await;
    }
}

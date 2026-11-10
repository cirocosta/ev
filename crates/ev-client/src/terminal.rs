//! Dedicated cancellable binary WebSocket connections; no input retries or GUI-thread I/O.
use crate::{Client, Endpoint, Error};
use ev_protocol::terminal::{self as wire, Frame, Input};
use futures_util::{SinkExt, StreamExt};
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

const QUEUED_BYTES: usize = 128 << 10;
struct Pending {
    bytes: Vec<u8>,
    charge: usize,
    budget: Arc<AtomicUsize>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.charge, Ordering::AcqRel);
    }
}
/// Nonblocking ordered input admission. Clones share one sequence and byte budget.
#[derive(Clone)]
pub struct TerminalInput {
    sender: mpsc::Sender<Pending>,
    attachment: Arc<AtomicU64>,
    sequence: Arc<AtomicU64>,
    budget: Arc<AtomicUsize>,
    // a mutex orders concurrent producers without any network work inside it.
    order: Arc<std::sync::Mutex<()>>,
}
impl TerminalInput {
    pub fn send(&self, input: Input) -> Result<(), Error> {
        let _order = self.order.lock().unwrap();
        let attachment = self.attachment.load(Ordering::Acquire);
        if attachment == 0 {
            return Err(Error::Invalid(
                "terminal has not attached; input was not sent".into(),
            ));
        }
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        let bytes = wire::Command {
            attachment,
            sequence,
            input,
        }
        .encode()
        .map_err(|e| Error::Invalid(e.to_string()))?;
        self.budget
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(bytes.len()).filter(|n| *n <= QUEUED_BYTES)
            })
            .map_err(|_| {
                Error::Invalid("terminal input queue is full; input was not sent".into())
            })?;
        self.sender
            .try_send(Pending {
                charge: bytes.len(),
                bytes,
                budget: self.budget.clone(),
            })
            .map_err(|_| {
                Error::Invalid(
                    "terminal disconnected or input queue full; input was not sent".into(),
                )
            })
    }
}
/// Dropping this handle detaches only. Explicit close is a separate HTTP call.
pub struct TerminalConnection {
    pub input: TerminalInput,
    pub frames: async_channel::Receiver<Result<Frame, String>>,
    cancel: CancellationToken,
}
impl Drop for TerminalConnection {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
impl Client {
    pub fn create_terminal(&self, request: &wire::Create) -> Result<wire::Info, Error> {
        let body = serde_json::to_value(request).map_err(|e| Error::Invalid(e.to_string()))?;
        let value = self.request_json_with_timeout(
            "POST",
            "/v1/terminals",
            Some(&body),
            crate::HEAD_TIMEOUT,
        )?;
        serde_json::from_value(value).map_err(|e| Error::Decode(e.to_string()))
    }
    pub fn terminal_info(&self, id: &str) -> Result<wire::Info, Error> {
        let value = self.get_json(&format!("/v1/terminals/{}", crate::escape(id)))?;
        serde_json::from_value(value).map_err(|e| Error::Decode(e.to_string()))
    }
    pub fn close_terminal(&self, id: &str) -> Result<(), Error> {
        self.delete(&format!("/v1/terminals/{}", crate::escape(id)))
            .map(drop)
    }
    /// Starts a lazy background attachment. Reopen never creates a terminal.
    pub fn attach_terminal(&self, id: &str) -> Result<TerminalConnection, Error> {
        if !ev_protocol::is_lower_hex(id, 32) {
            return Err(Error::Invalid("invalid terminal id".into()));
        }
        let request = request(&self.endpoint, &self.id, id)?;
        let (sender, incoming) = mpsc::channel(64);
        let (frames, receiver) = async_channel::bounded(2);
        let cancel = CancellationToken::new();
        let attachment = Arc::new(AtomicU64::new(0));
        let input = TerminalInput {
            sender,
            attachment: attachment.clone(),
            sequence: Arc::default(),
            budget: Arc::default(),
            order: Arc::default(),
        };
        let endpoint = self.endpoint.clone();
        let stopping = cancel.clone();
        let seen = input.clone();
        crate::http::runtime()?.spawn(async move {
            tokio::select! {
                ()=stopping.cancelled()=>{},
                result=async {
                    let stream=tokio::time::timeout(std::time::Duration::from_secs(10),connect(endpoint,request)).await.map_err(|_|"terminal connection timed out".to_owned())??;
                    exchange(stream,incoming,&frames,attachment,&seen).await
                }=>{if let Err(error)=result{tokio::select!{()=stopping.cancelled()=>{},_=frames.send(Err(error))=>{}}}},
            }
        });
        Ok(TerminalConnection {
            input,
            frames: receiver,
            cancel,
        })
    }
}
fn request(
    endpoint: &Endpoint,
    client: &str,
    id: &str,
) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, Error> {
    let origin = match endpoint {
        Endpoint::Socket(_) => "ws://localhost".into(),
        Endpoint::Tcp(address) => format!("ws://{address}"),
        Endpoint::Remote { url, token } => {
            // validate directly constructed endpoints too, before connecting or
            // exposing a bearer. Origin-only URLs intentionally have no prefix.
            Client::remote(url, token, client)?;
            let parsed = url::Url::parse(url).map_err(|e| Error::Invalid(e.to_string()))?;
            format!(
                "{}://{}",
                if parsed.scheme() == "https" {
                    "wss"
                } else {
                    "ws"
                },
                &parsed[url::Position::BeforeHost..url::Position::AfterPort]
            )
        }
    };
    let mut request = format!("{origin}/v1/terminals/{id}/attach")
        .into_client_request()
        .map_err(|e| Error::Invalid(e.to_string()))?;
    request.headers_mut().insert(
        "X-Ev-Client",
        client
            .parse()
            .map_err(|_| Error::Invalid("invalid client header".into()))?,
    );
    if let Endpoint::Remote { token, .. } = endpoint
        && !token.is_empty()
    {
        request.headers_mut().insert(
            "Authorization",
            format!("Bearer {token}")
                .parse()
                .map_err(|_| Error::Invalid("invalid bearer".into()))?,
        );
    }
    Ok(request)
}
trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Socket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<Box<dyn Io>>>;
async fn connect(
    endpoint: Endpoint,
    request: tokio_tungstenite::tungstenite::http::Request<()>,
) -> Result<Socket, String> {
    connect_with(endpoint, request, Some(tls_connector())).await
}
// explicit roots avoid Cargo feature unification adding native trust to WS only.
fn tls_connector() -> tokio_tungstenite::Connector {
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("ring supports default TLS versions")
    .with_root_certificates(roots)
    .with_no_client_auth();
    tokio_tungstenite::Connector::Rustls(Arc::new(config))
}
async fn connect_with(
    endpoint: Endpoint,
    request: tokio_tungstenite::tungstenite::http::Request<()>,
    connector: Option<tokio_tungstenite::Connector>,
) -> Result<Socket, String> {
    let stream: Box<dyn Io> = match endpoint {
        Endpoint::Socket(path) => Box::new(
            tokio::net::UnixStream::connect(path)
                .await
                .map_err(|e| e.to_string())?,
        ),
        Endpoint::Tcp(address) => {
            let stream = tokio::net::TcpStream::connect(address)
                .await
                .map_err(|e| e.to_string())?;
            stream.set_nodelay(true).map_err(|e| e.to_string())?;
            Box::new(stream)
        }
        Endpoint::Remote { url, .. } => {
            let url = url::Url::parse(&url).map_err(|e| e.to_string())?;
            let host = match url.host().ok_or("missing terminal host")? {
                url::Host::Domain(host) => host.to_owned(),
                url::Host::Ipv4(ip) => ip.to_string(),
                url::Host::Ipv6(ip) => ip.to_string(),
            };
            let stream = tokio::net::TcpStream::connect((
                host.as_str(),
                url.port_or_known_default().ok_or("missing terminal port")?,
            ))
            .await
            .map_err(|e| e.to_string())?;
            stream.set_nodelay(true).map_err(|e| e.to_string())?;
            Box::new(stream)
        }
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(wire::MAX_FRAME))
        .max_frame_size(Some(wire::MAX_FRAME))
        .write_buffer_size(0)
        .max_write_buffer_size(wire::MAX_INPUT + 1024);
    // TLS verifies the URI hostname/certificate before the HTTP bearer is sent.
    // This direct connection uses no environment proxy, redirect, retry or fallback.
    tokio_tungstenite::client_async_tls_with_config(request, stream, Some(config), connector)
        .await
        .map(|(ws, _)| ws)
        .map_err(|e| format!("terminal WebSocket: {e}"))
}
async fn exchange(
    ws: Socket,
    mut incoming: mpsc::Receiver<Pending>,
    frames: &async_channel::Sender<Result<Frame, String>>,
    attachment: Arc<AtomicU64>,
    seen: &TerminalInput,
) -> Result<(), String> {
    let (mut writer, mut reader) = ws.split();
    let write = async {
        while let Some(mut pending) = incoming.recv().await {
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                writer.send(Message::Binary(std::mem::take(&mut pending.bytes).into())),
            )
            .await
            .map_err(|_| {
                "terminal input write timed out; delivery is uncertain; not replayed".to_owned()
            })?
            .map_err(|e| {
                format!("terminal input write failed: {e}; delivery is uncertain; not replayed")
            })?;
        }
        Ok::<(), String>(())
    };
    let read = async {
        while let Some(message) = reader.next().await {
            let message = message.map_err(|e| {
                format!(
                    "terminal connection lost: {e}; pending input is uncertain and was not replayed"
                )
            })?;
            match message {
                Message::Binary(bytes) => {
                    let frame = Frame::decode(&bytes).map_err(|e| e.to_string())?;
                    let mut revision = None;
                    match &frame {
                        Frame::State(state) => {
                            let old = attachment.load(Ordering::Acquire);
                            if old != 0 && old != state.attachment {
                                return Err("terminal attachment changed unexpectedly".into());
                            }
                            attachment.store(state.attachment, Ordering::Release);
                            revision = Some(state.revision);
                        }
                        // nothing reads an input acknowledgement; do not
                        // wake the viewer for one.
                        Frame::Ack { .. } => continue,
                        Frame::Exit { .. } | Frame::Error(_) => {}
                    }
                    if matches!(frame, Frame::Exit { .. } | Frame::Error(_)) {
                        // return final status before GUI backpressure can let a
                        // concurrent write failure discard an already-read cause.
                        return Ok(Some(frame));
                    }
                    frames
                        .send(Ok(frame))
                        .await
                        .map_err(|_| "terminal viewer detached".to_owned())?;
                    // reported once the viewer has room for it, so a viewer
                    // that falls behind slows the owner instead of queueing
                    // states. A report lost to a full input queue is covered
                    // by the next one.
                    if let Some(revision) = revision {
                        let _ = seen.send(Input::Seen(revision));
                    }
                }
                Message::Ping(_) | Message::Pong(_) => {}
                Message::Close(_) => break,
                _ => return Err("terminal expected a binary frame".into()),
            }
        }
        Err::<Option<Frame>, String>("terminal detached or controller replaced; pending input is uncertain and was not replayed".into())
    };
    tokio::pin!(read);
    let final_frame = tokio::select! {
        biased;
        result = &mut read => result?,
        result = write => {
            if let Err(write_error) = result {
                // a server refusal may close while input is in flight. Prefer
                // its final reason when readable, without retrying any input.
                match tokio::time::timeout(std::time::Duration::from_secs(2), &mut read).await {
                    Ok(Ok(frame)) => frame,
                    _ => return Err(write_error),
                }
            } else { None }
        }
    };
    if let Some(frame) = final_frame {
        frames
            .send(Ok(frame))
            .await
            .map_err(|_| "terminal viewer detached".to_owned())?;
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            writer.send(Message::Close(None)),
        )
        .await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn endpoints_preserve_origin_and_bearer_without_credentials_in_url() {
        for (endpoint, uri, auth) in [
            (
                Endpoint::Socket("/tmp/test.sock".into()),
                "ws://localhost/v1/terminals/0123/attach",
                None,
            ),
            (
                Endpoint::Tcp("127.0.0.1:42".into()),
                "ws://127.0.0.1:42/v1/terminals/0123/attach",
                None,
            ),
            (
                Endpoint::Remote {
                    url: "https://example.com:444".into(),
                    token: "secret".into(),
                },
                "wss://example.com:444/v1/terminals/0123/attach",
                Some("Bearer secret"),
            ),
        ] {
            let r = request(&endpoint, "test", "0123").unwrap();
            assert_eq!(r.uri().to_string(), uri);
            assert_eq!(
                r.headers()
                    .get("Authorization")
                    .map(|v| v.to_str().unwrap()),
                auth
            );
            assert!(!r.headers().contains_key("Origin"));
        }
        for url in [
            "https://example.com/path",
            "https://user@example.com",
            "https://example.com?x=1",
            "ftp://example.com",
        ] {
            assert!(
                request(
                    &Endpoint::Remote {
                        url: url.into(),
                        token: "secret".into()
                    },
                    "test",
                    "0123"
                )
                .is_err()
            );
        }
    }
    fn tls_fixture() -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![cert.der().clone()],
                rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
            )
            .unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert.der().clone()).unwrap();
        let client = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        (Arc::new(server), Arc::new(client))
    }
    #[test]
    #[allow(clippy::result_large_err)] // tungstenite fixes the handshake callback error type
    fn remote_https_verifies_trust_and_hostname_before_bearer() {
        for mode in 0..3 {
            let (server_config, client_config) = tls_fixture();
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let endpoint = Endpoint::Remote {
                url: format!(
                    "https://{}:{port}",
                    if mode == 2 { "127.0.0.1" } else { "localhost" }
                ),
                token: "test-only-bearer".into(),
            };
            let server = std::thread::spawn(move || {
                let (socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                socket
                    .set_write_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let stream = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(server_config).unwrap(),
                    socket,
                );
                let accepted = tokio_tungstenite::tungstenite::accept_hdr(
                    stream,
                    |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
                     response| {
                        assert_eq!(mode, 0, "TLS must reject before HTTP bearer admission");
                        assert_eq!(
                            request.headers()["Authorization"],
                            "Bearer test-only-bearer"
                        );
                        Ok(response)
                    },
                );
                if mode == 0 {
                    let mut ws = accepted.unwrap();
                    ws.send(Message::Binary(
                        Frame::Ack {
                            attachment: 1,
                            sequence: 2,
                        }
                        .encode()
                        .unwrap()
                        .into(),
                    ))
                    .unwrap();
                } else {
                    assert!(accepted.is_err());
                }
            });
            let request = request(&endpoint, "test", "0123").unwrap();
            let connector = if mode == 1 {
                Some(tls_connector())
            } else {
                Some(tokio_tungstenite::Connector::Rustls(client_config))
            };
            let result = crate::http::runtime()
                .unwrap()
                .block_on(connect_with(endpoint, request, connector));
            if mode == 0 {
                let mut ws = result.unwrap();
                let message = crate::http::runtime()
                    .unwrap()
                    .block_on(ws.next())
                    .unwrap()
                    .unwrap();
                assert!(matches!(message, Message::Binary(_)));
            } else {
                assert!(result.is_err());
            }
            server.join().unwrap();
        }
    }
    #[test]
    fn remote_ipv6_uses_unbracketed_dns_host_and_preserves_uri_brackets() {
        let listener = match std::net::TcpListener::bind("[::1]:0") {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("IPv6 fixture unavailable: {error}");
                return;
            }
        };
        let endpoint = Endpoint::Remote {
            url: format!("http://{}", listener.local_addr().unwrap()),
            token: String::new(),
        };
        let request = request(&endpoint, "test", "0123").unwrap();
        assert!(request.uri().to_string().starts_with("ws://[::1]:"));
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            tokio_tungstenite::tungstenite::accept(socket).unwrap();
        });
        let result = crate::http::runtime()
            .unwrap()
            .block_on(connect(endpoint, request));
        assert!(result.is_ok());
        server.join().unwrap();
    }
    #[test]
    fn input_admission_rejects_oversized_paste_before_queueing() {
        let (sender, mut receiver) = mpsc::channel(4);
        let input = TerminalInput {
            sender,
            attachment: Arc::new(AtomicU64::new(1)),
            sequence: Arc::default(),
            budget: Arc::default(),
            order: Arc::default(),
        };
        assert!(
            input
                .send(Input::Paste("x".repeat(wire::MAX_INPUT + 1)))
                .is_err()
        );
        assert!(receiver.try_recv().is_err());
        assert_eq!(input.budget.load(Ordering::Acquire), 0);
        input.send(Input::Text("first".into())).unwrap();
        input.send(Input::Text("second".into())).unwrap();
        let a = receiver.try_recv().unwrap();
        let b = receiver.try_recv().unwrap();
        assert_eq!(
            wire::Command::decode(&a.bytes).unwrap().sequence + 1,
            wire::Command::decode(&b.bytes).unwrap().sequence
        );
        drop(a);
        drop(b);
        assert_eq!(input.budget.load(Ordering::Acquire), 0);
    }
    #[tokio::test]
    async fn review_decoded_final_refusal_survives_write_failure_and_ui_backpressure() {
        use tokio_tungstenite::{MaybeTlsStream, tungstenite::protocol::Role};
        let (client, server) = tokio::io::duplex(128);
        let ws = WebSocketStream::from_raw_socket(
            MaybeTlsStream::Plain(Box::new(client) as Box<dyn Io>),
            Role::Client,
            None,
        )
        .await;
        let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let (sender, incoming) = mpsc::channel(2);
        let budget = Arc::new(AtomicUsize::new(wire::MAX_INPUT));
        sender
            .send(Pending {
                bytes: vec![1; wire::MAX_INPUT],
                charge: wire::MAX_INPUT,
                budget,
            })
            .await
            .unwrap();
        let (frames, receiver) = async_channel::bounded(1);
        frames
            .send(Ok(Frame::Ack {
                attachment: 1,
                sequence: 0,
            }))
            .await
            .unwrap();
        let (unused, _reports) = mpsc::channel(1);
        let seen = TerminalInput {
            sender: unused,
            attachment: Arc::new(AtomicU64::new(1)),
            sequence: Arc::default(),
            budget: Arc::default(),
            order: Arc::default(),
        };
        let task = tokio::spawn(async move {
            exchange(ws, incoming, &frames, Arc::new(AtomicU64::new(1)), &seen).await
        });
        server
            .send(Message::Binary(
                Frame::Error("budget full; input was not admitted".into())
                    .encode()
                    .unwrap()
                    .into(),
            ))
            .await
            .unwrap();
        drop(server);
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        receiver.recv().await.unwrap().unwrap();
        assert!(
            task.await.unwrap().is_ok(),
            "write failure beat the already-decoded final frame"
        );
        assert!(
            matches!(receiver.recv().await.unwrap().unwrap(),Frame::Error(reason) if reason.contains("not admitted"))
        );
    }
}

//! Shared private-socket and TLS WebSocket dialing for viewer attachments.

use crate::{Client, Endpoint, Error};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::{
    Connector, WebSocketStream,
    tungstenite::{
        client::IntoClientRequest, handshake::client::Response, http::Request,
        protocol::WebSocketConfig,
    },
};

pub(crate) fn request(endpoint: &Endpoint, client: &str, path: &str) -> Result<Request<()>, Error> {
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
    let mut request = format!("{origin}{path}")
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
pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub(crate) type Socket = WebSocketStream<tokio_tungstenite::MaybeTlsStream<Box<dyn Io>>>;

// explicit roots avoid Cargo feature unification adding native trust to WS only.
pub(crate) fn tls_connector() -> tokio_tungstenite::Connector {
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

pub(crate) async fn connect(
    endpoint: Endpoint,
    request: Request<()>,
    config: WebSocketConfig,
    connector: Option<Connector>,
) -> Result<(Socket, Response), String> {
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
            let host = match url.host().ok_or("missing WebSocket host")? {
                url::Host::Domain(host) => host.to_owned(),
                url::Host::Ipv4(ip) => ip.to_string(),
                url::Host::Ipv6(ip) => ip.to_string(),
            };
            let stream = tokio::net::TcpStream::connect((
                host.as_str(),
                url.port_or_known_default()
                    .ok_or("missing WebSocket port")?,
            ))
            .await
            .map_err(|e| e.to_string())?;
            stream.set_nodelay(true).map_err(|e| e.to_string())?;
            Box::new(stream)
        }
    };
    // TLS verifies the hostname and certificate before sending a bearer.
    // No environment proxy, redirects, retries, or other endpoint fallback.
    tokio_tungstenite::client_async_tls_with_config(request, stream, Some(config), connector)
        .await
        .map_err(|error| error.to_string())
}

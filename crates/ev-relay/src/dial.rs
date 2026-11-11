//! Dialing the relay from either end.
use std::io;

use futures_util::StreamExt;
use tokio::net::TcpStream;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Error, Message, protocol::WebSocketConfig},
};

use crate::{MAX_MESSAGE, Stream};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// How long the relay has to answer a dial.
const DIAL: std::time::Duration = std::time::Duration::from_secs(10);

async fn dial(relay: &str, path: &str) -> io::Result<Ws> {
    let host = relay.strip_prefix("http://").ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "only http:// relays are supported",
        )
    })?;
    let url = format!("ws://{}{path}", host.trim_end_matches('/'));
    // no write buffer, so every send reaches the socket as the relay's own do.
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE))
        .write_buffer_size(0);
    // a relay that takes the connection and says nothing must not hold
    // a server's registration, or a client, for good.
    let dialed = tokio::time::timeout(DIAL, connect_async_with_config(url, Some(config), true))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the relay did not answer"))?;
    match dialed {
        Ok((ws, _)) => Ok(ws),
        Err(Error::Http(r)) if r.status() == 404 => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no server is sharing under this link",
        )),
        Err(Error::Http(r)) => Err(io::Error::other(format!("relay answered {}", r.status()))),
        Err(e) => Err(io::Error::other(e)),
    }
}

/// The client side: the stream spliced to a server sharing under `key`.
pub async fn connect(relay: &str, key: &str) -> io::Result<Stream> {
    Ok(Stream::new(
        dial(relay, &format!("/v1/connect/{key}")).await?,
    ))
}

/// The server side: a control socket that announces each client.
pub struct Registration {
    relay: String,
    control: Ws,
}

impl Registration {
    pub async fn open(relay: &str, key: &str) -> io::Result<Self> {
        Ok(Self {
            relay: relay.to_owned(),
            control: dial(relay, &format!("/v1/serve/{key}")).await?,
        })
    }

    /// Waits for the next client and returns its stream. An error means the
    /// control socket ended: the caller opens a new registration. Dropping
    /// the future before it completes loses at most the client being
    /// accepted, whose connect then times out at the relay.
    pub async fn next(&mut self) -> io::Result<Stream> {
        loop {
            // the library answers the relay's pings as it reads.
            let id = match self.control.next().await {
                Some(Ok(Message::Binary(notice))) => incoming(&notice)?,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(_)) | None => return Err(io::ErrorKind::ConnectionAborted.into()),
                Some(Err(e)) => return Err(io::Error::other(e)),
            };
            match dial(&self.relay, &format!("/v1/accept/{id}")).await {
                Ok(ws) => return Ok(Stream::new(ws)),
                // a client that left before the accept is no reason to
                // give up the registration the others come through.
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
}

fn incoming(notice: &[u8]) -> io::Result<String> {
    let value: serde_json::Value = serde_json::from_slice(notice)?;
    // the id goes into a path, so it must be the relay's 32 hex characters.
    match value["incoming"].as_str() {
        Some(id) if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Ok(id.to_owned())
        }
        _ => Err(io::Error::new(io::ErrorKind::InvalidData, "bad notice")),
    }
}

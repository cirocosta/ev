//! A cancellable, non-reconnecting connection to one viewer browser grant.

use crate::{
    Client, Endpoint, Error,
    websocket::{self, Socket},
};
use bytes::Bytes;
use ev_protocol::viewer_browser as wire;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{
    Message,
    http::{HeaderValue, Request},
    protocol::WebSocketConfig,
};
use tokio_util::sync::CancellationToken;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const LIVENESS: Duration = Duration::from_secs(15);

pub struct ViewerBrowserConnection {
    pub events: async_channel::Receiver<Result<wire::ViewerEvent, String>>,
    replies: mpsc::Sender<(u64, wire::Reply)>,
    revoke: CancellationToken,
    stop: CancellationToken,
}

impl ViewerBrowserConnection {
    /// Whether a queued dispatch still belongs to a live connection.
    pub fn accepts_commands(&self) -> bool {
        !self.revoke.is_cancelled() && !self.stop.is_cancelled()
    }

    /// Queue one bounded result. A closing connection cannot take new results.
    pub fn respond(&self, ticket: u64, reply: wire::Reply) -> Result<(), Error> {
        if !self.accepts_commands() {
            return Err(Error::Invalid("browser grant has ended".into()));
        }
        if matches!(&reply, wire::Reply::Screenshot(png) if png.len() > wire::MAX_PNG) {
            return Err(Error::Invalid("browser screenshot is too large".into()));
        }
        self.replies
            .try_send((ticket, reply))
            .map_err(|_| Error::Invalid("browser result queue is unavailable".into()))
    }

    /// Fence local operations first, then request server revocation. Keep this
    /// connection until `Revoked` arrives or report that confirmation was lost.
    pub fn revoke(&self) {
        self.revoke.cancel();
    }
}

impl Drop for ViewerBrowserConnection {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Client {
    /// Begin connecting after local consent for this pane. The transport must
    /// be a private Unix socket (including SSH) or a saved HTTPS origin.
    pub fn attach_viewer_browser(
        &self,
        session: &str,
        allowed_url: &str,
    ) -> Result<ViewerBrowserConnection, Error> {
        let request = request(&self.endpoint, &self.id, session, allowed_url)?;
        let (replies, pending) = mpsc::channel(1);
        let (events, receiver) = async_channel::bounded(3);
        let (stop, revoke) = (CancellationToken::new(), CancellationToken::new());
        let endpoint = self.endpoint.clone();
        let (stopping, revoking) = (stop.clone(), revoke.clone());
        crate::http::runtime()?.spawn(async move {
            let work = async {
                let config = WebSocketConfig::default()
                    .max_message_size(Some(wire::MAX_JSON))
                    .max_frame_size(Some(wire::MAX_JSON))
                    .write_buffer_size(0)
                    .max_write_buffer_size(wire::MAX_REPLY + 1024);
                let connector =
                    matches!(endpoint, Endpoint::Remote { .. }).then(websocket::tls_connector);
                let connect = websocket::connect(endpoint, request, config, connector);
                let (socket, response) = tokio::time::timeout(Duration::from_secs(5), connect)
                    .await
                    .map_err(|_| "browser attachment timed out")?
                    .map_err(|_| "server refused the browser attachment")?;
                let version = wire::Version::negotiate(
                    response
                        .headers()
                        .get_all(wire::VERSION_HEADER)
                        .iter()
                        .map(HeaderValue::as_bytes),
                );
                exchange(socket, pending, &events, &revoking, version).await
            };
            let result = tokio::select! {
                () = stopping.cancelled() => return,
                result = work => result,
            };
            stopping.cancel();
            if let Err(error) = result {
                let _ = events.try_send(Err(error));
            }
        });
        Ok(ViewerBrowserConnection {
            events: receiver,
            replies,
            revoke,
            stop,
        })
    }
}

fn request(
    endpoint: &Endpoint,
    client: &str,
    session: &str,
    allowed_url: &str,
) -> Result<Request<()>, Error> {
    if allowed_url != wire::REVIEW_URL {
        return Err(Error::Invalid(
            "only the bundled viewer browser fixture is available".into(),
        ));
    }
    let path = format!(
        "/v1/sessions/{}/viewer-browser?{}={}",
        crate::escape(session),
        wire::ATTACH_QUERY,
        crate::escape(allowed_url)
    );
    let mut request = websocket::request(endpoint, client, &path)?;
    if matches!(endpoint, Endpoint::Socket(_))
        || (request.uri().scheme_str() == Some("wss")
            && request.headers().contains_key("Authorization"))
    {
        request.headers_mut().insert(
            wire::VERSION_HEADER,
            HeaderValue::from_static(wire::CURRENT_VERSION),
        );
        Ok(request)
    } else {
        Err(Error::Invalid("the viewer browser needs a private Unix socket or a saved HTTPS server with a bearer token".into()))
    }
}

fn text(message: &wire::ViewerMessage) -> Result<Message, String> {
    let text = serde_json::to_string(message).map_err(|_| "invalid browser result")?;
    if text.len() > wire::MAX_JSON {
        return Err("browser result is too large".into());
    }
    Ok(Message::Text(text.into()))
}

fn result_message(
    ticket: u64,
    reply: wire::Reply,
    version: wire::Version,
) -> Result<Message, String> {
    let reply = match version {
        wire::Version::Legacy => reply.into_legacy(),
        wire::Version::Current => reply,
    };
    match reply {
        wire::Reply::Screenshot(png) => {
            let mut bytes = Vec::with_capacity(png.len() + 8);
            bytes.extend(ticket.to_be_bytes());
            bytes.extend_from_slice(&png);
            Ok(Message::Binary(bytes.into()))
        }
        reply => text(&wire::ViewerMessage::Reply { ticket, reply }),
    }
}

async fn send(socket: &mut Socket, message: Message) -> Result<(), String> {
    tokio::time::timeout(IO_TIMEOUT, socket.send(message))
        .await
        .map_err(|_| String::from("browser connection stalled"))?
        .map_err(|_| String::from("browser grant disconnected"))
}

async fn exchange(
    mut socket: Socket,
    mut pending: mpsc::Receiver<(u64, wire::Reply)>,
    events: &async_channel::Sender<Result<wire::ViewerEvent, String>>,
    revoke: &CancellationToken,
    version: wire::Version,
) -> Result<(), String> {
    let mut last_frame = tokio::time::Instant::now();
    let mut ping = tokio::time::interval(LIVENESS / 3);
    let mut revoking = false;
    let revoke_timeout = tokio::time::sleep(Duration::ZERO);
    tokio::pin!(revoke_timeout);
    let mut ready = false;
    loop {
        tokio::select! {
            biased;
            () = revoke.cancelled(), if !revoking => {
                send(&mut socket, text(&wire::ViewerMessage::Revoke)?).await?;
                revoking = true;
                revoke_timeout.as_mut().reset(tokio::time::Instant::now() + IO_TIMEOUT);
            }
            incoming = socket.next() => {
                let Some(Ok(incoming)) = incoming else { return Err("browser grant disconnected".into()); };
                last_frame = tokio::time::Instant::now();
                match incoming {
                    Message::Text(text) => {
                        let event = serde_json::from_str::<wire::ViewerEvent>(&text).map_err(|_| "invalid browser grant event")?;
                        match event {
                            wire::ViewerEvent::Ready { ref target } if !ready && ev_protocol::is_lower_hex(target, 32) => ready = true,
                            wire::ViewerEvent::Dispatch(_) if revoking => continue,
                            wire::ViewerEvent::Dispatch(dispatch) if ready && !version.supports(&dispatch.command) => {
                                send(&mut socket, result_message(dispatch.ticket, wire::Reply::Failed {
                                    outcome: wire::Outcome::NotDispatched,
                                }, version)?).await?;
                                continue;
                            }
                            wire::ViewerEvent::Dispatch(_) if ready => (),
                            wire::ViewerEvent::Revoked if revoking => {
                                let _ = events.try_send(Ok(event));
                                return Ok(());
                            }
                            _ => return Err("unexpected browser grant event".into()),
                        }
                        events.try_send(Ok(event)).map_err(|_| "browser pane is not taking events")?;
                    }
                    Message::Close(reason) => return Err(reason.map_or_else(|| "browser grant disconnected".into(), |reason| reason.reason.to_string())),
                    Message::Ping(_) | Message::Pong(_) => (),
                    _ => return Err("invalid browser grant message".into()),
                }
            }
            () = &mut revoke_timeout, if revoking => return Err("browser grant revocation was not confirmed".into()),
            reply = pending.recv(), if ready && !revoking => {
                let Some((ticket, reply)) = reply else { return Ok(()); };
                send(&mut socket, result_message(ticket, reply, version)?).await?;
            }
            _ = ping.tick() => {
                if last_frame.elapsed() >= LIVENESS {
                    return Err("browser grant disconnected".into());
                }
                send(&mut socket, Message::Ping(Bytes::new())).await?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    async fn receive_text<T>(websocket: &mut tokio_tungstenite::WebSocketStream<T>) -> Value
    where
        T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match websocket.next().await.unwrap().unwrap() {
                    Message::Text(text) => return serde_json::from_str(&text).unwrap(),
                    Message::Ping(_) | Message::Pong(_) => (),
                    other => panic!("unexpected WebSocket response: {other:?}"),
                }
            }
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn new_viewer_keeps_the_legacy_server_connection() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("browser.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let target = "0123456789abcdef0123456789abcdef";
        let (snapshot_received, checked) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            // A legacy server makes no version selection.
            let mut websocket = tokio_tungstenite::accept_async(stream).await.unwrap();
            for (event, expected) in [
                (json!({"type":"ready","target":target}), None),
                (
                    json!({"type":"dispatch","ticket":1,"command":{"action":"scroll","document":7,"direction":"down","amount":12}}),
                    Some(
                        json!({"type":"reply","ticket":1,"reply":{"type":"changed","document":7}}),
                    ),
                ),
                (
                    json!({"type":"dispatch","ticket":2,"command":{"action":"snapshot"}}),
                    Some(
                        json!({"type":"reply","ticket":2,"reply":{"type":"snapshot","document":7,"text":"still connected","elements":[]}}),
                    ),
                ),
            ] {
                websocket
                    .send(Message::Text(event.to_string().into()))
                    .await
                    .unwrap();
                if let Some(expected) = expected {
                    assert_eq!(receive_text(&mut websocket).await, expected);
                }
            }
            snapshot_received.send(()).unwrap();
            assert_eq!(receive_text(&mut websocket).await, json!({"type":"revoke"}));
            websocket
                .send(Message::Text(r#"{"type":"revoked"}"#.into()))
                .await
                .unwrap();
        });
        let viewer = Client::new(Endpoint::Socket(socket), "compat-viewer")
            .attach_viewer_browser("session", wire::REVIEW_URL)
            .unwrap();
        let next = || async {
            tokio::time::timeout(Duration::from_secs(5), viewer.events.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        };
        assert_eq!(
            next().await,
            wire::ViewerEvent::Ready {
                target: target.into()
            }
        );
        let wire::ViewerEvent::Dispatch(scroll) = next().await else {
            panic!("missing scroll");
        };
        viewer
            .respond(
                scroll.ticket,
                wire::Reply::Scrolled {
                    document: 7,
                    moved: false,
                },
            )
            .unwrap();
        let wire::ViewerEvent::Dispatch(snapshot) = next().await else {
            panic!("missing snapshot");
        };
        viewer
            .respond(
                snapshot.ticket,
                wire::Reply::Snapshot {
                    document: 7,
                    text: "still connected".into(),
                    elements: Vec::new(),
                },
            )
            .unwrap();
        checked.await.unwrap();
        viewer.revoke();
        assert_eq!(next().await, wire::ViewerEvent::Revoked);
        server.await.unwrap();
    }

    #[test]
    fn legacy_viewer_messages_never_encode_new_tab_replies() {
        let Message::Text(text) = result_message(
            2,
            wire::Reply::Failed {
                outcome: wire::Outcome::LastTab,
            },
            wire::Version::Legacy,
        )
        .unwrap() else {
            panic!("expected JSON reply");
        };
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap(),
            json!({"type":"reply","ticket":2,"reply":{"type":"failed","outcome":"unknown"}})
        );
    }

    #[test]
    fn remote_viewer_requires_wss_and_server_credentials() {
        let url = "https://example.invalid:444";
        let endpoint = Client::remote(url, "bearer", "desk").unwrap().endpoint;
        let request = request(&endpoint, "desk", "session", wire::REVIEW_URL).unwrap();
        assert_eq!(request.uri().scheme_str(), Some("wss"));
        assert_eq!(
            request.uri().authority().unwrap().as_str(),
            "example.invalid:444"
        );
        assert_eq!(request.headers()["Authorization"], "Bearer bearer");
        assert_eq!(
            request.headers()[wire::VERSION_HEADER],
            wire::CURRENT_VERSION
        );
        assert!(!request.headers().contains_key("Origin"));
        for endpoint in [
            Endpoint::Tcp("100.64.1.2:7448".into()),
            Client::remote("http://example.invalid", "bearer", "desk")
                .unwrap()
                .endpoint,
            Client::remote(url, "", "desk").unwrap().endpoint,
        ] {
            assert!(super::request(&endpoint, "desk", "session", wire::REVIEW_URL).is_err());
        }
    }
}

//! Viewer-owned browser grants ride the existing authenticated listeners.

use crate::{
    ServerError,
    auth::Admission,
    routes::{Call, Pending},
};
use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, Request},
    response::Response,
};
use ev_protocol::viewer_browser as wire;
use ev_session::ViewerBrowserAttachment;
use futures_util::{SinkExt, StreamExt};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::Semaphore,
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        self, Message,
        protocol::{Role, WebSocketConfig},
    },
};
use tokio_util::task::TaskTracker;

const LIVENESS: Duration = Duration::from_secs(15);
const SEND_LIMIT: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests;

pub(crate) struct Connections {
    permits: Arc<Semaphore>,
    pub(crate) tasks: TaskTracker,
}

impl Default for Connections {
    fn default() -> Self {
        Self {
            permits: Arc::new(Semaphore::new(16)),
            tasks: TaskTracker::new(),
        }
    }
}

pub(crate) fn attach(mut call: Call) -> Pending {
    Box::pin(async move {
        if !matches!(
            call.admission,
            Admission::TrustedUnix | Admission::LoopbackBearer
        ) {
            return Err(ServerError::forbidden(
                "the viewer browser requires a private Unix socket or an HTTPS frontend on the loopback API listener",
            ));
        }
        if call.query(wire::ATTACH_QUERY) != wire::REVIEW_URL {
            return Err(ServerError::invalid(
                "only the bundled viewer browser fixture is available",
            ));
        }
        let mut request = Request::new(());
        *request.headers_mut() = call.headers;
        // Reject page-initiated handshakes here too, including requests on a
        // trusted listener through an unexpected intermediary.
        if request.headers().contains_key("Origin")
            || request.headers().contains_key("Sec-Fetch-Site")
        {
            return Err(ServerError::forbidden("browser page requests are refused"));
        }
        let version = wire::Version::negotiate(
            request
                .headers()
                .get_all(wire::VERSION_HEADER)
                .iter()
                .map(HeaderValue::as_bytes),
        );
        let mut handshake = tungstenite::handshake::server::create_response(&request)
            .map_err(|_| ServerError::invalid("invalid viewer browser WebSocket handshake"))?;
        if version == wire::Version::Current {
            handshake.headers_mut().insert(
                wire::VERSION_HEADER,
                HeaderValue::from_static(wire::CURRENT_VERSION),
            );
        }
        let permit = call
            .app
            .viewer_browsers
            .permits
            .clone()
            .try_acquire_owned()
            .map_err(|_| ServerError::conflict("viewer browser connection limit reached"))?;
        let upgrade = call
            .upgrade
            .take()
            .ok_or_else(|| ServerError::invalid("viewer browser requires an HTTP/1 upgrade"))?;
        let session = call.params.remove(0);
        let client = call.client;
        let sessions = call.app.sessions.clone();
        let stop = call.app.shutdown.subscribe();
        call.app.viewer_browsers.tasks.spawn(async move {
            let _permit = permit;
            tokio::select! {
                () = crate::wait_shutdown(stop) => {},
                () = upgraded(upgrade, sessions, session, client, version) => {},
            }
        });
        let (head, ()) = handshake.into_parts();
        Ok(Response::from_parts(head, Body::empty()))
    })
}

async fn upgraded(
    upgrade: hyper::upgrade::OnUpgrade,
    sessions: Arc<ev_session::Manager>,
    session: String,
    client: String,
    version: wire::Version,
) {
    let Ok(Ok(io)) = tokio::time::timeout(Duration::from_secs(5), upgrade).await else {
        return;
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(wire::MAX_REPLY))
        .max_frame_size(Some(wire::MAX_REPLY))
        .write_buffer_size(0)
        .max_write_buffer_size(wire::MAX_JSON + 1024);
    let mut socket = WebSocketStream::from_raw_socket(
        hyper_util::rt::TokioIo::new(io),
        Role::Server,
        Some(config),
    )
    .await;
    // Reading a dormant session may require I/O. A cancelled upgrade's result
    // loses the attachment handle and cannot leave an active grant behind.
    let attachment = tokio::task::spawn_blocking(move || {
        sessions
            .get(&session)?
            .attach_viewer_browser(&client, version)
    })
    .await;
    match attachment {
        Ok(Ok(attachment)) => exchange(socket, attachment).await,
        Ok(Err(error)) => {
            // A grant is live only after Ready. Never carry session or browser data here.
            use tungstenite::protocol::frame::coding::CloseCode;
            let reason = if error.code == ev_session::ErrorCode::NotController {
                "another client controls this session"
            } else {
                "session unavailable or already has a browser grant"
            };
            let close = Message::Close(Some(tungstenite::protocol::CloseFrame {
                code: CloseCode::Policy,
                reason: reason.into(),
            }));
            let _ = tokio::time::timeout(SEND_LIMIT, socket.send(close)).await;
        }
        Err(_) => (),
    }
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    event: &wire::ViewerEvent,
) -> bool {
    let Ok(text) = serde_json::to_string(event) else {
        return false;
    };
    matches!(
        tokio::time::timeout(SEND_LIMIT, socket.send(Message::Text(text.into()))).await,
        Ok(Ok(()))
    )
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut socket: WebSocketStream<S>,
    mut attachment: ViewerBrowserAttachment,
) {
    let ready = wire::ViewerEvent::Ready {
        target: attachment.target().to_owned(),
    };
    if !send(&mut socket, &ready).await {
        return;
    }
    let ended = attachment.ended();
    tokio::pin!(ended);
    let mut liveness = tokio::time::interval(LIVENESS / 3);
    let mut last_frame = tokio::time::Instant::now();
    loop {
        tokio::select! {
            biased;
            () = &mut ended => return,
            incoming = socket.next() => {
                let Some(Ok(incoming)) = incoming else { return; };
                last_frame = tokio::time::Instant::now();
                match incoming {
                    Message::Text(text) if text.len() <= wire::MAX_JSON => {
                        match serde_json::from_str::<wire::ViewerMessage>(&text) {
                            Ok(wire::ViewerMessage::Revoke) => {
                                attachment.revoke();
                                send(&mut socket, &wire::ViewerEvent::Revoked).await;
                                return;
                            }
                            Ok(wire::ViewerMessage::Reply { ticket, reply }) => attachment.reply(ticket, reply),
                            Err(_) => return,
                        }
                    }
                    Message::Binary(bytes) if bytes.len() >= 8 => {
                        let ticket = u64::from_be_bytes(bytes[..8].try_into().unwrap());
                        attachment.reply(ticket, wire::Reply::Screenshot(Arc::from(&bytes[8..])));
                    }
                    Message::Ping(_) | Message::Pong(_) => (),
                    _ => return,
                }
            }
            command = attachment.commands.recv() => {
                let Some(command) = command else { return; };
                if attachment.dispatching(command.ticket) && !send(&mut socket, &wire::ViewerEvent::Dispatch(command)).await {
                    return;
                }
            }
            _ = liveness.tick() => {
                if last_frame.elapsed() >= LIVENESS || !matches!(tokio::time::timeout(SEND_LIMIT, socket.send(Message::Ping(Bytes::new()))).await, Ok(Ok(()))) {
                    return;
                }
            }
        }
    }
}

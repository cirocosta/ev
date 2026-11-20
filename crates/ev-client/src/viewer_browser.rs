//! A cancellable, non-reconnecting connection to one viewer browser grant.

use crate::{Client, Endpoint, Error};
use ev_protocol::viewer_browser as wire;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio::{net::UnixStream, sync::mpsc};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use tokio_util::sync::CancellationToken;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const LIVENESS: Duration = Duration::from_secs(15);

pub struct ViewerBrowserConnection {
    pub events: async_channel::Receiver<Result<wire::ViewerEvent, String>>,
    replies: mpsc::Sender<Message>,
    revoke: CancellationToken,
    stop: CancellationToken,
}

impl ViewerBrowserConnection {
    /// Queue one bounded result. A closing connection cannot take new results.
    pub fn respond(&self, ticket: u64, reply: wire::Reply) -> Result<(), Error> {
        if self.revoke.is_cancelled() || self.stop.is_cancelled() {
            return Err(Error::Invalid("browser grant has ended".into()));
        }
        let message = match reply {
            wire::Reply::Screenshot(png) if png.len() <= wire::MAX_PNG => {
                let mut bytes = Vec::with_capacity(png.len() + 8);
                bytes.extend(ticket.to_be_bytes());
                bytes.extend(png);
                Message::Binary(bytes.into())
            }
            wire::Reply::Screenshot(_) => {
                return Err(Error::Invalid("browser screenshot is too large".into()));
            }
            reply => text(&wire::ViewerMessage::Reply { ticket, reply }).map_err(Error::Invalid)?,
        };
        self.replies
            .try_send(message)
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
    /// Begin connecting after local consent for this pane. This is a private
    /// Unix transport prototype, so an unsupported machine is refused.
    pub fn attach_viewer_browser(
        &self,
        session: &str,
        allowed_url: &str,
    ) -> Result<ViewerBrowserConnection, Error> {
        let Endpoint::Socket(path) = &self.endpoint else {
            return Err(Error::Invalid(
                "the viewer browser is available on the local machine only".into(),
            ));
        };
        if allowed_url != wire::REVIEW_URL {
            return Err(Error::Invalid(
                "only the bundled viewer browser fixture is available".into(),
            ));
        }
        let uri = format!(
            "ws://localhost/v1/sessions/{}/viewer-browser?{}={}",
            crate::escape(session),
            wire::ATTACH_QUERY,
            crate::escape(allowed_url)
        );
        let mut request = uri
            .into_client_request()
            .map_err(|_| Error::Invalid("invalid browser attachment address".into()))?;
        request.headers_mut().insert(
            "X-Ev-Client",
            self.id
                .parse()
                .map_err(|_| Error::Invalid("invalid client header".into()))?,
        );
        let (replies, pending) = mpsc::channel(1);
        let (events, receiver) = async_channel::bounded(3);
        let (stop, revoke) = (CancellationToken::new(), CancellationToken::new());
        let path = path.clone();
        let (stopping, revoking) = (stop.clone(), revoke.clone());
        crate::http::runtime()?.spawn(async move {
            let work = async {
                let config = WebSocketConfig::default()
                    .max_message_size(Some(wire::MAX_JSON))
                    .max_frame_size(Some(wire::MAX_JSON))
                    .write_buffer_size(0)
                    .max_write_buffer_size(wire::MAX_REPLY + 1024);
                let connect = async {
                    let stream = UnixStream::connect(path).await.map_err(|_| "could not reach the browser grant service")?;
                    tokio_tungstenite::client_async_with_config(request, stream, Some(config)).await
                        .map_err(|_| "server refused the browser attachment")
                };
                let (socket, _) = tokio::time::timeout(Duration::from_secs(5), connect).await.map_err(|_| "browser attachment timed out")??;
                exchange(socket, pending, &events, &revoking).await
            };
            tokio::select! {
                () = stopping.cancelled() => {},
                result = work => if let Err(error) = result { let _ = events.try_send(Err(error)); },
            }
            stopping.cancel();
        });
        Ok(ViewerBrowserConnection {
            events: receiver,
            replies,
            revoke,
            stop,
        })
    }
}

fn text(message: &wire::ViewerMessage) -> Result<Message, String> {
    let text = serde_json::to_string(message).map_err(|_| "invalid browser result")?;
    if text.len() > wire::MAX_JSON {
        return Err("browser result is too large".into());
    }
    Ok(Message::Text(text.into()))
}

async fn send(socket: &mut WebSocketStream<UnixStream>, message: Message) -> Result<(), String> {
    tokio::time::timeout(IO_TIMEOUT, socket.send(message))
        .await
        .map_err(|_| String::from("browser connection stalled"))?
        .map_err(|_| String::from("browser grant disconnected"))
}

async fn exchange(
    mut socket: WebSocketStream<UnixStream>,
    mut pending: mpsc::Receiver<Message>,
    events: &async_channel::Sender<Result<wire::ViewerEvent, String>>,
    revoke: &CancellationToken,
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
            message = pending.recv(), if ready && !revoking => {
                let Some(message) = message else { return Ok(()); };
                send(&mut socket, message).await?;
            }
            _ = ping.tick() => {
                if last_frame.elapsed() >= LIVENESS {
                    return Err("browser grant disconnected".into());
                }
                send(&mut socket, Message::Ping(Default::default())).await?;
            }
        }
    }
}

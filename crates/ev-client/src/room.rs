//! One native voice admission on the server that owns the open session.
use ev_protocol::voice_room::{self as wire, Packet};
use futures_util::{Sink, SinkExt as _, Stream, StreamExt as _};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{Message, protocol::WebSocketConfig};

use crate::{Client, Error, Transport, VoiceLine, escape, refusal, websocket};

const HEADER: &str = "X-Ev-Voice-Attempt";
const RELEASE: &str = "voice-room-release-by-attempt-v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    Mute,
    Unmute,
    Interrupt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Connecting,
    Ready,
    Listening,
    Speaking,
    Muted,
    Ending,
    Ended,
    Error,
}

#[derive(Clone, Deserialize)]
pub struct Snapshot {
    attempt: String,
    room: String,
    generation: u64,
    pub state: Status,
    pub muted: bool,
    pub epoch: u64,
    pub capture_epoch: u64,
    pub revision: Option<u64>,
    pub error: Option<String>,
    pub cause: Option<String>,
    pub transcripts: Vec<VoiceLine>,
}

impl Snapshot {
    pub fn room(&self) -> &str {
        &self.room
    }
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[derive(Deserialize)]
struct Unchanged {
    unchanged: bool,
}

/// The attempt and attachment stay pinned through release, even if discovery changes.
pub struct Attempt {
    client: Client,
    transport: Transport,
    base: String,
    id: String,
}

impl Attempt {
    pub fn new(client: Client, session: &str) -> Result<Self, Error> {
        Ok(Self {
            transport: client.transport()?,
            client,
            base: format!("/v1/sessions/{}/voice/rooms", escape(session)),
            id: uuid::Uuid::new_v4().to_string(),
        })
    }

    pub async fn check(&self) -> Result<(), Error> {
        let info = self.transport.info().await?;
        if [wire::CAPABILITY, wire::JOURNAL_IDENTITY, RELEASE]
            .iter()
            .all(|cap| info.capabilities.iter().any(|c| c == cap))
        {
            Ok(())
        } else {
            Err(Error::Invalid(
                "Update ev on this session's machine to use Live Voice.".into(),
            ))
        }
    }

    /// Check configuration on the pinned destination without opening a room.
    pub async fn availability(&self) -> Result<wire::Availability, Error> {
        self.check().await?;
        let r = self.exchange(Method::GET, "", None).await?;
        match r.status {
            200 => serde_json::from_slice(&r.body)
                .map_err(|_| Error::Decode("invalid voice availability response".into())),
            404 | 405 => Err(Error::Invalid(
                "Cannot check Live Voice here. Check that the session is open and ev is up to date.".into(),
            )),
            _ => Err(refusal(r.status, &r.body)),
        }
    }

    async fn exchange(
        &self,
        method: Method,
        suffix: &str,
        body: Option<Value>,
    ) -> Result<crate::shared::Reply, Error> {
        let mut req = self
            .transport
            .request(method.clone(), &format!("{}{suffix}", self.base))
            .header(HEADER, &self.id);
        if let Some(body) = body {
            req = req
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        let timeout = if method == Method::DELETE { 30 } else { 8 };
        self.transport
            .exchange_within(req, 2 << 20, Duration::from_secs(timeout))
            .await
    }

    fn snapshot(&self, body: &[u8], prior: Option<&Snapshot>) -> Result<Snapshot, Error> {
        let s: Snapshot = serde_json::from_slice(body)
            .map_err(|_| Error::Decode("invalid voice room snapshot".into()))?;
        if s.attempt != self.id
            || s.generation == 0
            || s.epoch == 0
            || s.room.is_empty()
            || matches!(s.room.as_str(), "." | "..")
            || prior.is_some_and(|p| p.generation != s.generation || p.room != s.room)
        {
            return Err(Error::Decode("voice room identity changed".into()));
        }
        Ok(s)
    }

    fn owns(&self, room: &Snapshot) -> Result<(), Error> {
        if room.attempt == self.id {
            Ok(())
        } else {
            Err(Error::Invalid(
                "Voice room belongs to another attempt.".into(),
            ))
        }
    }

    pub async fn open(&self) -> Result<Snapshot, Error> {
        let r = self
            .exchange(
                Method::POST,
                "",
                Some(json!({"attempt":self.id,"version":wire::VERSION,"format":wire::FORMAT})),
            )
            .await?;
        if r.status != 200 {
            return Err(refusal(r.status, &r.body));
        }
        self.snapshot(&r.body, None)
    }

    pub async fn status(&self, prior: &Snapshot) -> Result<Option<Snapshot>, Error> {
        self.read_status(prior, prior.revision).await
    }

    pub async fn fresh_status(&self, prior: &Snapshot) -> Result<Snapshot, Error> {
        self.read_status(prior, None)
            .await?
            .ok_or_else(|| Error::Decode("missing voice room snapshot".into()))
    }

    async fn read_status(
        &self,
        prior: &Snapshot,
        since: Option<u64>,
    ) -> Result<Option<Snapshot>, Error> {
        self.owns(prior)?;
        let mut suffix = format!("/{}", escape(&prior.room));
        if let Some(revision) = since {
            use std::fmt::Write as _;
            let _ = write!(suffix, "?since={revision}");
        }
        let r = self.exchange(Method::GET, &suffix, None).await?;
        if r.status != 200 {
            return Err(refusal(r.status, &r.body));
        }
        if since.is_some()
            && serde_json::from_slice::<Unchanged>(&r.body).is_ok_and(|u| u.unchanged)
        {
            return Ok(None);
        }
        self.snapshot(&r.body, Some(prior)).map(Some)
    }

    pub async fn control(&self, prior: &Snapshot, action: Control) -> Result<Snapshot, Error> {
        self.owns(prior)?;
        let suffix = format!("/{}/control", escape(&prior.room));
        let r = self
            .exchange(
                Method::POST,
                &suffix,
                Some(json!({"generation":prior.generation,"action":action})),
            )
            .await?;
        if r.status != 200 {
            return Err(refusal(r.status, &r.body));
        }
        self.snapshot(&r.body, Some(prior))
    }

    pub async fn release(&self, room: Option<&Snapshot>) -> Result<(), Error> {
        if let Some(snapshot) = room {
            self.owns(snapshot)?;
        }
        let suffix = room.map_or_else(String::new, |r| {
            format!("/{}?generation={}", escape(&r.room), r.generation)
        });
        let r = self.exchange(Method::DELETE, &suffix, None).await?;
        if r.status == 204 || (room.is_some() && r.status == 404) {
            Ok(())
        } else {
            Err(refusal(r.status, &r.body))
        }
    }

    pub async fn media(&self, room: &Snapshot) -> Result<Media, Error> {
        self.owns(room)?;
        let path = format!(
            "{}/{}/media?generation={}",
            self.base,
            escape(&room.room),
            room.generation
        );
        let mut req = websocket::request(self.client.endpoint(), self.client.id(), &path)?;
        req.headers_mut()
            .insert(HEADER, self.id.parse().expect("UUID is a header value"));
        let config = WebSocketConfig::default()
            .max_frame_size(Some(wire::PACKET_BYTES))
            .max_message_size(Some(wire::PACKET_BYTES))
            .write_buffer_size(0)
            .max_write_buffer_size(4096);
        let connect = websocket::connect(
            self.client.endpoint().clone(),
            req,
            config,
            Some(websocket::tls_connector()),
        );
        let (socket, _) = tokio::time::timeout(Duration::from_secs(8), connect)
            .await
            .map_err(|_| Error::Invalid("voice media connection timed out".into()))?
            .map_err(Error::Invalid)?;
        Ok(Media::from(socket))
    }
}

type SocketError = tokio_tungstenite::tungstenite::Error;

trait MediaSocket:
    Stream<Item = Result<Message, SocketError>> + Sink<Message, Error = SocketError> + Unpin + Send
{
}
impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> MediaSocket
    for tokio_tungstenite::WebSocketStream<S>
{
}

type Connection = std::sync::Mutex<Box<dyn MediaSocket>>;
pub struct Media(Connection);

impl<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static>
    From<tokio_tungstenite::WebSocketStream<S>> for Media
{
    fn from(socket: tokio_tungstenite::WebSocketStream<S>) -> Self {
        Self(std::sync::Mutex::new(Box::new(socket)))
    }
}

pub struct Playback<'a>(&'a Connection);
pub struct Capture<'a>(&'a Connection);
pub struct ReadyCapture<'a>(&'a Connection);

impl Media {
    /// Both halves borrow this attempt. Hold the socket only for one nonblocking poll.
    pub fn split(&mut self) -> (Playback<'_>, Capture<'_>) {
        (Playback(&self.0), Capture(&self.0))
    }

    /// Flush a normal close before releasing the room over HTTP.
    pub async fn close(&mut self) {
        let socket = self.0.get_mut().expect("voice socket mutex");
        let _ = tokio::time::timeout(
            Duration::from_millis(250),
            socket.send(Message::Close(None)),
        )
        .await;
    }

    pub async fn capture(&mut self, packet: Packet<'_>) -> Result<(), String> {
        let (_, mut writer) = self.split();
        writer.ready().await?.start(&packet)?;
        writer.flush().await
    }

    pub async fn receive(&mut self) -> Result<Option<bytes::Bytes>, String> {
        self.split().0.receive().await
    }
}
impl ReadyCapture<'_> {
    /// Submit under the caller's microphone gate. Flush before submitting again.
    /// Once committed to the websocket, a partially written frame cannot be withdrawn.
    pub fn start(self, packet: &Packet<'_>) -> Result<(), String> {
        self.0
            .lock()
            .expect("voice socket mutex")
            .start_send_unpin(Message::Binary(packet.encode().into()))
            .map_err(|e| e.to_string())
    }
}

impl Capture<'_> {
    pub async fn ready(&mut self) -> Result<ReadyCapture<'_>, String> {
        self.wait(|socket, cx| socket.poll_ready_unpin(cx)).await?;
        Ok(ReadyCapture(self.0))
    }

    pub async fn flush(&mut self) -> Result<(), String> {
        self.wait(|socket, cx| socket.poll_flush_unpin(cx)).await
    }

    async fn wait(
        &mut self,
        poll: impl Fn(
            &mut dyn MediaSocket,
            &mut std::task::Context<'_>,
        ) -> std::task::Poll<Result<(), SocketError>>,
    ) -> Result<(), String> {
        let operation = std::future::poll_fn(|cx| {
            let mut socket = self.0.lock().expect("voice socket mutex");
            poll(&mut **socket, cx)
        });
        tokio::time::timeout(Duration::from_millis(250), operation)
            .await
            .map_err(|_| "voice capture stalled".to_owned())?
            .map_err(|e| e.to_string())
    }
}
impl Playback<'_> {
    /// A normal peer close ends the call. An unframed disconnect interrupts it.
    pub async fn receive(&mut self) -> Result<Option<bytes::Bytes>, String> {
        use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
        loop {
            let message = std::future::poll_fn(|cx| {
                self.0
                    .lock()
                    .expect("voice socket mutex")
                    .poll_next_unpin(cx)
            })
            .await;
            match message {
                Some(Ok(Message::Binary(data))) if Packet::decode(&data).is_some() => {
                    return Ok(Some(data));
                }
                // tungstenite retries its automatic pong on each read poll, including
                // write-ready wakes, and continues reading when the pong would block.
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Ok(Message::Close(Some(frame)))) if frame.code == CloseCode::Normal => {
                    return Ok(None);
                }
                Some(Ok(Message::Close(Some(frame)))) if !frame.reason.is_empty() => {
                    return Err(frame.reason.to_string());
                }
                Some(Ok(Message::Close(_))) | None => {
                    return Err("Voice media connection closed.".into());
                }
                Some(Err(e)) => return Err(e.to_string()),
                _ => return Err("Invalid voice media packet.".into()),
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn uncertain_admission_requires_release_receipt_on_original_route() {
        let (transport, mut requests, task) = crate::scripted::serve(vec![
            crate::scripted::refused("404 Not Found", "{}"),
            crate::scripted::refused("204 No Content", ""),
        ])
        .await;
        let client = Client::new(crate::Endpoint::Tcp("localhost:1".into()), "test");
        let mut a = Attempt::new(client, "session").unwrap();
        a.transport = transport;
        assert!(a.release(None).await.is_err());
        assert!(a.release(None).await.is_ok());
        for _ in 0..2 {
            let r = requests.recv().await.unwrap();
            assert!(
                r.head
                    .starts_with("DELETE /v1/sessions/session/voice/rooms ")
            );
            assert!(
                r.head
                    .to_lowercase()
                    .contains(&format!("x-ev-voice-attempt: {}", a.id))
            );
        }
        task.await.unwrap();
    }
}

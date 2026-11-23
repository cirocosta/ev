//! Session-scoped authority for remote live voice. PCM never enters HTTP control.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::IntoResponse,
};
use ev_protocol::voice_room::{FORMAT, PACKET_BYTES, Packet, VERSION};
use ev_voice::{
    Error,
    media::{Captured, Opened, Port},
    owner::{Control, VoiceOwner},
};
use futures_util::{SinkExt as _, StreamExt as _};
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq as _;
use tokio::sync::mpsc;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        self, Message,
        protocol::{Role, WebSocketConfig},
    },
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::Service;

#[cfg(test)]
mod tests;
use crate::{
    error::ServerError,
    routes::{Call, Pending, json_response},
};

const JOIN: Duration = Duration::from_secs(10);
const MAX_ROOMS: usize = 4;
const RECEIPTS: usize = 64;
const MAX_AGE: Duration = Duration::from_millis(160);
const WRITE: Duration = Duration::from_millis(250);
const QUEUE: usize = 4;
// floor indication is a level heuristic, not voice activity detection.
const ACTIVE_LEVEL: f64 = 0.003;

#[derive(Default)]
pub(super) struct Rooms {
    pub tasks: TaskTracker,
    admissions: Mutex<VecDeque<Arc<Room>>>,
}
impl Rooms {
    pub fn busy(&self, session: &str) -> bool {
        self.admissions
            .lock()
            .unwrap()
            .iter()
            .any(|room| room.session == session && room.running())
    }
    fn seal(&self) {
        let admissions = self.admissions.lock().unwrap();
        self.tasks.close();
        for room in &*admissions {
            room.stop.cancel();
        }
    }
    pub async fn close(&self) {
        self.seal();
        self.tasks.wait().await;
    }
    fn find(&self, call: &Call) -> Result<Arc<Room>, ServerError> {
        let secret = call
            .headers
            .get("X-Ev-Voice-Attempt")
            .map_or(&[][..], |h| h.as_bytes());
        self.admissions
            .lock()
            .unwrap()
            .iter()
            .find(|room| {
                room.id == call.param(1)
                    && room.session == call.param(0)
                    && room.client == call.client
                    && bool::from(room.attempt.as_bytes().ct_eq(secret))
            })
            .cloned()
            .ok_or_else(|| ServerError::not_found("voice room not found"))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    attempt: String,
    version: u32,
    format: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Action {
    generation: u64,
    action: String,
}

struct Room {
    id: String,
    attempt: String,
    generation: u64,
    session: String,
    client: String,
    admitted: Instant,
    stop: CancellationToken,
    released: CancellationToken,
    attached: tokio::sync::Notify,
    state: Mutex<State>,
    media: Arc<Media>,
}
#[derive(Default)]
struct State {
    owner: Option<Arc<VoiceOwner>>,
    error: Option<String>,
    reserved: bool,
    online: bool,
    transcripts: VecDeque<Value>,
}
impl Room {
    fn running(&self) -> bool {
        !self.released.is_cancelled()
    }
    fn check(&self, generation: u64) -> Result<(), ServerError> {
        if generation == self.generation {
            Ok(())
        } else {
            Err(ServerError::conflict("stale voice room generation"))
        }
    }
    fn fail(&self, error: impl Into<String>) {
        let mut state = self.state.lock().unwrap();
        if !self.stop.is_cancelled() && self.running() {
            state.error = Some(error.into());
            self.stop.cancel();
        }
    }
    fn snapshot(&self) -> Value {
        let state = self.state.lock().unwrap();
        let media = self.media.state.lock().unwrap();
        let running = state.owner.as_ref().map(|owner| owner.state());
        let status = if !self.running() {
            if state.error.is_some() {
                "error"
            } else {
                "ended"
            }
        } else if self.stop.is_cancelled() {
            "ending"
        } else if !state.online
            || !running.is_some_and(|s| matches!(s.status.as_str(), "live" | "muted"))
        {
            "connecting"
        } else if media.muted {
            "muted"
        } else if recent(media.played) {
            "speaking"
        } else if recent(media.captured) {
            "listening"
        } else {
            "ready"
        };
        json!({"room":self.id,"attempt":self.attempt,"generation":self.generation,
            "state":status,"epoch":media.epoch,"muted":media.muted,"error":state.error,
            "transcripts":state.transcripts})
    }
    fn transcript(&self, frame: Value) {
        let mut state = self.state.lock().unwrap();
        if let Some(at) = state
            .transcripts
            .iter()
            .position(|prior| prior["id"] == frame["id"])
        {
            if state.transcripts[at]["final"] == true && frame["final"] != true {
                return;
            }
            state.transcripts[at] = frame;
            return;
        }
        if state.transcripts.len() == 64 {
            if let Some(at) = state
                .transcripts
                .iter()
                .position(|prior| prior["final"] == false)
            {
                state.transcripts.remove(at);
            } else if frame["final"] == true {
                state.transcripts.pop_front();
            } else {
                return;
            }
        }
        state.transcripts.push_back(frame);
    }
    async fn run(self: Arc<Self>, service: Arc<Service>) {
        let outcome = self.join(&service).await;
        if let Err(error) = outcome {
            self.fail(error.to_string());
        }
        self.stop.cancel();
        let owner = self.state.lock().unwrap().owner.take();
        if let Some(owner) = owner {
            owner.close().await;
        }
        self.released.cancel();
    }
    async fn join(self: &Arc<Self>, service: &Service) -> Result<(), Error> {
        let deadline = tokio::time::Instant::from_std(self.admitted + JOIN);
        tokio::select! {
            biased;
            () = self.stop.cancelled() => return Ok(()),
            () = tokio::time::sleep_until(deadline) => return Err("voice media attachment timed out".into()),
            () = self.attached.notified() => {}
        }
        let config = tokio::select! {
            biased;
            () = self.stop.cancelled() => return Ok(()),
            () = tokio::time::sleep_until(deadline) => return Err("voice room startup timed out".into()),
            result = service.remote_config() => result?,
        };
        let media = self.media.clone();
        let room = Arc::downgrade(self);
        let owner = Arc::new(VoiceOwner::new(config).with_media(
            Arc::new(move |stop| {
                if stop.is_cancelled() {
                    return Err("voice room startup cancelled".into());
                }
                let capture = media
                    .capture_rx
                    .lock()
                    .unwrap()
                    .take()
                    .ok_or("capture already opened")?;
                Ok(Opened {
                    capture,
                    port: Box::new(RemotePort(media.clone())),
                })
            }),
            Arc::new(move |frame| {
                if let Some(room) = room.upgrade() {
                    room.transcript(frame);
                }
            }),
            self.stop.clone(),
        ));
        let mut events = owner.subscribe();
        owner
            .control(
                &self.client,
                Control {
                    action: "start".into(),
                    machine: String::new(),
                    session: self.session.clone(),
                },
            )
            .await?;
        self.state.lock().unwrap().owner = Some(owner.clone());
        let mut joined = false;
        loop {
            let state = owner.state();
            match state.status.as_str() {
                "error" => return Err(state.error.into()),
                "off" => return Err("voice provider ended the room".into()),
                "live" | "muted" => joined = true,
                _ => {}
            }
            tokio::select! {
                biased;
                () = self.stop.cancelled() => return Ok(()),
                () = tokio::time::sleep_until(deadline), if !joined => return Err("voice room startup timed out".into()),
                _ = events.recv() => {},
            }
        }
    }
}

fn recent(time: Option<Instant>) -> bool {
    time.is_some_and(|t| t.elapsed() < Duration::from_millis(250))
}

struct Media {
    capture: mpsc::Sender<Captured>,
    capture_rx: Mutex<Option<mpsc::Receiver<Captured>>>,
    playback: mpsc::Sender<Playback>,
    playback_rx: Mutex<Option<mpsc::Receiver<Playback>>>,
    state: Mutex<MediaState>,
    #[cfg(test)]
    stalled_writer: Mutex<Option<Arc<tokio::sync::Notify>>>,
}
struct MediaState {
    generation: u64,
    epoch: u64,
    sequence: u64,
    muted: bool,
    closed: bool,
    played: Option<Instant>,
    captured: Option<Instant>,
}
struct Playback {
    queued: Instant,
    epoch: u64,
    bytes: Vec<u8>,
}
impl Media {
    fn new() -> Self {
        let (capture, capture_rx) = mpsc::channel(QUEUE);
        let (playback, playback_rx) = mpsc::channel(QUEUE);
        Self {
            capture,
            capture_rx: Mutex::new(Some(capture_rx)),
            playback,
            playback_rx: Mutex::new(Some(playback_rx)),
            #[cfg(test)]
            stalled_writer: Mutex::new(None),
            state: Mutex::new(MediaState {
                generation: 0,
                epoch: 1,
                sequence: 0,
                muted: false,
                closed: false,
                played: None,
                captured: None,
            }),
        }
    }
    fn capture(&self, packet: &Packet<'_>) -> Result<(), &'static str> {
        let mut state = self.state.lock().unwrap();
        if !state.closed && !state.muted {
            self.capture
                .try_send(Captured {
                    pcm: packet.pcm.to_vec(),
                    generation: state.generation,
                })
                .map_err(|_| "voice capture backed up")?;
            if ev_voice::audio::level(packet.pcm) >= ACTIVE_LEVEL {
                state.captured = Some(Instant::now());
            }
        }
        Ok(())
    }
}
struct RemotePort(Arc<Media>);
impl Port for RemotePort {
    fn generation(&self) -> u64 {
        self.0.state.lock().unwrap().generation
    }
    fn play(&self, pcm: Vec<u8>, epoch: u64) -> Result<(), Error> {
        let mut state = self.0.state.lock().unwrap();
        let epoch = epoch + 1;
        if state.closed || epoch < state.epoch {
            return Ok(());
        }
        state.epoch = epoch;
        state.sequence += 1;
        let bytes = Packet {
            sequence: state.sequence,
            epoch,
            pcm: pcm.as_slice().try_into()?,
        }
        .encode();
        let queued = Instant::now();
        // an overloaded consumer must not prevent processing sideband or control.
        self.0
            .playback
            .try_send(Playback {
                queued,
                epoch,
                bytes,
            })
            .map_err(|_| "voice playback backed up")?;
        if ev_voice::audio::level(&pcm) >= ACTIVE_LEVEL {
            state.played = Some(queued);
        }
        Ok(())
    }
    fn interrupt(&self, epoch: u64) {
        let mut state = self.0.state.lock().unwrap();
        if epoch + 1 >= state.epoch {
            state.epoch = epoch + 1;
            state.played = None;
        }
    }
    fn set_muted(&self, muted: bool) {
        let mut state = self.0.state.lock().unwrap();
        if state.muted != muted {
            state.muted = muted;
            state.generation += 1;
            state.captured = None;
        }
    }
    fn error(&self) -> Option<String> {
        None
    }
    fn close(&mut self) -> Result<(), Error> {
        self.0.state.lock().unwrap().closed = true;
        Ok(())
    }
}

fn snapshot_response(room: &Room) -> axum::response::Response {
    let mut response = json_response(room.snapshot());
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

pub(crate) fn create(call: Call) -> Pending {
    Box::pin(async move {
        let start: Start = call.json()?;
        if start.version != VERSION || start.format != FORMAT {
            return Err(ServerError::invalid(
                "unsupported voice room version or audio format",
            ));
        }
        if !valid_attempt(&start.attempt) {
            return Err(ServerError::invalid(
                "voice attempt must be a lowercase UUIDv4",
            ));
        }
        let session = call.param(0).to_owned();
        let sessions = call.app.sessions.clone();
        let target = session.clone();
        tokio::task::spawn_blocking(move || sessions.get(&target)).await??;
        let service = super::service(&call.app);
        let legacy = service.current.lock().await;
        let mut rooms = service.rooms.admissions.lock().unwrap();
        if let Some(room) = rooms
            .iter()
            .find(|r| r.session == session && r.client == call.client && r.attempt == start.attempt)
        {
            return Ok(snapshot_response(room));
        }
        if *call.app.shutdown.borrow() || service.rooms.tasks.is_closed() {
            return Err(ServerError::conflict("server is stopping"));
        }
        if rooms.iter().any(|r| r.session == session && r.running())
            || legacy.as_ref().is_some_and(|r| {
                let state = r.owner.state();
                state.session == session && !matches!(state.status.as_str(), "off" | "error")
            })
        {
            return Err(ServerError::conflict("session already has a voice room"));
        }
        if rooms.iter().filter(|r| r.running()).count() >= MAX_ROOMS {
            return Err(ServerError::conflict("server voice room limit reached"));
        }
        if rooms.len() == RECEIPTS {
            let index = rooms
                .iter()
                .position(|r| !r.running() && r.admitted.elapsed() >= JOIN)
                .ok_or_else(|| {
                    ServerError::conflict(
                        "voice room admission history is full; wait and try again",
                    )
                })?;
            rooms.remove(index);
        }
        let room = Arc::new(Room {
            id: ev_session::new_id(),
            attempt: start.attempt,
            generation: service
                .next_room
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1,
            session,
            client: call.client,
            admitted: Instant::now(),
            stop: CancellationToken::new(),
            released: CancellationToken::new(),
            attached: tokio::sync::Notify::new(),
            state: Mutex::new(State::default()),
            media: Arc::new(Media::new()),
        });
        rooms.push_back(room.clone());
        service.rooms.tasks.spawn(room.clone().run(service.clone()));
        Ok(snapshot_response(&room))
    })
}

fn valid_attempt(attempt: &str) -> bool {
    let bytes = attempt.as_bytes();
    bytes.len() == 36
        && bytes[14] == b'4'
        && matches!(bytes[19], b'8' | b'9' | b'a' | b'b')
        && bytes.iter().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *b == b'-'
            } else {
                b.is_ascii_digit() || matches!(b, b'a'..=b'f')
            }
        })
}

pub(crate) fn status(call: Call) -> Pending {
    Box::pin(async move {
        let room = super::service(&call.app).rooms.find(&call)?;
        Ok(snapshot_response(&room))
    })
}
pub(crate) fn end(call: Call) -> Pending {
    Box::pin(async move {
        let room = find_generation(&call)?;
        room.stop.cancel();
        room.released.cancelled().await;
        Ok(StatusCode::NO_CONTENT.into_response())
    })
}
pub(crate) fn control(call: Call) -> Pending {
    Box::pin(async move {
        let room = super::service(&call.app).rooms.find(&call)?;
        let action: Action = call.json()?;
        room.check(action.generation)?;
        if !matches!(action.action.as_str(), "mute" | "unmute" | "interrupt") {
            return Err(ServerError::invalid("unknown voice room control"));
        }
        let owner = room
            .state
            .lock()
            .unwrap()
            .owner
            .clone()
            .filter(|_| !room.stop.is_cancelled())
            .ok_or_else(|| ServerError::conflict("voice room is not ready"))?;
        owner
            .control(
                &call.client,
                Control {
                    action: action.action,
                    machine: String::new(),
                    session: String::new(),
                },
            )
            .await
            .map_err(|e| ServerError::conflict(e.to_string()))?;
        Ok(snapshot_response(&room))
    })
}
fn find_generation(call: &Call) -> Result<Arc<Room>, ServerError> {
    let room = super::service(&call.app).rooms.find(call)?;
    let generation = call
        .query("generation")
        .parse()
        .map_err(|_| ServerError::invalid("generation must be an integer"))?;
    room.check(generation)?;
    Ok(room)
}

pub(crate) fn media(mut call: Call) -> Pending {
    Box::pin(async move {
        let room = find_generation(&call)?;
        let mut request = Request::new(());
        *request.headers_mut() = call.headers;
        let handshake = tungstenite::handshake::server::create_response(&request)
            .map_err(|_| ServerError::invalid("invalid voice WebSocket handshake"))?;
        let upgrade = call
            .upgrade
            .take()
            .ok_or_else(|| ServerError::invalid("voice media requires an HTTP/1 upgrade"))?;
        let service = super::service(&call.app);
        let _admissions = service.rooms.admissions.lock().unwrap();
        if *call.app.shutdown.borrow() || service.rooms.tasks.is_closed() {
            return Err(ServerError::conflict("server is stopping"));
        }
        {
            let mut state = room.state.lock().unwrap();
            if state.reserved || room.stop.is_cancelled() || room.admitted.elapsed() >= JOIN {
                return Err(ServerError::conflict(
                    "voice media is already attached or expired",
                ));
            }
            state.reserved = true;
        }
        service.rooms.tasks.spawn(attached(room, upgrade));
        Ok(handshake.map(|()| Body::empty()))
    })
}

async fn attached(room: Arc<Room>, upgrade: hyper::upgrade::OnUpgrade) {
    let outcome = tokio::select! {
        biased;
        () = room.stop.cancelled() => return,
        result = exchange(&room, upgrade) => result,
    };
    match outcome {
        Ok(()) => room.stop.cancel(),
        Err(error) => room.fail(error),
    }
}

async fn exchange(room: &Room, upgrade: hyper::upgrade::OnUpgrade) -> Result<(), &'static str> {
    let io = hyper_util::rt::TokioIo::new(upgrade.await.map_err(|_| "voice media upgrade failed")?);
    let config = WebSocketConfig::default()
        .max_message_size(Some(PACKET_BYTES))
        .max_frame_size(Some(PACKET_BYTES))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * PACKET_BYTES);
    let (mut writer, mut reader) = WebSocketStream::from_raw_socket(io, Role::Server, Some(config))
        .await
        .split();
    let mut playback = room
        .media
        .playback_rx
        .lock()
        .unwrap()
        .take()
        .ok_or("voice media already attached")?;
    room.state.lock().unwrap().online = true;
    room.attached.notify_one();
    let (pulse, mut pongs) = tokio::sync::watch::channel(Instant::now());
    let (flush, mut flushes) = mpsc::channel::<()>(1);
    let reading = async {
        let mut sequence = 0;
        while let Some(message) = reader.next().await {
            match message.map_err(|_| "voice media read failed")? {
                Message::Binary(bytes) => {
                    let packet = Packet::decode(&bytes)
                        .filter(|p| p.epoch == 0 && p.sequence > sequence)
                        .ok_or("invalid voice capture packet")?;
                    sequence = packet.sequence;
                    let owner = room.state.lock().unwrap().owner.clone();
                    if owner.is_some_and(|o| matches!(o.state().status.as_str(), "live" | "muted"))
                    {
                        room.media.capture(&packet)?;
                    }
                }
                Message::Pong(_) => {
                    pulse.send_replace(Instant::now());
                }
                Message::Ping(_) => {
                    let _ = flush.try_send(());
                }
                Message::Close(_) => return Ok(()),
                _ => return Err("invalid voice WebSocket message"),
            }
        }
        Err("voice media disconnected")
    };
    let writing = async {
        let mut heartbeat = tokio::time::interval(Duration::from_secs(2));
        loop {
            let message = tokio::select! {
                biased;
                _ = heartbeat.tick() => {
                    if pongs.borrow_and_update().elapsed() > Duration::from_secs(6) {
                        return Err("voice media heartbeat timed out");
                    }
                    Message::Ping(axum::body::Bytes::new())
                }
                _ = flushes.recv() => {
                    tokio::time::timeout(WRITE, writer.flush()).await.map_err(|_| "voice media writer stalled")?.map_err(|_| "voice media write failed")?;
                    continue;
                }
                frame = playback.recv() => {
                    let frame = frame.ok_or("voice playback closed")?;
                    if frame.epoch != room.media.state.lock().unwrap().epoch { continue; }
                    if frame.queued.elapsed() > MAX_AGE { return Err("voice playback backlogged"); }
                    Message::Binary(frame.bytes.into())
                }
            };
            let send = async {
                #[cfg(test)]
                if matches!(message, Message::Binary(_)) {
                    let stalled = room.media.stalled_writer.lock().unwrap().clone();
                    if let Some(stalled) = stalled {
                        stalled.notify_one();
                        std::future::pending::<()>().await;
                    }
                }
                writer.send(message).await
            };
            tokio::time::timeout(WRITE, send)
                .await
                .map_err(|_| "voice media writer stalled")?
                .map_err(|_| "voice media write failed")?;
        }
    };
    tokio::select! { result = reading => result, result = writing => result }
}

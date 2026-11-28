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
use tokio::{sync::mpsc, time::Instant as AdmissionInstant};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        self, Message,
        protocol::{CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode},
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
const PLAYBACK_FRAMES: usize = 4;
const CAPTURE_PACKET_MS: u64 = 20;
const CAPTURE_QUEUE_MS: u64 = 100;
const CAPTURE_FRAMES: usize = (CAPTURE_QUEUE_MS / CAPTURE_PACKET_MS) as usize;
const CAPTURE_AGE: Duration = Duration::from_millis(CAPTURE_QUEUE_MS);
const CAPTURE_RECOVERY: Duration = Duration::from_millis(250);
const CAPTURE_OVERLOAD: Duration = Duration::from_secs(1);
const CAPTURE_BACKLOG: &str = "voice capture backlog persisted";
// floor indication is a level heuristic, not voice activity detection.
const ACTIVE_LEVEL: f64 = 0.003;

#[derive(Default)]
pub(super) struct Rooms {
    pub tasks: TaskTracker,
    admissions: Mutex<Admissions>,
}

#[derive(Default)]
struct Admissions {
    rooms: VecDeque<Arc<Room>>,
    cancelled: VecDeque<CancelledAttempt>,
}

struct CancelledAttempt {
    session: String,
    client: String,
    attempt: String,
    until: AdmissionInstant,
}

impl Admissions {
    fn cancel_attempt(
        &mut self,
        call: &Call,
        attempt: &str,
        now: AdmissionInstant,
    ) -> Option<AdmissionInstant> {
        while self
            .cancelled
            .front()
            .is_some_and(|entry| entry.until + JOIN <= now)
        {
            self.cancelled.pop_front();
        }
        let until = now + JOIN;
        if let Some(at) = self.cancelled.iter().position(|entry| {
            entry.session == call.param(0)
                && entry.client == call.client
                && entry.attempt == attempt
        }) {
            let mut entry = self.cancelled.remove(at).unwrap();
            entry.until = until;
            self.cancelled.push_back(entry);
        } else if self.cancelled.len() == RECEIPTS {
            // wait for space without forgetting a cancellation or blocking other starts.
            return Some(self.cancelled[0].until + JOIN);
        } else {
            self.cancelled.push_back(CancelledAttempt {
                session: call.param(0).to_owned(),
                client: call.client.clone(),
                attempt: attempt.to_owned(),
                until,
            });
        }
        None
    }
}

impl Rooms {
    pub fn busy(&self, session: &str) -> bool {
        self.admissions
            .lock()
            .unwrap()
            .rooms
            .iter()
            .any(|room| room.session == session && room.running())
    }
    fn seal(&self) {
        let admissions = self.admissions.lock().unwrap();
        self.tasks.close();
        for room in &admissions.rooms {
            room.request_stop("server shutdown", None);
        }
    }
    pub async fn close(&self) {
        self.seal();
        self.tasks.wait().await;
    }
    fn find(&self, call: &Call) -> Result<Arc<Room>, ServerError> {
        let secret = attempt_header(call).as_bytes();
        self.admissions
            .lock()
            .unwrap()
            .rooms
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
    admitted: AdmissionInstant,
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
    stop_reason: Option<&'static str>,
    reserved: bool,
    online: bool,
    transcripts: VecDeque<Value>,
    revision: u64,
    last_controls: Option<StatusControls>,
}

#[derive(PartialEq, Eq)]
struct StatusControls {
    name: &'static str,
    epoch: u64,
    capture_epoch: u64,
    muted: bool,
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
    fn request_stop(&self, reason: &'static str, error: Option<String>) {
        let mut state = self.state.lock().unwrap();
        if !self.stop.is_cancelled() && self.running() {
            state.stop_reason = Some(reason);
            state.error = error;
            state.revision += 1;
            self.stop.cancel();
        }
    }
    fn close_details(&self) -> (&'static str, CloseCode) {
        let state = self.state.lock().unwrap();
        let reason = state.stop_reason.unwrap_or("room ended");
        let code = if state.error.is_none() {
            CloseCode::Normal
        } else if matches!(
            reason,
            "invalid voice capture packet" | "invalid voice WebSocket message"
        ) {
            CloseCode::Protocol
        } else {
            CloseCode::Error
        };
        (reason, code)
    }
    fn snapshot(&self, since: Option<u64>) -> Value {
        let mut state = self.state.lock().unwrap();
        let media = self.media.state.lock().unwrap();
        let name = if !self.running() {
            if state.error.is_some() {
                "error"
            } else {
                "ended"
            }
        } else if self.stop.is_cancelled() {
            "ending"
        } else if !state.online
            || !state
                .owner
                .as_ref()
                .is_some_and(|owner| matches!(owner.state().status.as_str(), "live" | "muted"))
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
        let controls = StatusControls {
            name,
            epoch: media.epoch,
            capture_epoch: media.generation,
            muted: media.muted,
        };
        drop(media);
        // floor activity can expire without a write, so compare at snapshot time.
        if state.last_controls.as_ref() != Some(&controls) {
            state.revision += 1;
        }
        let StatusControls {
            name,
            epoch,
            capture_epoch,
            muted,
        } = controls;
        state.last_controls = Some(controls);
        if since == Some(state.revision) {
            return json!({"unchanged":true});
        }
        json!({"room":self.id,"attempt":self.attempt,"generation":self.generation,"revision":state.revision,
            "state":name,"epoch":epoch,"capture_epoch":capture_epoch,"muted":muted,"error":state.error,
            "cause":state.stop_reason.is_some_and(transport_lost).then_some("media_lost"),
            "transcripts":state.transcripts})
    }
    fn transcript(&self, frame: Value) {
        let mut state = self.state.lock().unwrap();
        if frame["id"].as_str().is_some_and(|id| !id.is_empty())
            && let Some(at) = state
                .transcripts
                .iter()
                .position(|prior| prior["id"] == frame["id"])
        {
            if state.transcripts[at]["final"] == true && frame["final"] != true {
                return;
            }
            if state.transcripts[at] != frame {
                state.transcripts[at] = frame;
                state.revision += 1;
            }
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
        state.revision += 1;
    }
    async fn run(self: Arc<Self>, service: Arc<Service>) {
        let outcome = self.join(&service).await;
        if let Err(error) = outcome {
            let error = error.to_string();
            let reason = match error.as_str() {
                "realtime capture stalled" => "realtime capture stalled",
                "voice playback detached" => "voice playback detached",
                "voice media attachment timed out" => "voice media attachment timed out",
                "voice room startup timed out" => "voice room startup timed out",
                _ => "voice room worker failed",
            };
            self.request_stop(reason, Some(error));
        }
        self.request_stop("room ended", None);
        let owner = self.state.lock().unwrap().owner.take();
        if let Some(owner) = owner {
            owner.close().await;
        }
        self.released.cancel();
    }
    async fn join(self: &Arc<Self>, service: &Service) -> Result<(), Error> {
        let deadline = self.admitted + JOIN;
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
            (self.id.clone(), self.generation),
            Arc::new(move |stop| {
                if stop.is_cancelled() {
                    return Err("voice room startup cancelled".into());
                }
                Ok(Opened {
                    capture: Box::pin(futures_util::stream::unfold(media.clone(), |media| async {
                        media.next_capture().await.map(|frame| (frame, media))
                    })),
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
    capture_ready: tokio::sync::Notify,
    playback_ready: tokio::sync::Notify,
    state: Mutex<MediaState>,
    #[cfg(test)]
    hold_capture: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    release_capture: tokio::sync::Notify,
    #[cfg(test)]
    stalled_writer: Mutex<Option<Arc<tokio::sync::Notify>>>,
    #[cfg(test)]
    release_writer: tokio::sync::Notify,
}
struct MediaState {
    generation: u64,
    epoch: u64,
    sequence: u64,
    muted: bool,
    closed: bool,
    played: Option<Instant>,
    captured: Option<Instant>,
    capture_queue: CaptureQueue,
    playback: VecDeque<Playback>,
    playback_detached: bool,
    playback_peak: usize,
    playback_age: Duration,
    playback_dropped: u64,
}
#[derive(Default)]
struct CaptureQueue {
    frames: VecDeque<(Instant, Captured)>,
    overflow: Option<(Instant, Instant)>,
}
impl CaptureQueue {
    fn discard_expired(&mut self, now: Instant) {
        while self
            .frames
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) >= CAPTURE_AGE)
        {
            self.frames.pop_front();
        }
    }
    fn push(&mut self, now: Instant, frame: Captured) -> Result<(), &'static str> {
        self.discard_expired(now);
        if self.frames.len() == CAPTURE_FRAMES {
            self.frames.pop_front();
            // tolerate isolated bursts; only repeated loss with no recovery gap closes the room.
            let first = self
                .overflow
                .filter(|(_, last)| now.duration_since(*last) < CAPTURE_RECOVERY)
                .map_or(now, |(first, _)| first);
            self.overflow = Some((first, now));
            if now.duration_since(first) >= CAPTURE_OVERLOAD {
                return Err(CAPTURE_BACKLOG);
            }
        }
        self.frames.push_back((now, frame));
        Ok(())
    }
    fn clear(&mut self) {
        self.frames.clear();
        self.overflow = None;
    }
}
struct Playback {
    queued: Instant,
    epoch: u64,
    bytes: Vec<u8>,
}
impl Media {
    fn new() -> Self {
        Self {
            capture_ready: tokio::sync::Notify::new(),
            playback_ready: tokio::sync::Notify::new(),
            #[cfg(test)]
            release_writer: tokio::sync::Notify::new(),
            #[cfg(test)]
            hold_capture: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            release_capture: tokio::sync::Notify::new(),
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
                capture_queue: CaptureQueue::default(),
                playback: VecDeque::new(),
                playback_detached: false,
                playback_peak: 0,
                playback_age: Duration::ZERO,
                playback_dropped: 0,
            }),
        }
    }
    async fn next_playback(&self) -> Playback {
        loop {
            {
                let mut state = self.state.lock().unwrap();
                state.prune_playback();
                if let Some(frame) = state.playback.pop_front() {
                    state.playback_age = state.playback_age.max(frame.queued.elapsed());
                    return frame;
                }
            }
            self.playback_ready.notified().await;
        }
    }
    fn capture(&self, packet: &Packet<'_>) -> Result<(), &'static str> {
        let mut state = self.state.lock().unwrap();
        if !state.closed && !state.muted && packet.epoch == state.generation {
            let now = Instant::now();
            let generation = state.generation;
            state.capture_queue.push(
                now,
                Captured {
                    pcm: packet.pcm.to_vec(),
                    generation,
                },
            )?;
            self.capture_ready.notify_one();
            if ev_voice::audio::level(packet.pcm) >= ACTIVE_LEVEL {
                state.captured = Some(now);
            }
        }
        Ok(())
    }
    async fn next_capture(&self) -> Option<Captured> {
        loop {
            #[cfg(test)]
            if self.hold_capture.load(std::sync::atomic::Ordering::Relaxed) {
                self.release_capture.notified().await;
            }
            {
                let mut state = self.state.lock().unwrap();
                if state.closed {
                    return None;
                }
                state.capture_queue.discard_expired(Instant::now());
                if let Some((_, frame)) = state.capture_queue.frames.pop_front() {
                    return Some(frame);
                }
            }
            // one capture reader; a producer notification before the wait leaves a permit.
            self.capture_ready.notified().await;
        }
    }
}
impl MediaState {
    fn drop_playback(&mut self) {
        if let Some(frame) = self.playback.pop_front() {
            self.playback_age = self.playback_age.max(frame.queued.elapsed());
            self.playback_dropped += 1;
        }
    }
    fn prune_playback(&mut self) {
        while self
            .playback
            .front()
            .is_some_and(|frame| frame.epoch < self.epoch || frame.queued.elapsed() >= MAX_AGE)
        {
            self.drop_playback();
        }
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
        if state.playback_detached {
            return Err("voice playback detached".into());
        }
        state.epoch = epoch;
        state.prune_playback();
        if state.playback.len() == PLAYBACK_FRAMES {
            state.drop_playback();
        }
        state.sequence += 1;
        let bytes = Packet {
            sequence: state.sequence,
            epoch,
            pcm: pcm.as_slice().try_into()?,
        }
        .encode();
        let queued = Instant::now();
        state.playback.push_back(Playback {
            queued,
            epoch,
            bytes,
        });
        state.playback_peak = state.playback_peak.max(state.playback.len());
        self.0.playback_ready.notify_one();
        if ev_voice::audio::level(&pcm) >= ACTIVE_LEVEL {
            state.played = Some(queued);
        }
        Ok(())
    }
    fn interrupt(&self, epoch: u64) {
        let mut state = self.0.state.lock().unwrap();
        if epoch + 1 >= state.epoch {
            state.epoch = epoch + 1;
            state.prune_playback();
            state.played = None;
        }
    }
    fn set_muted(&self, muted: bool) {
        let mut state = self.0.state.lock().unwrap();
        if state.muted != muted {
            state.muted = muted;
            state.generation += 1;
            state.captured = None;
            state.capture_queue.clear();
        }
    }
    fn error(&self) -> Option<String> {
        None
    }
    fn close(&mut self) -> Result<(), Error> {
        let mut state = self.0.state.lock().unwrap();
        state.closed = true;
        state.capture_queue.clear();
        self.0.capture_ready.notify_one();
        Ok(())
    }
}

fn snapshot_response(room: &Room, since: Option<u64>) -> axum::response::Response {
    let mut response = json_response(room.snapshot(since));
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

pub(crate) fn availability(call: &Call) -> crate::routes::Reply {
    use ev_protocol::voice_room::Availability;

    let session = call.app.sessions.listed(call.param(0))?;
    if session["closed"] == true || session.get("damaged").is_some() {
        return Err(ServerError::invalid("session unavailable for Live Voice"));
    }
    let status = if Service::realtime_selection(&call.app.providers)?.is_some() {
        Availability::Ready
    } else {
        Availability::Disabled
    };
    Ok(crate::routes::json_response(status))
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
        let mut admissions = service.rooms.admissions.lock().unwrap();
        let now = AdmissionInstant::now();
        if let Some(room) = admissions
            .rooms
            .iter()
            .find(|r| r.session == session && r.client == call.client && r.attempt == start.attempt)
        {
            return Ok(snapshot_response(room, None));
        }
        if *call.app.shutdown.borrow() || service.rooms.tasks.is_closed() {
            return Err(ServerError::conflict("server is stopping"));
        }
        // a create stalled before admission cannot outlive its cancellation receipt.
        let arrived = call.started;
        if now.duration_since(arrived) >= JOIN
            || admissions.cancelled.iter().any(|entry| {
                arrived < entry.until
                    && entry.session == session
                    && entry.client == call.client
                    && entry.attempt == start.attempt
            })
        {
            return Err(ServerError::conflict(
                "voice room attempt cancelled or expired",
            ));
        }
        let rooms = &mut admissions.rooms;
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
            admitted: AdmissionInstant::now(),
            stop: CancellationToken::new(),
            released: CancellationToken::new(),
            attached: tokio::sync::Notify::new(),
            state: Mutex::new(State::default()),
            media: Arc::new(Media::new()),
        });
        rooms.push_back(room.clone());
        service.rooms.tasks.spawn(room.clone().run(service.clone()));
        Ok(snapshot_response(&room, None))
    })
}

fn attempt_header(call: &Call) -> &str {
    call.headers
        .get("X-Ev-Voice-Attempt")
        .and_then(|header| header.to_str().ok())
        .unwrap_or_default()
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
        Ok(snapshot_response(&room, call.query("since").parse().ok()))
    })
}
pub(crate) fn end(call: Call) -> Pending {
    Box::pin(async move {
        let room = find_generation(&call)?;
        room.request_stop("room ended by client", None);
        room.released.cancelled().await;
        Ok(StatusCode::NO_CONTENT.into_response())
    })
}
pub(crate) fn release_attempt(call: Call) -> Pending {
    Box::pin(async move {
        let attempt = attempt_header(&call);
        let session = call.param(0);
        if !valid_attempt(attempt) || !ev_session::valid_id(session) {
            return Err(ServerError::not_found("voice room not found"));
        }
        let service = super::service(&call.app);
        let mut checked = false;
        let room = loop {
            let retry_at = {
                let mut admissions = service.rooms.admissions.lock().unwrap();
                let mut owners = admissions
                    .rooms
                    .iter()
                    .filter(|room| bool::from(room.attempt.as_bytes().ct_eq(attempt.as_bytes())))
                    .peekable();
                let known = owners.peek().is_some();
                let room = owners
                    .find(|room| room.session == session && room.client == call.client)
                    .cloned();
                if let Some(room) = &room {
                    room.request_stop("room ended by client", None);
                } else if known {
                    return Err(ServerError::not_found("voice room not found"));
                }
                if room.is_some() || checked {
                    checked = true;
                    // keep the fence even if the room's original receipt is evicted.
                    match admissions.cancel_attempt(&call, attempt, AdmissionInstant::now()) {
                        None => break room,
                        retry_at => retry_at,
                    }
                } else {
                    None
                }
            };
            if let Some(retry_at) = retry_at {
                tokio::time::sleep_until(retry_at).await;
                continue;
            }
            // an unknown attempt still requires an existing session. Check a cold
            // session without loading it, then recheck admission under the lock.
            let sessions = call.app.sessions.clone();
            let session = session.to_owned();
            tokio::task::spawn_blocking(move || sessions.describe(&session)).await??;
            checked = true;
        };
        if let Some(room) = room {
            room.released.cancelled().await;
        }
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
        Ok(snapshot_response(&room, None))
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
    let upgraded = tokio::select! {
        biased;
        result = upgrade => Some(result),
        () = room.stop.cancelled() => None,
    };
    let sent = match upgraded {
        Some(Ok(io)) => exchange(&room, io).await,
        Some(Err(_)) => {
            let reason = "voice media upgrade failed";
            room.request_stop(reason, Some(reason.into()));
            false
        }
        None => false,
    };
    let (reason, _) = room.close_details();
    let mut media = room.media.state.lock().unwrap();
    media.playback_detached = true;
    let (depth, age, drops) = (
        media.playback_peak,
        media.playback_age.as_millis(),
        media.playback_dropped,
    );
    media.playback.clear();
    drop(media);
    eprintln!(
        "ev: voice media dropped: session={} room={} generation={} reason={reason} close_frame_sent={sent} playback_peak_frames={depth} playback_max_age_ms={age} playback_dropped={drops}",
        room.session, room.id, room.generation
    );
}

async fn exchange(room: &Room, upgraded: hyper::upgrade::Upgraded) -> bool {
    let io = hyper_util::rt::TokioIo::new(upgraded);
    let config = WebSocketConfig::default()
        .max_message_size(Some(PACKET_BYTES))
        .max_frame_size(Some(PACKET_BYTES))
        .write_buffer_size(0)
        .max_write_buffer_size(2 * PACKET_BYTES);
    let (mut writer, mut reader) = WebSocketStream::from_raw_socket(io, Role::Server, Some(config))
        .await
        .split();
    room.state.lock().unwrap().online = true;
    room.attached.notify_one();
    let (pulse, mut pongs) = tokio::sync::watch::channel(Instant::now());
    let (flush, mut flushes) = mpsc::channel::<()>(1);
    let reading = async {
        let mut sequence = 0;
        while let Some(message) = reader.next().await {
            match message.map_err(media_read_error)? {
                Message::Binary(bytes) => {
                    let packet = Packet::decode(&bytes)
                        .filter(|p| p.sequence > sequence)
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
        Err(MEDIA_LOST)
    };
    let writing = async {
        let mut heartbeat = tokio::time::interval(Duration::from_secs(2));
        loop {
            let message = tokio::select! {
                biased;
                _ = heartbeat.tick() => {
                    if pongs.borrow_and_update().elapsed() > Duration::from_secs(6) {
                        return Err(HEARTBEAT_LOST);
                    }
                    Message::Ping(axum::body::Bytes::new())
                }
                _ = flushes.recv() => {
                    tokio::time::timeout(WRITE, writer.flush()).await.map_err(|_| WRITER_STALLED)?.map_err(|_| WRITE_FAILED)?;
                    continue;
                }
                frame = room.media.next_playback() => Message::Binary(frame.bytes.into()),
            };
            let send = async {
                #[cfg(test)]
                if matches!(message, Message::Binary(_)) {
                    let stalled = room.media.stalled_writer.lock().unwrap().take();
                    if let Some(stalled) = stalled {
                        stalled.notify_one();
                        room.media.release_writer.notified().await;
                    }
                }
                writer.send(message).await
            };
            tokio::time::timeout(WRITE, send)
                .await
                .map_err(|_| WRITER_STALLED)?
                .map_err(|_| WRITE_FAILED)?;
        }
    };
    let outcome = tokio::select! {
        biased;
        () = room.stop.cancelled() => None,
        result = reading => Some(result),
        result = writing => Some(result),
    };
    close_media(room, &mut writer, outcome).await
}

/// Why a room stops when its media transport goes away: the socket drops
/// without a Close, stops answering pings, or stops taking writes, as a
/// network change does. Snapshots name any of them as the cause
/// `media_lost`, so a client can offer to join again rather than show an
/// ordinary end. An explicit End and bad packets are not among them.
const MEDIA_LOST: &str = "voice media disconnected without Close";
const HEARTBEAT_LOST: &str = "voice media heartbeat timed out";
const WRITE_FAILED: &str = "voice media write failed";
const WRITER_STALLED: &str = "voice media writer stalled";

fn transport_lost(reason: &str) -> bool {
    [MEDIA_LOST, HEARTBEAT_LOST, WRITE_FAILED, WRITER_STALLED].contains(&reason)
}

fn media_read_error(error: tungstenite::Error) -> &'static str {
    match error {
        tungstenite::Error::ConnectionClosed
        | tungstenite::Error::Protocol(
            tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
        ) => MEDIA_LOST,
        tungstenite::Error::Io(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::BrokenPipe
            ) =>
        {
            MEDIA_LOST
        }
        tungstenite::Error::Capacity(_) => "voice media message exceeded limits",
        tungstenite::Error::Protocol(_) => "voice media WebSocket protocol error",
        _ => "voice media read failed",
    }
}

async fn close_media(
    room: &Room,
    writer: &mut (impl futures_util::Sink<Message> + Unpin),
    outcome: Option<Result<(), &'static str>>,
) -> bool {
    match outcome {
        Some(Ok(())) => {
            room.request_stop("peer sent Close", None);
            // tungstenite queues the Close reply when it reads the peer's Close.
            matches!(
                tokio::time::timeout(WRITE, writer.flush()).await,
                Ok(Ok(()))
            )
        }
        failure => {
            if let Some(Err(reason)) = failure {
                room.request_stop(reason, Some(reason.into()));
            }
            let (reason, code) = room.close_details();
            let frame = Message::Close(Some(CloseFrame {
                code,
                reason: reason.into(),
            }));
            matches!(
                tokio::time::timeout(WRITE, writer.send(frame)).await,
                Ok(Ok(()))
            )
        }
    }
}

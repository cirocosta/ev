use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::time::Duration;

use axum::{
    body::{Body, Bytes},
    response::{IntoResponse, Response},
};
use ev_voice::{
    Error,
    controller::Request,
    owner::{
        Control, OwnerConfig, SubmitScope, TargetEvents, UncertainAdmission, VoiceHost, VoiceOwner,
        VoiceState,
    },
    realtime::{Config as RealtimeConfig, TokenSource},
    transcription::Credentials,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::routes::{Call, Pending, json_response};
use crate::{App, error::ServerError};

pub(crate) mod dictation;
pub(crate) mod room;

pub(crate) struct Service {
    providers: Arc<ev_provider::config::Store>,
    codex: ev_provider::auth::CodexAuth,
    host: Arc<Host>,
    current: tokio::sync::Mutex<Option<Running>>,
    generation: AtomicU64,
    rooms: room::Rooms,
    dictation: dictation::Slot,
    next_room: AtomicU64,
    #[cfg(test)]
    fixture: std::sync::OnceLock<(Arc<dyn TokenSource>, RealtimeConfig)>,
    state: Arc<Mutex<VoiceState>>,
    frames: broadcast::Sender<Value>,
}
struct Running {
    owner: Arc<VoiceOwner>,
    relay: tokio::task::JoinHandle<()>,
    seal: CancellationToken,
    closing: bool,
}

// whether the relay finished normally (or there was no owner).
async fn close_current(current: &mut Option<Running>) -> bool {
    if let Some(previous) = current.as_mut() {
        // keep both joins in the slot if the caller goes away.
        previous.closing = true;
        if !previous.seal.is_cancelled() {
            previous.owner.close().await;
            previous.seal.cancel();
        }
        let drained = if let Ok(result) =
            tokio::time::timeout(Duration::from_secs(1), &mut previous.relay).await
        {
            result.is_ok()
        } else {
            previous.relay.abort();
            let _ = (&mut previous.relay).await;
            false
        };
        *current = None;
        drained
    } else {
        true
    }
}

impl Service {
    pub fn new(app: &App) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let codex_home =
            std::env::var_os("CODEX_HOME").map_or_else(|| home.join(".codex"), PathBuf::from);
        let codex = ev_provider::auth::CodexAuth { codex_home };
        let host = Arc::new(Host {
            sessions: app.sessions.clone(),
            targets: app.targets.clone(),
        });
        let (frames, _) = broadcast::channel(256);
        Self {
            providers: app.providers.clone(),
            codex,
            host,
            current: tokio::sync::Mutex::new(None),
            generation: AtomicU64::new(0),
            rooms: room::Rooms::default(),
            dictation: dictation::Slot::default(),
            next_room: AtomicU64::new(0),
            #[cfg(test)]
            fixture: std::sync::OnceLock::new(),
            state: Arc::new(Mutex::new(VoiceState::default())),
            frames,
        }
    }
    pub fn state(&self) -> VoiceState {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    pub fn subscribe(&self) -> (VoiceState, broadcast::Receiver<Value>) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let receiver = self.frames.subscribe();
        (state.clone(), receiver)
    }
    fn transition(&self, state: &VoiceState) {
        let mut current = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *current = state.clone();
        let _ = self.frames.send(json!({"type":"state","state":state}));
    }
    fn realtime_selection(
        providers: &ev_provider::config::Store,
    ) -> Result<Option<(ev_protocol::providers::Connection, RealtimeConfig)>, ServerError> {
        let invalid = |error: ev_provider::Error| ServerError::invalid(error.to_string());
        let Some((connection, assignment)) =
            providers.resolve_if_enabled("realtime").map_err(invalid)?
        else {
            return Ok(None);
        };
        if connection.adapter != "codex" {
            return Err(ServerError::invalid(
                "realtime requires a Codex subscription connection",
            ));
        }
        providers.session_enabled(&connection).map_err(invalid)?;
        let realtime = RealtimeConfig {
            model: assignment.model,
            voice: assignment.voice,
            ..RealtimeConfig::default()
        };
        realtime
            .validate()
            .map_err(|error| ServerError::invalid(error.to_string()))?;
        Ok(Some((connection, realtime)))
    }

    async fn remote_config(&self) -> Result<OwnerConfig, ServerError> {
        #[cfg(test)]
        if let Some((auth, realtime)) = self.fixture.get() {
            return Ok(OwnerConfig {
                auth: auth.clone(),
                realtime: realtime.clone(),
                host: self.host.clone(),
                audio: ev_voice::audio::device::Config::default(),
            });
        }
        let providers = self.providers.clone();
        let (connection, realtime) =
            tokio::task::spawn_blocking(move || Self::realtime_selection(&providers))
                .await??
                .ok_or_else(|| ServerError::invalid("realtime provider role is disabled"))?;
        Ok(OwnerConfig {
            auth: Arc::new(Auth {
                providers: self.providers.clone(),
                codex: self.codex.clone(),
                connection,
            }),
            host: self.host.clone(),
            realtime,
            audio: ev_voice::audio::device::Config::default(),
        })
    }
    pub async fn control(&self, client: &str, control: Control) -> Result<VoiceState, ServerError> {
        if control.action == "start" {
            let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
            let mut config = self.remote_config().await?;
            let mut current = self.current.lock().await;
            if self.generation.load(Ordering::Acquire) != generation {
                return Err(ServerError::conflict(
                    "voice start was superseded by another control",
                ));
            }
            if self.rooms.busy(&control.session)
                || current.as_ref().is_some_and(|r| {
                    let state = r.owner.state();
                    !r.closing
                        && state.session == control.session
                        && !matches!(state.status.as_str(), "off" | "error")
                })
            {
                return Err(ServerError::conflict("session already has a voice room"));
            }
            if !close_current(&mut current).await {
                // a failed drain may not have published the terminal state.
                self.transition(&VoiceState::default());
            }
            // a newer control can supersede this start while teardown waits.
            if self.generation.load(Ordering::Acquire) != generation {
                return Err(ServerError::conflict(
                    "voice start was superseded by another control",
                ));
            }
            config.audio = ev_voice::audio::device::Config {
                input: std::env::var_os("EV_VOICE_INPUT")
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from),
                output: std::env::var_os("EV_VOICE_OUTPUT")
                    .filter(|s| !s.is_empty() && s != "none")
                    .map(PathBuf::from),
                discard_output: std::env::var_os("EV_VOICE_OUTPUT").is_some_and(|s| s == "none"),
            };
            let owner = Arc::new(VoiceOwner::new(config));
            let receiver = owner.subscribe();
            let sender = self.frames.clone();
            let state = self.state.clone();
            let relay_owner = owner.clone();
            let seal = CancellationToken::new();
            let relay = tokio::spawn(relay_frames(
                receiver,
                sender,
                state,
                seal.clone(),
                move || relay_owner.state(),
            ));
            // kept before the start is awaited: a caller that leaves then
            // drops this future, and a later stop must still find the owner.
            let running = current.insert(Running {
                owner,
                relay,
                seal,
                closing: false,
            });
            running
                .owner
                .control(client, control)
                .await
                .map_err(|e| ServerError::invalid(e.to_string()))
        } else {
            if control.action == "stop" {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
            let mut current = self.current.lock().await;
            if control.action == "stop" && current.as_ref().is_some_and(|r| r.closing) {
                close_current(&mut current).await;
                let off = VoiceState::default();
                self.transition(&off);
                return Ok(off);
            }
            if let Some(running) = current.as_ref() {
                running
                    .owner
                    .control(client, control)
                    .await
                    .map_err(|error| ServerError::invalid(error.to_string()))
            } else if control.action == "stop" {
                Ok(self.state())
            } else {
                Err(ServerError::invalid("no voice attachment is active"))
            }
        }
    }

    pub async fn close(&self) {
        tokio::join!(self.rooms.close(), self.dictation.close());
        self.generation.fetch_add(1, Ordering::AcqRel);
        let mut current = self.current.lock().await;
        close_current(&mut current).await;
        self.transition(&VoiceState::default());
    }
}
async fn relay_frames(
    mut receiver: broadcast::Receiver<Value>,
    sender: broadcast::Sender<Value>,
    state: Arc<Mutex<VoiceState>>,
    seal: CancellationToken,
    snapshot: impl Fn() -> VoiceState + Send + Sync + 'static,
) {
    let forward = async |receiver: &mut broadcast::Receiver<Value>, sealed: bool| {
        while !sealed || !receiver.is_empty() {
            let frame = match receiver.recv().await {
                Ok(frame) => frame,
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    json!({"type":"state","state":snapshot()})
                }
                Err(broadcast::error::RecvError::Closed) => break,
            };
            if frame["type"] == "state"
                && let Ok(next) = serde_json::from_value::<VoiceState>(frame["state"].clone())
            {
                *state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
            }
            let _ = sender.send(frame);
        }
    };
    if seal
        .run_until_cancelled(forward(&mut receiver, false))
        .await
        .is_none()
    {
        // the owner has joined; no new frames can arrive after the seal.
        forward(&mut receiver, true).await;
    }
}

struct Auth {
    providers: Arc<ev_provider::config::Store>,
    connection: ev_protocol::providers::Connection,
    codex: ev_provider::auth::CodexAuth,
}
impl TokenSource for Auth {
    fn credentials(&self, force: bool) -> Result<Credentials, Error> {
        self.credentials_cancellable(force, &AtomicBool::new(false))
    }
    fn credentials_cancellable(
        &self,
        force: bool,
        cancel: &AtomicBool,
    ) -> Result<Credentials, Error> {
        if self.connection.adapter != "codex" {
            return Err("realtime requires the configured Codex subscription".into());
        }
        self.providers.session_enabled(&self.connection)?;
        let credentials = self.codex.credentials(force, cancel)?;
        Ok(Credentials {
            token: credentials.token,
            account_id: credentials.account,
        })
    }
}
struct Host {
    sessions: Arc<ev_session::Manager>,
    targets: Arc<crate::targets::Targets>,
}
impl Host {
    fn remote(&self, machine: &str, client: &str) -> Result<Option<ev_client::Client>, Error> {
        self.targets
            .client(machine, client)
            .map_err(|error| Box::new(error) as Error)
    }
}
/// The `voice.record` command of an event a remote session records. The
/// voice owner's event names its utterance too, which the command, strict
/// about its fields, does not take.
fn remote_voice(event: Value) -> Result<ev_protocol::command::VoiceEvent, Error> {
    let voice: ev_protocol::Voice = serde_json::from_value(event)?;
    Ok(ev_protocol::command::VoiceEvent {
        action: voice.action,
        role: voice.role,
        text: voice.text,
    })
}
impl VoiceHost for Host {
    fn context(&self, machine: &str, session: &str) -> Result<String, Error> {
        if let Some(client) = self.remote(machine, "voice-context")? {
            let events = remote_events(client, session, &CancellationToken::new())?;
            context_from_replay(&events.replay, machine)
        } else {
            Ok(self.sessions.get(session)?.voice_context())
        }
    }
    fn submit(
        &self,
        machine: &str,
        session: &str,
        client: &str,
        input: &str,
        scope: SubmitScope<'_>,
        request: Request,
    ) -> Result<(), Error> {
        if request.correction && scope.turn.is_none() {
            return Err("a voice correction needs its original coding turn".into());
        }
        let input = ev_protocol::Input {
            id: input.into(),
            text: request.text,
            mode: "steer".into(),
            turn: scope.turn.map(Into::into),
            voice: Some(ev_protocol::VoiceInput {
                request: request.id,
                human: request.human_text,
                revision: request.revision,
                correction: request.correction,
            }),
            ..ev_protocol::Input::default()
        };
        let matches_owner = |status: ev_protocol::command::InputStatus| {
            status.incarnation.as_deref() == scope.incarnation
        };
        if let Some(client) = self.remote(machine, client)? {
            return match client.submit_voice_with_receipt(
                session,
                &input,
                scope.incarnation,
                Duration::from_secs(5),
            ) {
                Ok(()) => Ok(()),
                Err(failure) if failure.uncertain => {
                    Err(UncertainAdmission(failure.error.into()).into())
                }
                Err(failure) => Err(failure.error.into()),
            };
        }
        let owner = self.sessions.get(session)?;
        let id = input.id.clone();
        match owner.submit_receipt(client, input, scope.incarnation) {
            Ok(_) => Ok(()),
            Err(error) if error.code.as_str() == "unavailable" => {
                if owner.input_status(&id).is_ok_and(matches_owner) {
                    Ok(())
                } else {
                    Err(UncertainAdmission(error.into()).into())
                }
            }
            Err(error) => Err(error.into()),
        }
    }
    fn record(
        &self,
        machine: &str,
        session: &str,
        client: &str,
        event: Value,
    ) -> Result<(), Error> {
        if let Some(client) = self.remote(machine, client)? {
            client.record_voice_with_timeout(
                session,
                &remote_voice(event)?,
                Duration::from_secs(5),
            )?;
        } else {
            self.sessions.get(session)?.record_voice(client, event)?;
        }
        Ok(())
    }
    fn record_with_timeout(
        &self,
        machine: &str,
        session: &str,
        client: &str,
        event: Value,
        timeout: Duration,
    ) -> Result<(), Error> {
        if let Some(client) = self.remote(machine, client)? {
            client.record_voice_with_timeout(session, &remote_voice(event)?, timeout)?;
        } else {
            self.sessions.get(session)?.record_voice(client, event)?;
        }
        Ok(())
    }
    fn events(&self, machine: &str, session: &str) -> Result<TargetEvents, Error> {
        if let Some(client) = self.remote(machine, "voice-observer")? {
            remote_events(client, session, &CancellationToken::new())
        } else {
            local_events(self.sessions.get(session)?)
        }
    }
    fn attach(
        &self,
        machine: &str,
        session: &str,
        cancel: CancellationToken,
    ) -> Result<(String, TargetEvents), Error> {
        if let Some(client) = self.remote(machine, "voice-observer")? {
            let events = remote_events(client, session, &cancel)?;
            Ok((context_from_replay(&events.replay, machine)?, events))
        } else {
            Ok((
                self.sessions.get(session)?.voice_context(),
                self.events(machine, session)?,
            ))
        }
    }
}
fn local_events(session: Arc<ev_session::Session>) -> Result<TargetEvents, Error> {
    let mut subscription = session.subscribe(0)?;
    let replay = subscription.take_replay()?;
    let mut after = replay
        .last()
        .and_then(|event| event["seq"].as_u64())
        .unwrap_or_default();
    let (sender, receiver) = mpsc::sync_channel(1024);
    let cancel = Arc::new(AtomicBool::new(false));
    let stopped = cancel.clone();
    let thread = std::thread::spawn(move || {
        loop {
            if stopped.load(Ordering::Acquire) {
                return;
            }
            match subscription
                .receiver
                .recv_timeout(Duration::from_millis(50))
            {
                Ok(event) => {
                    let sequence = event["seq"].as_u64().unwrap_or_default();
                    let closed = sequence > 0 && event["type"] == "close";
                    if !send_local(&sender, event.event, &stopped) {
                        return;
                    }
                    after = after.max(sequence);
                    if closed {
                        return;
                    }
                }
                Err(_) if subscription.receiver.is_disconnected() => {
                    drop(subscription);
                    subscription = match session.subscribe(after) {
                        Ok(subscription) => subscription,
                        Err(error) => {
                            let _ = sender.try_send(Arc::new(
                                json!({"type":"voice.target.error","error":error.to_string()}),
                            ));
                            return;
                        }
                    };
                    let replay = match subscription.take_replay() {
                        Ok(replay) => replay,
                        Err(error) => {
                            let _ = sender.try_send(Arc::new(
                                json!({"type":"voice.target.error","error":error.to_string()}),
                            ));
                            return;
                        }
                    };
                    for event in replay {
                        let sequence = event["seq"].as_u64().unwrap_or_default();
                        let closed = sequence > 0 && event["type"] == "close";
                        if !send_local(&sender, Arc::new(event), &stopped) {
                            return;
                        }
                        after = after.max(sequence);
                        if closed {
                            return;
                        }
                    }
                }
                Err(_) => {}
            }
        }
    });
    Ok(TargetEvents {
        replay,
        receiver,
        guard: Box::new(LocalGuard {
            cancel,
            thread: Some(thread),
        }),
    })
}
fn send_local(
    sender: &mpsc::SyncSender<Arc<Value>>,
    mut event: Arc<Value>,
    cancel: &AtomicBool,
) -> bool {
    while !cancel.load(Ordering::Acquire) {
        match sender.try_send(event) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Disconnected(_)) => return false,
            Err(mpsc::TrySendError::Full(pending)) => event = pending,
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}
struct LocalGuard {
    cancel: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for LocalGuard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
struct RemoteGuard {
    cancel: CancellationToken,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Drop for RemoteGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
fn remote_events(
    client: ev_client::Client,
    session: &str,
    parent: &CancellationToken,
) -> Result<TargetEvents, Error> {
    let cancel = parent.child_token();
    let stopped = cancel.clone();
    let session = session.to_owned();
    let (sender, receiver) = mpsc::sync_channel(1024);
    let thread = std::thread::spawn(move || {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = sender.try_send(Arc::new(
                    json!({"type":"voice.target.error","error":error.to_string()}),
                ));
                return;
            }
        };
        let result = runtime.block_on(client.follow_raw(&session, 0, stopped.clone(), |event| {
            let sender = sender.clone();
            async move {
                let mut event = Arc::new(event);
                loop {
                    match sender.try_send(event) {
                        Ok(()) => return Ok(std::ops::ControlFlow::Continue(())),
                        Err(mpsc::TrySendError::Disconnected(_)) => {
                            return Ok(std::ops::ControlFlow::Break(()));
                        }
                        Err(mpsc::TrySendError::Full(queued)) => event = queued,
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
        }));
        if let Err(error) = result {
            let _ = sender.try_send(Arc::new(
                json!({"type":"voice.target.error","error":error.to_string()}),
            ));
        }
    });
    let guard = RemoteGuard {
        cancel: cancel.clone(),
        thread: Some(thread),
    };
    let mut replay = Vec::new();
    let mut bytes = 0_usize;
    loop {
        if cancel.is_cancelled() {
            return Err("voice target startup cancelled".into());
        }
        match receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(event) if event["type"] == "live" => {
                return Ok(TargetEvents {
                    replay,
                    receiver,
                    guard: Box::new(guard),
                });
            }
            Ok(event) if event["type"] == "voice.target.error" => {
                return Err(event["error"]
                    .as_str()
                    .unwrap_or("remote voice target failed")
                    .to_owned()
                    .into());
            }
            Ok(event) => {
                // this private replay queue has one owner; move its JSON without cloning.
                let event = Arc::try_unwrap(event)
                    .map_err(|_| "remote voice replay could not be retained")?;
                bytes += serde_json::to_vec(&event)?.len();
                if bytes > 66 << 20 {
                    return Err("remote voice replay exceeds journal bounds".into());
                }
                replay.push(event);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("remote session stream ended before its live state".into());
            }
        }
    }
}
fn context_from_replay(replay: &[Value], machine: &str) -> Result<String, Error> {
    let mut state = ev_protocol::authority::AuthoritativeState::default();
    for event in replay {
        if event["seq"].as_u64().unwrap_or_default() > 0 {
            state.apply(event)?;
        }
    }
    if state.closed {
        return Err("the session was closed".into());
    }
    Ok(state.voice_handoff(machine))
}

/// The server's voice service, started on first use.
fn service(app: &App) -> &Arc<Service> {
    app.voice.get_or_init(|| Arc::new(Service::new(app)))
}
pub(crate) fn state(call: Call) -> Pending {
    Box::pin(async move { Ok(json_response(service(&call.app).state())) })
}
/// Starts or stops the voice, or mutes or unmutes it: one per request.
pub(crate) fn control(call: Call) -> Pending {
    Box::pin(async move {
        #[derive(Default, serde::Deserialize)]
        #[serde(default, deny_unknown_fields)]
        struct Change {
            active: Option<bool>,
            muted: Option<bool>,
            machine: String,
            session: String,
        }
        let change: Change = call.json()?;
        let action = match (change.active, change.muted) {
            (Some(true), None) => "start",
            (Some(false), None) => "stop",
            (None, Some(true)) => "mute",
            (None, Some(false)) => "unmute",
            _ => {
                return Err(ServerError::invalid(
                    "change either active or muted, one per request",
                ));
            }
        };
        let control = Control {
            action: action.into(),
            machine: change.machine,
            session: change.session,
        };
        let voice = service(&call.app);
        Ok(json_response(voice.control(&call.client, control).await?))
    })
}
pub(crate) fn events(call: Call) -> Pending {
    Box::pin(async move { Ok(follow(call.app.clone(), service(&call.app))) })
}
fn follow(app: App, voice: &Service) -> Response {
    let (state, mut subscriber) = voice.subscribe();
    let (sender, receiver) =
        tokio::sync::mpsc::channel::<Result<Bytes, std::convert::Infallible>>(8);
    tokio::spawn(async move {
        let mut shutdown = app.shutdown.subscribe();
        let mut ping = crate::stream::heartbeat(&mut ev_protocol::Jitter::new());
        let initial = json!({"type":"state","state":state});
        if !send(&sender, initial).await {
            return;
        }
        loop {
            let frame = tokio::select! {
                ()=sender.closed()=>return,
                _=shutdown.changed()=>return,
                _=ping.tick()=>json!({"type":"ping"}),
                frame=subscriber.recv()=>match frame {
                    Ok(frame)=>frame,
                    // a slow reader missed frames: it gets the state as it
                    // is now and reads on, rather than a stream that ends.
                    Err(broadcast::error::RecvError::Lagged(_))=>json!({"type":"state","state":service(&app).state()}),
                    Err(broadcast::error::RecvError::Closed)=>return,
                },
            };
            if !send(&sender, frame).await {
                return;
            }
        }
    });
    (
        [
            ("Content-Type", "application/x-ndjson"),
            ("Cache-Control", "no-store"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response()
}
async fn send(
    sender: &tokio::sync::mpsc::Sender<Result<Bytes, std::convert::Infallible>>,
    frame: Value,
) -> bool {
    let Ok(mut bytes) = serde_json::to_vec(&frame) else {
        return false;
    };
    bytes.push(b'\n');
    tokio::time::timeout(Duration::from_secs(30), sender.send(Ok(Bytes::from(bytes))))
        .await
        .is_ok_and(|r| r.is_ok())
}

#[cfg(test)]
mod tests;

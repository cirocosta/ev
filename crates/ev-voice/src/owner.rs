//! One attachment per server, with backpressure isolated from session execution.
use crate::{
    Error,
    audio::device::Config as AudioConfig,
    context::head,
    controller::{self, Controller, Request},
    media,
    realtime::{self, TokenSource},
    tracker::{CorrectionTarget, Request as TrackedRequest, Tracker},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex as StdMutex,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Duration,
};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceState {
    pub status: String,
    pub machine: String,
    pub session: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<chrono::DateTime<chrono::Utc>>,
    pub voice: String,
    pub source: String,
    pub error: String,
}
impl Default for VoiceState {
    fn default() -> Self {
        Self {
            status: "off".into(),
            machine: String::new(),
            session: String::new(),
            since: None,
            voice: String::new(),
            source: String::new(),
            error: String::new(),
        }
    }
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub action: String,
    #[serde(default)]
    pub machine: String,
    #[serde(default)]
    pub session: String,
}
/// Guard keeps the underlying session subscription alive until voice detaches.
pub struct TargetEvents {
    pub replay: Vec<Value>,
    /// Live frames retain the session's immutable shared payload.
    pub receiver: Receiver<Arc<Value>>,
    pub guard: Box<dyn Send>,
}
/// The submission may have committed without a receipt. Keep tracking the
/// exact input rather than treating an ambiguous response as a refusal.
#[derive(Debug)]
pub struct UncertainAdmission(pub Error);
impl std::fmt::Display for UncertainAdmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for UncertainAdmission {}

/// Authoritative destination observed by the voice attachment.
#[derive(Clone, Copy)]
pub struct SubmitScope<'a> {
    pub incarnation: Option<&'a str>,
    pub turn: Option<&'a str>,
}

pub trait VoiceHost: Send + Sync {
    fn context(&self, machine: &str, session: &str) -> Result<String, Error>;
    fn submit(
        &self,
        machine: &str,
        session: &str,
        client: &str,
        input: &str,
        scope: SubmitScope<'_>,
        request: Request,
    ) -> Result<(), Error>;
    fn record(&self, machine: &str, session: &str, client: &str, event: Value)
    -> Result<(), Error>;
    fn events(&self, machine: &str, session: &str) -> Result<TargetEvents, Error>;
    fn record_with_timeout(
        &self,
        machine: &str,
        session: &str,
        client: &str,
        event: Value,
        _timeout: Duration,
    ) -> Result<(), Error> {
        self.record(machine, session, client, event)
    }

    fn attach(
        &self,
        machine: &str,
        session: &str,
        _cancel: CancellationToken,
    ) -> Result<(String, TargetEvents), Error> {
        Ok((
            self.context(machine, session)?,
            self.events(machine, session)?,
        ))
    }
}
pub struct OwnerConfig {
    pub auth: Arc<dyn TokenSource>,
    pub host: Arc<dyn VoiceHost>,
    pub realtime: realtime::Config,
    pub audio: AudioConfig,
}
struct Attachment {
    cancel: CancellationToken,
    controller: Arc<StdMutex<Option<Arc<Controller>>>>,
    task: tokio::task::JoinHandle<()>,
}
pub type TranscriptObserver = dyn Fn(Value) + Send + Sync;

pub struct VoiceOwner {
    config: Arc<OwnerConfig>,
    room: Option<(String, u64)>,
    media: Option<Arc<media::Open>>,
    observer: Option<Arc<TranscriptObserver>>,
    stop: CancellationToken,
    state: Arc<StdMutex<VoiceState>>,
    frames: broadcast::Sender<Value>,
    current: Mutex<Option<Attachment>>,
    control: Mutex<()>,
}
impl VoiceOwner {
    pub fn new(config: OwnerConfig) -> Self {
        let (frames, _) = broadcast::channel(256);
        Self {
            config: Arc::new(config),
            room: None,
            media: None,
            observer: None,
            stop: CancellationToken::new(),
            state: Arc::new(StdMutex::new(VoiceState::default())),
            frames,
            current: Mutex::new(None),
            control: Mutex::new(()),
        }
    }
    #[must_use]
    pub fn with_media(
        mut self,
        room: (String, u64),
        media: Arc<media::Open>,
        observer: Arc<TranscriptObserver>,
        stop: CancellationToken,
    ) -> Self {
        self.stop = stop;
        self.room = Some(room);
        self.media = Some(media);
        self.observer = Some(observer);
        self
    }
    pub fn state(&self) -> VoiceState {
        self.state.lock().expect("voice state mutex").clone()
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Value> {
        self.frames.subscribe()
    }
    pub async fn control(&self, client: &str, control: Control) -> Result<VoiceState, Error> {
        let _owner = self.control.lock().await;
        match control.action.as_str() {
            "start" => {
                if control.session.is_empty() {
                    return Err("voice start requires a session".into());
                }
                self.stop_current().await;
                let state = VoiceState {
                    status: "connecting".into(),
                    machine: control.machine.clone(),
                    session: control.session.clone(),
                    since: Some(chrono::Utc::now()),
                    voice: self.config.realtime.voice.clone(),
                    source: if self.media.is_some() {
                        "remote"
                    } else if self.config.audio.input.is_some()
                        || self.config.audio.output.is_some()
                        || self.config.audio.discard_output
                    {
                        "file"
                    } else {
                        "microphone"
                    }
                    .into(),
                    error: String::new(),
                };
                self.transition(&state);
                let cancel = self.stop.child_token();
                let controller = Arc::new(StdMutex::new(None));
                let context = AttachmentContext {
                    config: self.config.clone(),
                    room: self.room.clone(),
                    media: self.media.clone(),
                    observer: self.observer.clone(),
                    state: self.state.clone(),
                    frames: self.frames.clone(),
                    cancel: cancel.clone(),
                    controller: controller.clone(),
                    machine: control.machine,
                    session: control.session,
                    client: client.into(),
                };
                let task = tokio::spawn(async move {
                    context.run().await;
                });
                *self.current.lock().await = Some(Attachment {
                    cancel,
                    controller,
                    task,
                });
            }
            "stop" => {
                self.stop_current().await;
                self.transition(&VoiceState::default());
            }
            "mute" | "unmute" | "interrupt" => {
                let current = self.current.lock().await;
                let attachment = current
                    .as_ref()
                    .filter(|attachment| !attachment.cancel.is_cancelled())
                    .ok_or("no voice attachment is active")?;
                let controller = attachment
                    .controller
                    .lock()
                    .expect("voice controller mutex")
                    .clone()
                    .ok_or("voice is still connecting")?;
                if control.action == "interrupt" {
                    controller.interrupt();
                    return Ok(self.state());
                }
                let muted = control.action == "mute";
                controller.set_muted(muted);
                let mut state = self.state();
                state.status = if muted { "muted" } else { "live" }.into();
                self.transition(&state);
            }
            _ => return Err("voice action must be start, stop, mute or unmute".into()),
        }
        Ok(self.state())
    }
    fn transition(&self, state: &VoiceState) {
        *self.state.lock().expect("voice state mutex") = state.clone();
        let _ = self.frames.send(json!({"type":"state","state":state}));
    }
    async fn stop_current(&self) {
        let mut current = self.current.lock().await;
        if let Some(attachment) = current.as_mut() {
            attachment.cancel.cancel();
            // keep the task joinable if this control future is dropped.
            let _ = (&mut attachment.task).await;
            *current = None;
        }
    }
    pub async fn close(&self) {
        let _owner = self.control.lock().await;
        self.stop_current().await;
        self.transition(&VoiceState::default());
    }
}
impl Drop for VoiceOwner {
    fn drop(&mut self) {
        if let Ok(current) = self.current.try_lock()
            && let Some(attachment) = current.as_ref()
        {
            attachment.cancel.cancel();
        }
    }
}
struct Callbacks {
    submit: Arc<dyn Fn(Request) -> Result<(), Error> + Send + Sync>,
    transcript: Arc<dyn Fn(realtime::Event) -> Result<(), Error> + Send + Sync>,
    level: Arc<dyn Fn(f64, f64) + Send + Sync>,
    requests: mpsc::Receiver<Request>,
    lines: mpsc::Receiver<Value>,
}
struct Admissions {
    events: mpsc::Receiver<Arc<Value>>,
    requests: mpsc::Receiver<Request>,
    lines: mpsc::Receiver<Value>,
    said: String,
}
struct PendingCorrection {
    request: Request,
    original: String,
    deadline: tokio::time::Instant,
}

struct Submission {
    id: String,
    input: String,
    revision: u64,
    witnessed: bool,
    task: tokio::task::JoinHandle<Result<(), Error>>,
}
trait TalkOutput: Sync {
    fn cancellation(&self) -> CancellationToken;
    fn error(&self) -> Option<String>;
    fn update(&self, update: controller::Update) -> Result<(), Error>;
}
impl TalkOutput for Controller {
    fn cancellation(&self) -> CancellationToken {
        self.cancellation()
    }
    fn error(&self) -> Option<String> {
        self.error()
    }
    fn update(&self, update: controller::Update) -> Result<(), Error> {
        self.update(update)
    }
}
struct AttachmentContext {
    config: Arc<OwnerConfig>,
    room: Option<(String, u64)>,
    media: Option<Arc<media::Open>>,
    observer: Option<Arc<TranscriptObserver>>,
    state: Arc<StdMutex<VoiceState>>,
    frames: broadcast::Sender<Value>,
    cancel: CancellationToken,
    controller: Arc<StdMutex<Option<Arc<Controller>>>>,
    machine: String,
    session: String,
    client: String,
}
impl AttachmentContext {
    fn journal_event(&self, mut event: Value) -> Value {
        if let Some((room, generation)) = &self.room {
            event["room"] = json!(room);
            event["generation"] = json!(generation);
        }
        event
    }

    async fn run(self) {
        let result = self.attach().await;
        let user_cancelled = self.cancel.is_cancelled();
        self.cancel.cancel();
        let controller = self
            .controller
            .lock()
            .expect("voice controller mutex")
            .take();
        if let Some(controller) = controller {
            let _ = controller.close().await;
        }
        let mut state = self.state.lock().expect("voice state mutex");
        state.status = if result.is_err() && !user_cancelled {
            "error"
        } else {
            "off"
        }
        .into();
        if let Err(error) = result
            && !user_cancelled
        {
            state.error = error.to_string();
        }
        let _ = self.frames.send(json!({"type":"state","state":*state}));
    }
    async fn attach(&self) -> Result<(), Error> {
        let (context, events) = self.target().await?;
        let tracker = Arc::new(StdMutex::new(Tracker::default()));
        prime_tracker(&tracker, &events.replay)?;
        let incarnation = events
            .replay
            .iter()
            .find(|event| event["type"] == "session" && event["seq"] == 1)
            .and_then(|event| event["session"]["incarnation"].as_str())
            .map(str::to_owned);
        let (event_tx, event_rx) = mpsc::channel(256);
        let follow_cancel = self.cancel.child_token();
        let cancel = follow_cancel.clone();
        let (ended_tx, ended_rx) = tokio::sync::oneshot::channel();
        let follow = tokio::task::spawn_blocking(move || {
            let _guard = events.guard;
            while !cancel.is_cancelled() {
                match events.receiver.recv_timeout(Duration::from_millis(50)) {
                    Ok(event) => {
                        if event_tx.blocking_send(event).is_err() {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            let _ = ended_tx.send(());
        });
        let Callbacks {
            submit,
            transcript,
            level,
            requests,
            lines,
        } = self.callbacks();
        let started = Controller::start_cancellable(
            controller::Config {
                auth: self.config.auth.clone(),
                realtime: self.config.realtime.clone(),
                context,
                audio: self.config.audio.clone(),
                submit,
                transcript,
                level,
            },
            &self.cancel,
            self.media.clone(),
        )
        .await;
        let controller = match started {
            Ok(controller) => controller,
            Err(error) => {
                follow_cancel.cancel();
                drop(event_rx);
                let _ = ended_rx.await;
                let _ = follow.await;
                return Err(error);
            }
        };
        *self.controller.lock().expect("voice controller mutex") = Some(controller.clone());
        let mut streams = Admissions {
            events: event_rx,
            requests,
            lines,
            said: String::new(),
        };
        let outcome: Result<(), Error> = async {
            self.config.host.record(
                &self.machine,
                &self.session,
                &self.client,
                self.journal_event(json!({"action":"start"})),
            )?;
            {
                let mut state = self.state.lock().expect("voice state mutex");
                state.status = "live".into();
                let _ = self.frames.send(json!({"type":"state","state":*state}));
            }
            self.talk(controller.as_ref(), &tracker, &mut streams, incarnation)
                .await
        }
        .await;
        let close = controller.close().await;
        let drained = self
            .drain_lines(
                &mut streams,
                std::time::Instant::now() + Duration::from_secs(5),
            )
            .await;
        follow_cancel.cancel();
        drop(streams);
        let _ = ended_rx.await;
        let _ = follow.await;
        *self.controller.lock().expect("voice controller mutex") = None;
        let record = self.config.host.record(
            &self.machine,
            &self.session,
            &self.client,
            self.journal_event(json!({"action":"end"})),
        );
        outcome.and(close).and(drained).and(record)
    }
    fn callbacks(&self) -> Callbacks {
        let (request_tx, requests) = mpsc::channel(64);
        let submit = Arc::new(move |request: Request| {
            request_tx
                .try_send(request)
                .map_err(|_| "voice request queue full".into())
        });
        let (line_tx, lines) = mpsc::channel(64);
        let frames = self.frames.clone();
        let observer = self.observer.clone();
        let transcript = Arc::new(move |event: realtime::Event| {
            let id = if event.transcript_id.is_empty() {
                &event.item_id
            } else {
                &event.transcript_id
            };
            let text = head(&event.text, 4096);
            let frame = json!({"type":"transcript","id":id,"role":event.role,"text":text,"final":event.final_});
            if let Some(observer) = &observer {
                observer(frame.clone());
            }
            let _ = frames.send(frame);
            if event.final_ {
                let mut record = json!({"action":"utterance","role":event.role,"text":text});
                // the controller normally assigns a stable local ID even without provider IDs.
                if !id.is_empty() {
                    record["utterance_id"] = json!(id);
                }
                line_tx
                    .try_send(record)
                    .map_err(|_| "voice transcript queue full")?;
            }
            Ok(())
        });
        let frames = self.frames.clone();
        let level = Arc::new(move |mic, out| {
            let _ = frames.send(json!({"type":"level","mic":mic,"out":out}));
        });
        Callbacks {
            submit,
            transcript,
            level,
            requests,
            lines,
        }
    }
    async fn target(&self) -> Result<(String, TargetEvents), Error> {
        let host = self.config.host.clone();
        let machine = self.machine.clone();
        let session = self.session.clone();
        let cancel = self.cancel.clone();
        tokio::task::spawn_blocking(move || host.attach(&machine, &session, cancel))
            .await
            .map_err(|_| "voice target startup worker failed")?
    }
    async fn talk(
        &self,
        controller: &impl TalkOutput,
        tracker: &Arc<StdMutex<Tracker>>,
        streams: &mut Admissions,
        incarnation: Option<String>,
    ) -> Result<(), Error> {
        let ended = controller.cancellation();
        let mut submitting: Option<Submission> = None;
        let mut original: Option<(String, String)> = None;
        let mut correction: Option<PendingCorrection> = None;
        // A prolonged outage must not grow the attachment's receipt cache.
        let mut unresolved = VecDeque::<String>::new();
        let outcome: Result<(), Error> = async {
            loop {
                if submitting.is_none()
                    && !self.cancel.is_cancelled()
                    && !ended.is_cancelled()
                    && let Some(pending) = correction.take()
                {
                    let target = tracker.lock().expect("voice tracker mutex")
                        .correction_target(&pending.original);
                    match target {
                        CorrectionTarget::Current(turn) => {
                            submitting = Some(self.start_submit(
                                pending.request, tracker, incarnation.clone(), Some(turn),
                            ));
                        }
                        CorrectionTarget::Waiting
                            if tokio::time::Instant::now() < pending.deadline =>
                        {
                            correction = Some(pending);
                        }
                        CorrectionTarget::Waiting => self.reject_correction(
                            controller, pending.request,
                            "the original request did not reach a coding turn in time",
                        )?,
                        CorrectionTarget::Unavailable => self.reject_correction(
                            controller, pending.request,
                            "the original request's coding turn is no longer active",
                        )?,
                    }
                }
                tokio::select! {
                biased;
                () = self.cancel.cancelled() => return Ok(()),
                () = ended.cancelled() => return Err(controller.error().unwrap_or_else(|| "voice attachment ended".into()).into()),
                () = async { tokio::time::sleep_until(correction.as_ref().expect("pending correction").deadline).await }, if submitting.is_none() && correction.is_some() => {},
                request = streams.requests.recv(), if submitting.is_none() => {
                    let request = request.ok_or("voice request admission closed")?;
                    let deadline=std::time::Instant::now()+Duration::from_secs(5);
                    self.drain_lines(streams,deadline).await?;
                    if !request.human_text.trim().is_empty(){self.record_line(json!({"action":"utterance","role":"user","text":head(&request.human_text,4096),"utterance_id":request.human_id}),&mut streams.said,deadline).await?;}
                    if request.correction {
                        if let Some((id, input)) = &original
                            && id == &request.id
                        {
                            correction = Some(PendingCorrection {
                                request,
                                original: input.clone(),
                                deadline: tokio::time::Instant::now() + Duration::from_secs(2),
                            });
                        } else {
                            self.reject_correction(controller, request, "the original request is unknown")?;
                        }
                    } else {
                        if let Some(pending) = correction.take() {
                            self.reject_correction(
                                controller, pending.request,
                                "a newer voice request arrived before the original was delivered",
                            )?;
                        }
                        let submission = self.start_submit(request, tracker, incarnation.clone(), None);
                        original = Some((submission.id.clone(), submission.input.clone()));
                        submitting = Some(submission);
                    }
                },
                result = async { (&mut submitting.as_mut().expect("submission").task).await }, if submitting.is_some() => {
                    let submission = submitting.take().expect("completed submission");
                    if let Err(error) = result.map_err(|_| "voice request worker failed")?
                        && !submission.witnessed
                    {
                        let uncertain = error.is::<UncertainAdmission>();
                        if uncertain {
                            if unresolved.len() == 64
                                && let Some(old) = unresolved.pop_front()
                            {
                                tracker.lock().expect("voice tracker mutex").forget(&old);
                            }
                            unresolved.push_back(submission.input.clone());
                        } else {
                            tracker.lock().expect("voice tracker mutex").forget(&submission.input);
                        }
                        let text = if uncertain {
                            "The session did not confirm admission; the request may still run. Do not claim success or resend it.".into()
                        } else {
                            format!("The session refused the request: {error}. Do not claim success or retry automatically.")
                        };
                        let status = if uncertain { "uncertain" } else { "failed" };
                        let _ = self.frames.send(json!({"type":"request","id":submission.id,"input":submission.input,"text":text,"status":status,"revision":submission.revision}));
                        controller.update(controller::Update { id:submission.id, revision:submission.revision, text, final_:!uncertain })?;
                    }
                },
                line = streams.lines.recv() => {
                    let line = line.ok_or("voice transcript admission closed")?;
                    self.record_line(line,&mut streams.said,std::time::Instant::now()+Duration::from_secs(5)).await?;
                },
                event = streams.events.recv() => {
                    let event = event.ok_or("lost the session's events")?;
                    if event["type"]=="voice.target.error" {return Err(event["error"].as_str().unwrap_or("lost the session's events").to_owned().into());}
                    for update in tracker.lock().expect("voice tracker mutex").apply(&event)? {
                        if update.status == "accepted" {
                            if let Some(submission) = &mut submitting
                                && update.input == submission.input
                            {
                                submission.witnessed = true;
                            }
                            unresolved.retain(|id| id != &update.input);
                        }
                        if !update.status.is_empty() { let _=self.frames.send(json!({"type":"request","id":update.update.id,"input":update.input,"text":update.update.text,"status":update.status,"revision":update.update.revision})); }
                        controller.update(update.update)?;
                    }
                }
            } }
        }.await;
        // Keep the attachment's worker joinable before a successor can open.
        // Queued requests are not started after cancellation.
        if let Some(submission) = submitting {
            // Stop capture/playback promptly without dropping the in-flight
            // write or letting a new attachment inherit its completion.
            ended.cancel();
            let _ = submission.task.await;
        }
        outcome
    }
    async fn drain_lines(
        &self,
        streams: &mut Admissions,
        deadline: std::time::Instant,
    ) -> Result<(), Error> {
        while let Ok(line) = streams.lines.try_recv() {
            self.record_line(line, &mut streams.said, deadline).await?;
        }
        Ok(())
    }
    async fn record_line(
        &self,
        line: Value,
        said: &mut String,
        deadline: std::time::Instant,
    ) -> Result<(), Error> {
        let human = line["role"] == "user";
        let text = line["text"].as_str().unwrap_or_default().trim().to_owned();
        let key = format!(
            "{}\0{text}",
            line["utterance_id"].as_str().unwrap_or_default()
        );
        let identified = line["utterance_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty());
        if text.is_empty() || human && identified && key == *said {
            return Ok(());
        }
        let timeout = deadline.saturating_duration_since(std::time::Instant::now());
        if timeout.is_zero() {
            return Err("voice transcript drain timed out; its outcome may be incomplete".into());
        }
        let host = self.config.host.clone();
        let machine = self.machine.clone();
        let session = self.session.clone();
        let client = self.client.clone();
        let line = self.journal_event(line);
        tokio::task::spawn_blocking(move || {
            host.record_with_timeout(&machine, &session, &client, line, timeout)
        })
        .await
        .map_err(|_| "voice transcript worker failed")??;
        if human {
            *said = if identified { key } else { String::new() };
        }
        Ok(())
    }
    fn reject_correction(
        &self,
        controller: &impl TalkOutput,
        request: Request,
        reason: &str,
    ) -> Result<(), Error> {
        let text = format!(
            "The transcript correction was not applied: {reason}. The original request may have run. Do not resend it automatically."
        );
        let _ = self.frames.send(json!({"type":"request","id":request.id,"input":"","text":text,"status":"failed","revision":request.revision}));
        controller.update(controller::Update {
            id: request.id,
            revision: request.revision,
            text,
            final_: true,
        })
    }
    fn start_submit(
        &self,
        request: Request,
        tracker: &StdMutex<Tracker>,
        incarnation: Option<String>,
        turn: Option<String>,
    ) -> Submission {
        let host = self.config.host.clone();
        let machine = self.machine.clone();
        let session = self.session.clone();
        let client = self.client.clone();
        let cancel = self.cancel.clone();
        let input = uuid::Uuid::new_v4().simple().to_string();
        let id = request.id.clone();
        let revision = request.revision;
        tracker
            .lock()
            .expect("voice tracker mutex")
            .track(TrackedRequest {
                id: id.clone(),
                input: input.clone(),
                revision,
            });
        let _ = self.frames.send(json!({"type":"request","id":id,"input":input,"text":request.human_text,"status":"sent","revision":revision}));
        let worker_input = input.clone();
        let task = tokio::task::spawn_blocking(move || {
            if cancel.is_cancelled() {
                return Err("voice attachment is ending".into());
            }
            host.submit(
                &machine,
                &session,
                &client,
                &worker_input,
                SubmitScope {
                    incarnation: incarnation.as_deref(),
                    turn: turn.as_deref(),
                },
                request,
            )
        });
        Submission {
            id,
            input,
            revision,
            witnessed: false,
            task,
        }
    }
}

fn prime_tracker(tracker: &StdMutex<Tracker>, replay: &[Value]) -> Result<(), Error> {
    let mut tracker = tracker.lock().expect("voice tracker mutex");
    for event in replay {
        tracker.apply(event)?;
    }
    tracker.apply(&json!({"type":"live"}))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Missing {
        calls: Arc<AtomicUsize>,
    }
    impl VoiceHost for Missing {
        fn context(&self, _machine: &str, _session: &str) -> Result<String, Error> {
            self.calls.fetch_add(1, Ordering::AcqRel);
            Err("fixture session unavailable".into())
        }
        fn submit(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: SubmitScope<'_>,
            _: Request,
        ) -> Result<(), Error> {
            panic!("no submission before successful startup")
        }
        fn record(&self, _: &str, _: &str, _: &str, _: Value) -> Result<(), Error> {
            panic!("no recording before successful startup")
        }
        fn events(&self, _: &str, _: &str) -> Result<TargetEvents, Error> {
            panic!("no follow for a failed target")
        }
    }
    #[test]
    fn transcript_callback_shares_the_line_id() {
        let owner = VoiceOwner::new(OwnerConfig {
            auth: Arc::new(realtime::Credentials {
                token: "fixture".into(),
                account_id: "fixture".into(),
            }),
            host: Arc::new(Missing {
                calls: Arc::default(),
            }),
            realtime: realtime::Config::default(),
            audio: AudioConfig::default(),
        });
        let mut frames = owner.subscribe();
        let mut callbacks = AttachmentContext {
            config: owner.config.clone(),
            room: None,
            media: None,
            observer: None,
            state: owner.state.clone(),
            frames: owner.frames.clone(),
            cancel: owner.stop.clone(),
            controller: Arc::default(),
            machine: String::new(),
            session: "s".into(),
            client: "client".into(),
        }
        .callbacks();
        for (transcript, item, expected) in [("t1", "item", "t1"), ("", "t1", "t1"), ("", "", "")] {
            let mut event = realtime::Event {
                transcript_id: transcript.into(),
                item_id: item.into(),
                role: "assistant".into(),
                text: "Okay".into(),
                ..Default::default()
            };
            (callbacks.transcript)(event.clone()).unwrap();
            assert_eq!(frames.try_recv().unwrap()["id"], expected);
            assert!(callbacks.lines.try_recv().is_err());
            event.final_ = true;
            (callbacks.transcript)(event).unwrap();
            assert_eq!(frames.try_recv().unwrap()["id"], expected);
            let line = callbacks.lines.try_recv().unwrap();
            assert_eq!(line["text"], "Okay");
            assert_eq!(
                line["utterance_id"].as_str(),
                (!expected.is_empty()).then_some(expected)
            );
        }
    }

    #[tokio::test]
    async fn idle_owner_is_lazy_and_failed_startup_keeps_error_visible() {
        let calls = Arc::new(AtomicUsize::new(0));
        let owner = VoiceOwner::new(OwnerConfig {
            auth: Arc::new(realtime::Credentials {
                token: "fixture".into(),
                account_id: "fixture".into(),
            }),
            host: Arc::new(Missing {
                calls: calls.clone(),
            }),
            realtime: realtime::Config::default(),
            audio: AudioConfig::default(),
        });
        assert_eq!(calls.load(Ordering::Acquire), 0);
        assert_eq!(owner.state().status, "off");
        let mut updates = owner.subscribe();
        let state = owner
            .control(
                "client",
                Control {
                    action: "start".into(),
                    machine: String::new(),
                    session: "s".into(),
                },
            )
            .await
            .unwrap();
        assert_eq!(state.status, "connecting");
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let event = updates.recv().await.unwrap();
                if event["state"]["status"] == "error" {
                    assert_eq!(event["state"]["error"], "fixture session unavailable");
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::Acquire), 1);
        owner.close().await;
        assert_eq!(owner.state().status, "off");
    }
    #[tokio::test]
    async fn invalid_control_does_not_open_any_resource() {
        let calls = Arc::new(AtomicUsize::new(0));
        let owner = VoiceOwner::new(OwnerConfig {
            auth: Arc::new(realtime::Credentials {
                token: "fixture".into(),
                account_id: "fixture".into(),
            }),
            host: Arc::new(Missing {
                calls: calls.clone(),
            }),
            realtime: realtime::Config::default(),
            audio: AudioConfig::default(),
        });
        for action in ["mute", "unmute", "unknown"] {
            assert!(
                owner
                    .control(
                        "client",
                        Control {
                            action: action.into(),
                            machine: String::new(),
                            session: String::new()
                        }
                    )
                    .await
                    .is_err()
            );
        }
        assert_eq!(calls.load(Ordering::Acquire), 0);
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Guard(Arc<AtomicUsize>);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::AcqRel);
        }
    }
    struct Host {
        dropped: Arc<AtomicUsize>,
        source: std::sync::Mutex<Option<std::sync::mpsc::Receiver<Arc<Value>>>>,
        _sender: std::sync::mpsc::Sender<Arc<Value>>,
        fail_record: bool,
        hold_submit: StdMutex<Option<(tokio::sync::oneshot::Sender<()>, Receiver<()>)>>,
        receipt_before_reply: std::sync::atomic::AtomicBool,
        log: StdMutex<Vec<Value>>,
    }
    impl VoiceHost for Host {
        fn context(&self, _: &str, _: &str) -> Result<String, Error> {
            Ok("fixture history".into())
        }
        fn submit(
            &self,
            _: &str,
            _: &str,
            _: &str,
            input: &str,
            scope: SubmitScope<'_>,
            request: Request,
        ) -> Result<(), Error> {
            let receipt_before_reply = self.receipt_before_reply.load(Ordering::Acquire);
            if receipt_before_reply {
                self.log
                    .lock()
                    .unwrap()
                    .push(json!({"action":"admitted","input":input}));
                self._sender
                    .send(Arc::new(json!({
                        "type":"input","seq":2,"time":"2026-12-19T00:00:00Z",
                        "input":{"id":input,"text":"work","mode":"steer"}
                    })))
                    .unwrap();
            }
            if let Some((entered, release)) = self.hold_submit.lock().unwrap().take() {
                let _ = entered.send(());
                release
                    .recv_timeout(Duration::from_secs(5))
                    .expect("test must explicitly release the held submission");
            }
            if receipt_before_reply {
                return Err(UncertainAdmission("fixture lost submit reply".into()).into());
            }
            self.log
                .lock()
                .unwrap()
                .push(json!({"action":"submitted","input":input,"revision":request.revision,"turn":scope.turn,"text":request.human_text}));
            Ok(())
        }
        fn record(&self, _: &str, _: &str, _: &str, event: Value) -> Result<(), Error> {
            if self.fail_record {
                Err("fixture transcript storage failed".into())
            } else {
                self.log.lock().unwrap().push(event);
                Ok(())
            }
        }
        fn events(&self, _: &str, _: &str) -> Result<TargetEvents, Error> {
            Ok(TargetEvents {
                replay: Vec::new(),
                receiver: self.source.lock().unwrap().take().unwrap(),
                guard: Box::new(Guard(self.dropped.clone())),
            })
        }
    }
    fn host(fail_record: bool) -> Arc<Host> {
        let (sender, source) = std::sync::mpsc::channel();
        Arc::new(Host {
            dropped: Arc::new(AtomicUsize::new(0)),
            source: std::sync::Mutex::new(Some(source)),
            _sender: sender,
            fail_record,
            hold_submit: StdMutex::new(None),
            receipt_before_reply: std::sync::atomic::AtomicBool::new(false),
            log: StdMutex::new(Vec::new()),
        })
    }
    async fn wait_error(owner: &VoiceOwner, frames: &mut broadcast::Receiver<Value>) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if frames.recv().await.unwrap()["state"]["status"] == "error" {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(owner.state().status, "error");
    }
    #[tokio::test]
    async fn controller_start_failure_joins_the_observer_before_owner_completion() {
        let host = host(false);
        let owner = VoiceOwner::new(OwnerConfig {
            host: host.clone(),
            auth: Arc::new(realtime::Credentials {
                token: "fixture".into(),
                account_id: "fixture".into(),
            }),
            realtime: realtime::Config {
                model: "unsupported".into(),
                ..realtime::Config::default()
            },
            audio: AudioConfig {
                discard_output: true,
                ..AudioConfig::default()
            },
        });
        let mut frames = owner.subscribe();
        owner
            .control(
                "client",
                Control {
                    action: "start".into(),
                    machine: String::new(),
                    session: "s".into(),
                },
            )
            .await
            .unwrap();
        wait_error(&owner, &mut frames).await;
        assert_eq!(host.dropped.load(Ordering::Acquire), 1);
        owner.close().await;
    }
    #[tokio::test]
    async fn transcript_start_failure_closes_transport_and_joins_observer() {
        let fixture = crate::test_support::Transport::start().await;
        let host = host(true);
        let owner = VoiceOwner::new(OwnerConfig {
            host: host.clone(),
            auth: fixture.auth.clone(),
            realtime: fixture.config.clone(),
            audio: AudioConfig {
                discard_output: true,
                ..AudioConfig::default()
            },
        });
        let mut frames = owner.subscribe();
        owner
            .control(
                "client",
                Control {
                    action: "start".into(),
                    machine: String::new(),
                    session: "s".into(),
                },
            )
            .await
            .unwrap();
        wait_error(&owner, &mut frames).await;
        assert_eq!(host.dropped.load(Ordering::Acquire), 1);
        assert!(
            owner
                .state()
                .error
                .contains("fixture transcript storage failed")
        );
        owner.close().await;
        fixture.close().await;
    }
    struct TestDevice(Arc<std::sync::atomic::AtomicBool>);
    impl media::Port for TestDevice {
        fn generation(&self) -> u64 {
            0
        }
        fn play(&self, _: Vec<u8>, _: u64) -> Result<(), Error> {
            Ok(())
        }
        fn interrupt(&self, _: u64) {}
        fn set_muted(&self, _: bool) {}
        fn error(&self) -> Option<String> {
            None
        }
        fn close(&mut self) -> Result<(), Error> {
            assert!(self.0.swap(false, Ordering::AcqRel));
            Ok(())
        }
    }

    #[tokio::test]
    async fn dropped_end_still_joins_before_same_session_start() {
        use crate::test_support::Transport;

        let a = Transport::with_final_events(vec![json!({
            "type":"response.output_text.done", "item_id":"late", "text":"late from A"
        })])
        .await;
        let b = Transport::start().await;
        let host_a = host(false);
        let (entered, submitting) = tokio::sync::oneshot::channel();
        let (resume, release) = std::sync::mpsc::channel();
        *host_a.hold_submit.lock().unwrap() = Some((entered, release));
        let config = |transport: &Transport, host: Arc<Host>| OwnerConfig {
            host,
            auth: transport.auth.clone(),
            realtime: transport.config.clone(),
            audio: AudioConfig::default(),
        };
        let occupied = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let device = occupied.clone();
        let mut owner = VoiceOwner::new(config(&a, host_a));
        owner.media = Some(Arc::new(move |_| {
            assert!(
                !device.swap(true, Ordering::AcqRel),
                "device opened before release"
            );
            Ok(media::Opened {
                capture: Box::pin(futures_util::stream::pending()),
                port: Box::new(TestDevice(device.clone())),
            })
        }));
        let command = |action: &str| Control {
            action: action.into(),
            machine: String::new(),
            session: "s".into(),
        };
        let mut frames = owner.subscribe();
        owner.control("client", command("start")).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while frames.recv().await.unwrap()["state"]["status"] != "live" {}
        })
        .await
        .unwrap();
        a.events.send(json!({"type":"delegation.created","delegation":{"id":"d","target":"client","input":"fixture"}})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), submitting)
            .await
            .unwrap()
            .unwrap();
        {
            let mut end = std::pin::pin!(owner.control("client", command("stop")));
            assert!(futures_util::poll!(&mut end).is_pending());
        }

        // each loopback transport accepts one call; A still holds its own config.
        owner.config = Arc::new(config(&b, host(false)));
        {
            let mut start = std::pin::pin!(owner.control("client", command("start")));
            assert!(
                futures_util::poll!(&mut start).is_pending(),
                "Start did not wait for A"
            );
            assert!(occupied.load(Ordering::Acquire));
            resume.send(()).unwrap();
            tokio::time::timeout(Duration::from_secs(5), start)
                .await
                .unwrap()
                .unwrap();
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut late = false;
            let mut statuses = Vec::new();
            loop {
                let frame = frames.recv().await.unwrap();
                late |= frame["text"] == "late from A";
                if let Some(status) = frame["state"]["status"].as_str() {
                    assert!(late, "A's late frame must precede B's start");
                    statuses.push(status.to_owned());
                    if status == "live" {
                        break;
                    }
                }
            }
            assert_eq!(statuses, ["off", "connecting", "live"]);
        })
        .await
        .unwrap();
        assert!(occupied.load(Ordering::Acquire));
        assert_eq!(owner.state().status, "live");
        assert_eq!(owner.state().session, "s");
        owner.close().await;
        a.close().await;
        b.close().await;
    }

    #[tokio::test]
    async fn a_held_submit_reply_does_not_delay_the_journal_receipt() {
        struct Sink(CancellationToken);
        impl TalkOutput for Sink {
            fn cancellation(&self) -> CancellationToken {
                self.0.clone()
            }
            fn error(&self) -> Option<String> {
                None
            }
            fn update(&self, _: controller::Update) -> Result<(), Error> {
                Ok(())
            }
        }
        let host = host(false);
        host.receipt_before_reply.store(true, Ordering::Release);
        let (entered, submitting) = tokio::sync::oneshot::channel();
        let (resume, release) = std::sync::mpsc::channel();
        *host.hold_submit.lock().unwrap() = Some((entered, release));
        let receiver = host.source.lock().unwrap().take().unwrap();
        let (frames, mut seen) = broadcast::channel(16);
        let cancel = CancellationToken::new();
        let context = AttachmentContext {
            config: Arc::new(OwnerConfig {
                host: host.clone(),
                auth: Arc::new(realtime::Credentials {
                    token: "fixture".into(),
                    account_id: "fixture".into(),
                }),
                realtime: realtime::Config::default(),
                audio: AudioConfig::default(),
            }),
            room: None,
            media: None,
            observer: None,
            state: Arc::new(StdMutex::new(VoiceState::default())),
            frames,
            cancel: cancel.clone(),
            controller: Arc::new(StdMutex::new(None)),
            machine: String::new(),
            session: "s".into(),
            client: "client".into(),
        };
        let (journal, events) = mpsc::channel(16);
        let (submit, requests) = mpsc::channel(1);
        let (_lines, lines) = mpsc::channel(1);
        let mut streams = Admissions {
            events,
            requests,
            lines,
            said: String::new(),
        };
        let tracker = Arc::new(StdMutex::new(Tracker::default()));
        prime_tracker(&tracker, &[json!({
            "type":"session","seq":1,"time":"2026-12-19T00:00:00Z",
            "session":{"id":"a".repeat(32),"cwd":"/work","settings":{"provider":"codex","model":"m"}}
        })]).unwrap();
        let sink = Sink(CancellationToken::new());
        let route = context.talk(&sink, &tracker, &mut streams, None);
        let exercise = async {
            submit
                .send(Request {
                    id: "handoff".into(),
                    revision: 1,
                    correction: false,
                    human_id: String::new(),
                    human_text: String::new(),
                    text: "work".into(),
                })
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(3), submitting)
                .await
                .unwrap()
                .unwrap();
            let admitted = receiver
                .try_recv()
                .expect("fixture commits before holding the reply");
            let input = admitted["input"]["id"].as_str().unwrap().to_owned();
            journal.send(admitted).await.unwrap();
            let while_held = tokio::time::timeout(Duration::from_millis(500), async {
                loop {
                    let frame = seen.recv().await.unwrap();
                    if frame["status"] == "accepted" {
                        return frame["input"].as_str().unwrap().to_owned();
                    }
                }
            })
            .await;
            // Release before the assertion so the baseline cannot strand a worker.
            resume.send(()).unwrap();
            assert_eq!(
                while_held.expect("journal receipt must arrive before the held submit reply"),
                input
            );
            for (seq, kind, key, payload) in [
                (3, "turn.start", "turn_start", json!({"id":"turn"})),
                (
                    4,
                    "message",
                    "message",
                    json!({"role":"user","text":"work","input":input}),
                ),
                (
                    5,
                    "message",
                    "message",
                    json!({"role":"assistant","text":"Finished."}),
                ),
                (
                    6,
                    "turn.end",
                    "turn_end",
                    json!({"id":"turn","status":"done"}),
                ),
            ] {
                let mut event = json!({"type":kind,"seq":seq,"time":"2026-12-19T00:00:00Z"});
                event[key] = payload;
                journal.send(Arc::new(event)).await.unwrap();
            }
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let frame = seen.recv().await.unwrap();
                    assert!(
                        !matches!(frame["status"].as_str(), Some("uncertain" | "failed")),
                        "a lost acknowledgement must not override a witnessed receipt"
                    );
                    if frame["status"] == "done" {
                        assert_eq!(frame["input"], input);
                        assert_eq!(frame["text"], "Finished.");
                        break;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(
                host.log
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| e["action"] == "admitted")
                    .count(),
                1
            );
            cancel.cancel();
        };
        let (outcome, ()) = tokio::join!(route, exercise);
        outcome.unwrap();
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CorrectionCase {
        Early,
        Stale,
        Superseded,
    }

    async fn correction_case(case: CorrectionCase) {
        struct Sink(CancellationToken);
        impl TalkOutput for Sink {
            fn cancellation(&self) -> CancellationToken {
                self.0.clone()
            }
            fn error(&self) -> Option<String> {
                None
            }
            fn update(&self, _: controller::Update) -> Result<(), Error> {
                Ok(())
            }
        }

        async fn frame(
            seen: &mut broadcast::Receiver<Value>,
            predicate: impl Fn(&Value) -> bool,
        ) -> Value {
            tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let value = seen.recv().await.unwrap();
                    if predicate(&value) {
                        return value;
                    }
                }
            })
            .await
            .expect("expected owner update")
        }

        fn request(id: &str, revision: u64) -> Request {
            Request {
                id: id.into(),
                revision,
                correction: revision > 1,
                human_id: "line".into(),
                human_text: if revision > 1 {
                    "corrected"
                } else {
                    "original"
                }
                .into(),
                text: "work".into(),
            }
        }

        let host = host(false);
        let (frames, mut seen) = broadcast::channel(32);
        let cancel = CancellationToken::new();
        let context = AttachmentContext {
            config: Arc::new(OwnerConfig {
                host: host.clone(),
                auth: Arc::new(realtime::Credentials {
                    token: "fixture".into(),
                    account_id: "fixture".into(),
                }),
                realtime: realtime::Config::default(),
                audio: AudioConfig::default(),
            }),
            room: None,
            media: None,
            observer: None,
            state: Arc::new(StdMutex::new(VoiceState::default())),
            frames,
            cancel: cancel.clone(),
            controller: Arc::new(StdMutex::new(None)),
            machine: String::new(),
            session: "s".into(),
            client: "client".into(),
        };
        let (journal, events) = mpsc::channel(16);
        let (submit, requests) = mpsc::channel(4);
        let (_lines, lines) = mpsc::channel(1);
        let mut streams = Admissions {
            events,
            requests,
            lines,
            said: String::new(),
        };
        let tracker = Arc::new(StdMutex::new(Tracker::default()));
        prime_tracker(&tracker, &[json!({
            "type":"session","seq":1,"time":"2026-12-19T00:00:00Z",
            "session":{"id":"a".repeat(32),"cwd":"/work","settings":{"provider":"codex","model":"m"}}
        })]).unwrap();
        let sink = Sink(CancellationToken::new());
        let route = context.talk(&sink, &tracker, &mut streams, None);
        let exercise = async {
            let send = |seq, kind, key: &str, payload| {
                let mut event = json!({"type":kind,"seq":seq,"time":"2026-12-19T00:00:00Z"});
                event[key] = payload;
                journal.send(Arc::new(event))
            };
            submit.send(request("handoff", 1)).await.unwrap();
            let first = frame(&mut seen, |e| e["id"] == "handoff" && e["status"] == "sent").await;
            let input = first["input"].as_str().unwrap();

            if case == CorrectionCase::Stale {
                send(
                    2,
                    "input",
                    "input",
                    json!({"id":input,"text":"work","mode":"steer"}),
                )
                .await
                .unwrap();
                send(3, "turn.start", "turn_start", json!({"id":"first"}))
                    .await
                    .unwrap();
                send(
                    4,
                    "message",
                    "message",
                    json!({"role":"user","text":"work","input":input}),
                )
                .await
                .unwrap();
                send(
                    5,
                    "turn.end",
                    "turn_end",
                    json!({"id":"first","status":"done"}),
                )
                .await
                .unwrap();
                send(6, "turn.start", "turn_start", json!({"id":"unrelated"}))
                    .await
                    .unwrap();
                let marker = "f".repeat(32);
                tracker.lock().unwrap().track(TrackedRequest {
                    id: "marker".into(),
                    input: marker.clone(),
                    revision: 1,
                });
                send(
                    7,
                    "input",
                    "input",
                    json!({"id":marker,"text":"other","mode":"steer"}),
                )
                .await
                .unwrap();
                frame(&mut seen, |e| {
                    e["id"] == "marker" && e["status"] == "accepted"
                })
                .await;
                submit.send(request("handoff", 2)).await.unwrap();
                let result = frame(&mut seen, |e| e["revision"] == 2).await;
                assert_eq!(result["status"], "failed");
                assert!(
                    result["text"]
                        .as_str()
                        .unwrap()
                        .contains("no longer active")
                );
            } else {
                submit.send(request("handoff", 2)).await.unwrap();
                // The host has recorded the corrected words, but the original
                // input has not even appeared in the journal feed yet.
                tokio::time::timeout(Duration::from_secs(1), async {
                    loop {
                        if host
                            .log
                            .lock()
                            .unwrap()
                            .iter()
                            .any(|e| e["action"] == "utterance" && e["text"] == "corrected")
                        {
                            break;
                        }
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                send(
                    2,
                    "input",
                    "input",
                    json!({"id":input,"text":"work","mode":"steer"}),
                )
                .await
                .unwrap();
                let next = frame(&mut seen, |e| {
                    e["revision"] == 2 || e["status"] == "accepted"
                })
                .await;
                assert_eq!(
                    next["status"], "accepted",
                    "correction must wait for original delivery, not just admission"
                );

                if case == CorrectionCase::Early {
                    send(3, "turn.start", "turn_start", json!({"id":"first"}))
                        .await
                        .unwrap();
                    send(
                        4,
                        "message",
                        "message",
                        json!({"role":"user","text":"work","input":input}),
                    )
                    .await
                    .unwrap();
                    let corrected = frame(&mut seen, |e| e["revision"] == 2).await;
                    assert_eq!(corrected["status"], "sent");
                    tokio::time::timeout(Duration::from_secs(1), async {
                        loop {
                            let submitted = host
                                .log
                                .lock()
                                .unwrap()
                                .iter()
                                .find(|e| e["action"] == "submitted" && e["revision"] == 2)
                                .cloned();
                            if let Some(submitted) = submitted {
                                assert_eq!(submitted["turn"], "first");
                                assert_eq!(submitted["text"], "corrected");
                                break;
                            }
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                } else {
                    submit.send(request("next", 1)).await.unwrap();
                    let retired = frame(&mut seen, |e| e["revision"] == 2).await;
                    assert_eq!(retired["status"], "failed");
                    assert!(
                        retired["text"]
                            .as_str()
                            .unwrap()
                            .contains("newer voice request")
                    );
                    frame(&mut seen, |e| e["id"] == "next" && e["status"] == "sent").await;
                }
            }
            cancel.cancel();
        };
        let (outcome, ()) = tokio::join!(route, exercise);
        outcome.unwrap();
        if case != CorrectionCase::Early {
            assert!(host.log.lock().unwrap().iter().all(|e| e["revision"] != 2));
        }
    }

    #[tokio::test]
    async fn correction_waits_for_the_original_delivered_turn() {
        correction_case(CorrectionCase::Early).await;
    }

    #[tokio::test]
    async fn correction_cannot_steer_a_newer_turn() {
        correction_case(CorrectionCase::Stale).await;
    }

    #[tokio::test]
    async fn correction_wait_does_not_gate_the_next_voice_request() {
        correction_case(CorrectionCase::Superseded).await;
    }

    #[tokio::test]
    async fn human_line_precedes_submission_is_not_duplicated_and_final_lines_drain_on_stop() {
        let fixture = crate::test_support::Transport::with_final_events(vec![json!({"type":"response.output_text.done","item_id":"close-final","text":"only emitted during close"})]).await;
        let host = host(false);
        let owner = VoiceOwner::new(OwnerConfig {
            host: host.clone(),
            auth: fixture.auth.clone(),
            realtime: fixture.config.clone(),
            audio: AudioConfig {
                discard_output: true,
                ..AudioConfig::default()
            },
        });
        let mut frames = owner.subscribe();
        owner
            .control(
                "client",
                Control {
                    action: "start".into(),
                    machine: String::new(),
                    session: "s".into(),
                },
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while frames.recv().await.unwrap()["state"]["status"] != "live" {}
        })
        .await
        .unwrap();
        fixture.events.send(json!({"type":"conversation.input_transcript.delta","item_id":"u","delta":"actual human intent"})).await.unwrap();
        fixture.events.send(json!({"type":"delegation.created","delegation":{"id":"d","target":"client","input":"generated delegation context"}})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if host
                    .log
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|event| event["action"] == "submitted")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        fixture.events.send(json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"u","transcript":"actual human intent"})).await.unwrap();
        fixture.events.send(json!({"type":"response.output_text.done","item_id":"a","text":"final spoken result"})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let frame = frames.recv().await.unwrap();
                if frame["type"] == "transcript"
                    && frame["role"] == "assistant"
                    && frame["final"] == true
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        fixture.events.send(json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"u2","transcript":"actual human intent"})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let frame = frames.recv().await.unwrap();
                if frame["type"] == "transcript"
                    && frame["role"] == "user"
                    && frame["final"] == true
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        owner
            .control(
                "client",
                Control {
                    action: "stop".into(),
                    machine: String::new(),
                    session: String::new(),
                },
            )
            .await
            .unwrap();
        assert_transcript_order(&host.log.lock().unwrap());
        fixture.close().await;
    }
    fn assert_transcript_order(log: &[Value]) {
        let human = log
            .iter()
            .position(|event| event["action"] == "utterance" && event["role"] == "user")
            .unwrap();
        let submitted = log
            .iter()
            .position(|event| event["action"] == "submitted")
            .unwrap();
        assert!(human < submitted);
        assert_eq!(
            log.iter()
                .filter(|event| event["action"] == "utterance" && event["role"] == "user")
                .count(),
            2
        );
        let spoken = log
            .iter()
            .position(|event| event["text"] == "final spoken result")
            .unwrap();
        let ended = log
            .iter()
            .position(|event| event["action"] == "end")
            .unwrap();
        assert!(spoken < ended);
        assert!(
            log.iter()
                .position(|event| event["text"] == "only emitted during close")
                .unwrap()
                < ended
        );
    }
}

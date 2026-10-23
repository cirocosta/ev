//! One attachment per server, with backpressure isolated from session execution.
use crate::{
    Error,
    audio::device::Config as AudioConfig,
    context::head,
    controller::{self, Controller, Request},
    realtime::{self, TokenSource},
    tracker::{Request as TrackedRequest, Tracker},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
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
    pub receiver: Receiver<Value>,
    pub guard: Box<dyn Send>,
}
pub trait VoiceHost: Send + Sync {
    fn context(&self, machine: &str, session: &str) -> Result<String, Error>;
    fn submit(
        &self,
        machine: &str,
        session: &str,
        client: &str,
        input: &str,
        request: Request,
    ) -> Result<(), Error>;
    fn record(&self, machine: &str, session: &str, client: &str, event: Value)
    -> Result<(), Error>;
    fn events(&self, machine: &str, session: &str) -> Result<TargetEvents, Error>;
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
pub struct VoiceOwner {
    config: Arc<OwnerConfig>,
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
            state: Arc::new(StdMutex::new(VoiceState::default())),
            frames,
            current: Mutex::new(None),
            control: Mutex::new(()),
        }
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
                    source: if self.config.audio.input.is_some() {
                        "file"
                    } else {
                        "microphone"
                    }
                    .into(),
                    error: String::new(),
                };
                self.transition(&state);
                let cancel = CancellationToken::new();
                let controller = Arc::new(StdMutex::new(None));
                let context = AttachmentContext {
                    config: self.config.clone(),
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
            "mute" | "unmute" => {
                let current = self.current.lock().await;
                let attachment = current.as_ref().ok_or("no voice attachment is active")?;
                let controller = attachment
                    .controller
                    .lock()
                    .expect("voice controller mutex")
                    .clone()
                    .ok_or("voice is still connecting")?;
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
        let attachment = self.current.lock().await.take();
        if let Some(attachment) = attachment {
            attachment.cancel.cancel();
            let _ = attachment.task.await;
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
struct Admissions {
    events: mpsc::Receiver<Value>,
    requests: mpsc::Receiver<Request>,
    lines: mpsc::Receiver<Value>,
}
struct AttachmentContext {
    config: Arc<OwnerConfig>,
    state: Arc<StdMutex<VoiceState>>,
    frames: broadcast::Sender<Value>,
    cancel: CancellationToken,
    controller: Arc<StdMutex<Option<Arc<Controller>>>>,
    machine: String,
    session: String,
    client: String,
}
impl AttachmentContext {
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
        for event in &events.replay {
            tracker.lock().expect("voice tracker mutex").apply(event)?;
        }
        tracker
            .lock()
            .expect("voice tracker mutex")
            .apply(&json!({"type":"live"}))?;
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
        let host_submit = self.submit_callback(tracker.clone());
        let (request_tx, requests) = mpsc::channel(64);
        let submit = Arc::new(move |request: Request| {
            request_tx
                .try_send(request)
                .map_err(|_| "voice request queue full".into())
        });
        let (line_tx, lines) = mpsc::channel(64);
        let frames = self.frames.clone();
        let transcript = Arc::new(move |event: realtime::Event| {
            let _=frames.send(json!({"type":"transcript","id":if event.transcript_id.is_empty(){event.item_id.clone()}else{event.transcript_id.clone()},"role":event.role,"text":event.text,"final":event.final_}));
            if event.final_ {
                let record =
                    json!({"action":"utterance","role":event.role,"text":head(&event.text,4096)});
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
        let starting = Controller::start(controller::Config {
            auth: self.config.auth.clone(),
            realtime: self.config.realtime.clone(),
            context,
            audio: self.config.audio.clone(),
            submit,
            transcript,
            level,
        });
        let controller = tokio::select! {()=self.cancel.cancelled()=>{drop(event_rx);let _=follow.await;return Ok(());},result=starting=>result?};
        *self.controller.lock().expect("voice controller mutex") = Some(controller.clone());
        self.config.host.record(
            &self.machine,
            &self.session,
            &self.client,
            json!({"action":"start"}),
        )?;
        {
            let mut state = self.state.lock().expect("voice state mutex");
            state.status = "live".into();
            let _ = self.frames.send(json!({"type":"state","state":*state}));
        }
        let mut streams = Admissions {
            events: event_rx,
            requests,
            lines,
        };
        let outcome = self
            .talk(&controller, &tracker, &mut streams, host_submit)
            .await;
        follow_cancel.cancel();
        drop(streams);
        let _ = ended_rx.await;
        let _ = follow.await;
        let close = controller.close().await;
        *self.controller.lock().expect("voice controller mutex") = None;
        let record = self.config.host.record(
            &self.machine,
            &self.session,
            &self.client,
            json!({"action":"end"}),
        );
        outcome.and(close).and(record)
    }
    async fn target(&self) -> Result<(String, TargetEvents), Error> {
        let host = self.config.host.clone();
        let machine = self.machine.clone();
        let session = self.session.clone();
        tokio::task::spawn_blocking(move || {
            Ok::<_, Error>((
                host.context(&machine, &session)?,
                host.events(&machine, &session)?,
            ))
        })
        .await
        .map_err(|_| "voice target startup worker failed")?
    }
    async fn talk(
        &self,
        controller: &Arc<Controller>,
        tracker: &Arc<StdMutex<Tracker>>,
        streams: &mut Admissions,
        host_submit: Arc<dyn Fn(Request) -> Result<(), Error> + Send + Sync>,
    ) -> Result<(), Error> {
        let ended = controller.cancellation();
        let outcome: Result<(), Error> = async {
            loop { tokio::select! {
                () = self.cancel.cancelled() => return Ok(()),
                () = ended.cancelled() => return Err(controller.error().unwrap_or_else(|| "voice attachment ended".into()).into()),
                request = streams.requests.recv() => {
                    let request = request.ok_or("voice request admission closed")?;
                    let submit = host_submit.clone();
                    let id = request.id.clone(); let revision = request.revision;
                    if let Err(error) = tokio::task::spawn_blocking(move || submit(request)).await.map_err(|_| "voice request worker failed")? {
                        controller.update(controller::Update { id, revision, text:format!("The session refused the request: {error}. Do not claim success or retry automatically."), final_:true })?;
                    }
                },
                line = streams.lines.recv() => {
                    let line = line.ok_or("voice transcript admission closed")?;
                    let host = self.config.host.clone(); let machine = self.machine.clone(); let session = self.session.clone(); let client = self.client.clone();
                    tokio::task::spawn_blocking(move || host.record(&machine,&session,&client,line)).await.map_err(|_| "voice transcript worker failed")??;
                },
                event = streams.events.recv() => {
                    let event = event.ok_or("lost the session's events")?;
                    for update in tracker.lock().expect("voice tracker mutex").apply(&event)? {
                        if !update.status.is_empty() { let _=self.frames.send(json!({"type":"request","id":update.update.id,"input":update.input,"text":update.update.text,"status":update.status,"revision":update.update.revision})); }
                        controller.update(update.update)?;
                    }
                }
            } }
        }.await;
        outcome
    }
    fn submit_callback(
        &self,
        tracker: Arc<StdMutex<Tracker>>,
    ) -> Arc<dyn Fn(Request) -> Result<(), Error> + Send + Sync> {
        let host = self.config.host.clone();
        let machine = self.machine.clone();
        let session = self.session.clone();
        let client = self.client.clone();
        let frames = self.frames.clone();
        Arc::new(move |request: Request| {
            let input = uuid::Uuid::new_v4().simple().to_string();
            tracker
                .lock()
                .expect("voice tracker mutex")
                .track(TrackedRequest {
                    id: request.id.clone(),
                    input: input.clone(),
                    revision: request.revision,
                });
            let _=frames.send(json!({"type":"request","id":request.id,"input":input,"text":request.human_text,"status":"sent","revision":request.revision}));
            if let Err(error) = host.submit(&machine, &session, &client, &input, request.clone()) {
                tracker.lock().expect("voice tracker mutex").forget(&input);
                let _=frames.send(json!({"type":"request","id":request.id,"input":input,"text":error.to_string(),"status":"failed","revision":request.revision}));
                return Err(error);
            }
            Ok(())
        })
    }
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
        fn submit(&self, _: &str, _: &str, _: &str, _: &str, _: Request) -> Result<(), Error> {
            panic!("no submission before successful startup")
        }
        fn record(&self, _: &str, _: &str, _: &str, _: Value) -> Result<(), Error> {
            panic!("no recording before successful startup")
        }
        fn events(&self, _: &str, _: &str) -> Result<TargetEvents, Error> {
            panic!("no follow for a failed target")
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

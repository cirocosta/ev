use std::io::BufRead;
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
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
    owner::{Control, OwnerConfig, TargetEvents, VoiceHost, VoiceOwner, VoiceState},
    realtime::{Config as RealtimeConfig, TokenSource},
    transcription::Credentials,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;
use tokio_stream::wrappers::ReceiverStream;

use crate::{App, api::ServerError};

pub(crate) struct Service {
    providers: Arc<ev_provider::config::Store>,
    auth: Arc<Auth>,
    host: Arc<Host>,
    current: tokio::sync::Mutex<Option<Running>>,
    state: Arc<Mutex<VoiceState>>,
    frames: broadcast::Sender<Value>,
}
struct Running {
    owner: Arc<VoiceOwner>,
    relay: tokio::task::JoinHandle<()>,
}
impl Service {
    pub fn new(app: &App) -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        let codex_home =
            std::env::var_os("CODEX_HOME").map_or_else(|| home.join(".codex"), PathBuf::from);
        let auth = Arc::new(Auth {
            providers: app.providers.clone(),
            codex: ev_provider::auth::CodexAuth {
                home: app.config.config_dir.clone(),
                codex_home,
            },
        });
        let host = Arc::new(Host {
            sessions: app.sessions.clone(),
            targets: app.targets.clone(),
        });
        let (frames, _) = broadcast::channel(256);
        Self {
            providers: app.providers.clone(),
            auth,
            host,
            current: tokio::sync::Mutex::new(None),
            state: Arc::new(Mutex::new(VoiceState::default())),
            frames,
        }
    }
    pub fn state(&self) -> VoiceState {
        self.state.lock().expect("voice service state").clone()
    }
    pub fn subscribe(&self) -> (VoiceState, broadcast::Receiver<Value>) {
        let state = self.state.lock().expect("voice service state");
        let receiver = self.frames.subscribe();
        (state.clone(), receiver)
    }
    fn transition(&self, state: &VoiceState) {
        let mut current = self.state.lock().expect("voice service state");
        *current = state.clone();
        let _ = self.frames.send(json!({"type":"state","state":state}));
    }
    pub async fn control(&self, client: &str, control: Control) -> Result<VoiceState, ServerError> {
        let mut current = self.current.lock().await;
        if control.action == "start" {
            let providers = self.providers.clone();
            let realtime = tokio::task::spawn_blocking(move || {
                let (connection, assignment) = providers.resolve("realtime")?;
                if connection.adapter != "codex" {
                    return Err(ev_provider::Error::Protocol(
                        "realtime requires a Codex subscription connection".into(),
                    ));
                }
                Ok(RealtimeConfig {
                    model: assignment.model,
                    voice: assignment.voice,
                    ..RealtimeConfig::default()
                })
            })
            .await
            .map_err(|e| ServerError::internal(e.to_string()))??;
            realtime
                .validate()
                .map_err(|e| ServerError::invalid(e.to_string()))?;
            if let Some(previous) = current.take() {
                previous.owner.close().await;
                previous.relay.abort();
            }
            let owner = Arc::new(VoiceOwner::new(OwnerConfig {
                auth: self.auth.clone(),
                host: self.host.clone(),
                realtime,
                audio: ev_voice::audio::device::Config {
                    input: std::env::var_os("EV_VOICE_INPUT")
                        .filter(|s| !s.is_empty())
                        .map(PathBuf::from),
                    output: std::env::var_os("EV_VOICE_OUTPUT")
                        .filter(|s| !s.is_empty() && s != "none")
                        .map(PathBuf::from),
                    discard_output: std::env::var_os("EV_VOICE_OUTPUT")
                        .is_some_and(|s| s == "none"),
                },
            }));
            let mut receiver = owner.subscribe();
            let sender = self.frames.clone();
            let state = self.state.clone();
            let relay = tokio::spawn(async move {
                while let Ok(frame) = receiver.recv().await {
                    if frame["type"] == "state"
                        && let Ok(next) =
                            serde_json::from_value::<VoiceState>(frame["state"].clone())
                    {
                        let mut state = state.lock().expect("voice service state");
                        *state = next;
                        let _ = sender.send(frame);
                    } else {
                        let _ = sender.send(frame);
                    }
                }
            });
            let result = owner
                .control(client, control)
                .await
                .map_err(|e| ServerError::invalid(e.to_string()));
            *current = Some(Running { owner, relay });
            let state = result?;
            Ok(state)
        } else if let Some(running) = current.as_ref() {
            let state = running
                .owner
                .control(client, control)
                .await
                .map_err(|e| ServerError::invalid(e.to_string()))?;
            Ok(state)
        } else if control.action == "stop" {
            Ok(self.state())
        } else {
            Err(ServerError::invalid("no voice attachment is active"))
        }
    }
    pub async fn close(&self) {
        let mut current = self.current.lock().await;
        if let Some(previous) = current.take() {
            previous.owner.close().await;
            previous.relay.abort();
        }
        self.transition(&VoiceState::default());
    }
}
struct Auth {
    providers: Arc<ev_provider::config::Store>,
    codex: ev_provider::auth::CodexAuth,
}
impl TokenSource for Auth {
    fn credentials(&self, force: bool) -> Result<Credentials, Error> {
        let (connection, _) = self.providers.resolve("realtime")?;
        if connection.adapter != "codex" {
            return Err("realtime requires the configured Codex subscription".into());
        }
        let credentials = self.codex.credentials(force, &AtomicBool::new(false))?;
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
impl VoiceHost for Host {
    fn context(&self, machine: &str, session: &str) -> Result<String, Error> {
        if let Some(client) = self.remote(machine, "voice-context")? {
            let (replay, _body) = remote_replay(&client, session)?;
            let mut context = String::new();
            for event in replay {
                if event["type"] == "message"
                    && let (Some(role), Some(text)) = (
                        event["message"]["role"].as_str(),
                        event["message"]["text"].as_str(),
                    )
                    && matches!(role, "user" | "assistant" | "tool")
                {
                    use std::fmt::Write as _;
                    let _ = writeln!(context, "{role}: {text}");
                }
            }
            if context.len() > 16 << 10 {
                let mut start = context.len() - (16 << 10);
                while !context.is_char_boundary(start) {
                    start += 1;
                }
                context = context[start..].into();
            }
            Ok(context)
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
        request: Request,
    ) -> Result<(), Error> {
        if let Some(client) = self.remote(machine, client)? {
            client.submit(
                session,
                &ev_protocol::Input {
                    id: input.into(),
                    text: request.text,
                    mode: "steer".into(),
                    voice: Some(ev_protocol::VoiceInput {
                        request: request.id,
                        human: request.human_text,
                        revision: request.revision,
                        correction: request.correction,
                    }),
                    ..ev_protocol::Input::default()
                },
            )?;
        } else {
            self.sessions.get(session)?.voice_request(client,json!({"input":input,"id":request.id,"text":request.text,"human_text":request.human_text,"revision":request.revision,"correction":request.correction}))?;
        }
        Ok(())
    }
    fn record(
        &self,
        machine: &str,
        session: &str,
        client: &str,
        event: Value,
    ) -> Result<(), Error> {
        if let Some(client) = self.remote(machine, client)? {
            client.record_voice(session, &serde_json::from_value(event)?)?;
        } else {
            self.sessions.get(session)?.record_voice(client, event)?;
        }
        Ok(())
    }
    fn events(&self, machine: &str, session: &str) -> Result<TargetEvents, Error> {
        if let Some(client) = self.remote(machine, "voice-observer")? {
            let (replay, mut body) = remote_replay(&client, session)?;
            let (sender, receiver) = mpsc::sync_channel(1024);
            let cancel = Arc::new(AtomicBool::new(false));
            let stopped = cancel.clone();
            std::thread::spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    let Ok(frame) = next(&mut *body) else {
                        return;
                    };
                    if sender.try_send(frame).is_err() {
                        return;
                    }
                }
            });
            Ok(TargetEvents {
                replay,
                receiver,
                guard: Box::new(RemoteGuard(cancel)),
            })
        } else {
            let mut subscription = self.sessions.get(session)?.subscribe(0, "")?;
            let replay = std::mem::take(&mut subscription.replay);
            let source = subscription.receiver.clone();
            let (sender, receiver) = mpsc::sync_channel(1024);
            let cancel = Arc::new(AtomicBool::new(false));
            let stopped = cancel.clone();
            let thread = std::thread::spawn(move || {
                while !stopped.load(Ordering::Acquire) {
                    match source.recv_timeout(Duration::from_millis(50)) {
                        Ok(frame) => {
                            if sender.try_send(frame).is_err() {
                                return;
                            }
                        }
                        Err(_) if source.is_disconnected() => return,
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
                    _subscription: subscription,
                }),
            })
        }
    }
}
struct LocalGuard {
    cancel: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    _subscription: ev_session::Subscription,
}
impl Drop for LocalGuard {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
struct RemoteGuard(Arc<AtomicBool>);
impl Drop for RemoteGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}
fn remote_replay(
    client: &ev_client::Client,
    session: &str,
) -> Result<(Vec<Value>, Box<dyn BufRead + Send>), Error> {
    let mut body = client.event_stream(session, 0)?;
    let mut replay = Vec::new();
    loop {
        let frame = next(&mut *body)?;
        if frame["type"] == "live" {
            break;
        }
        replay.push(frame);
    }
    Ok((replay, body))
}
fn next(body: &mut dyn BufRead) -> Result<Value, Error> {
    use std::io::Read;
    let mut line = Vec::new();
    body.take((4 << 20) + 1).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Err("remote session stream ended".into());
    }
    if line.len() > 4 << 20 {
        return Err("remote voice event exceeds 4 MiB".into());
    }
    Ok(serde_json::from_slice(&line)?)
}

pub(crate) fn events(app: App, voice: &Service) -> Response {
    let (state, mut subscriber) = voice.subscribe();
    let (sender, receiver) =
        tokio::sync::mpsc::channel::<Result<Bytes, std::convert::Infallible>>(8);
    tokio::spawn(async move {
        let mut shutdown = app.shutdown.subscribe();
        let mut ping = tokio::time::interval(Duration::from_secs(15));
        let initial = json!({"type":"state","state":state});
        if !send(&sender, initial).await {
            return;
        }
        loop {
            let frame = tokio::select! {
                ()=sender.closed()=>return,
                _=shutdown.changed()=>return,
                _=ping.tick()=>json!({"type":"ping"}),
                frame=subscriber.recv()=>match frame {Ok(frame)=>frame,Err(_)=>return},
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

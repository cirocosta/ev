//! One desktop-owned live room, independent of tab focus and window frames.
use ev_client::room::{Attempt, Control, Media, Snapshot, Status};
use ev_live::{Hub, SessionKey};
use ev_protocol::voice_room::Packet;
use ev_voice::audio::{
    MicrophoneLease,
    device::{self, Device},
};
use parking_lot::Mutex;
mod media;
use media::{conversation, meter};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    #[default]
    Off,
    Joining,
    Listening,
    Speaking,
    Muted,
    Ending,
    Interrupted,
    Error,
}

#[derive(Default, Clone, PartialEq)]
pub struct State {
    pub key: Option<SessionKey>,
    pub attempt: u64,
    pub phase: Phase,
    pub muted: bool,
    pub message: String,
}

#[derive(Default)]
pub struct Voice {
    call: Option<Arc<Call>>,
    serial: u64,
    idle: Arc<State>,
    shutting_down: bool,
}

struct Call {
    state: Mutex<Arc<State>>,
    gates: Mutex<Gates>,
    wake: Box<dyn Fn() + Send + Sync>,
    stop: CancellationToken,
    retry: Notify,
    overflow: CancellationToken,
    audio_worker: Mutex<Option<AudioWorker>>,
    mic_level: Mutex<Option<Level>>,
    speaker_level: Mutex<Option<Level>>,
    controls: mpsc::Sender<(Control, u64)>,
}

// The device remains on the worker through close. Main-thread actions only
// gate its bounded queues, never open, close, or wait for an audio worker.
#[derive(Default)]
struct Gates {
    device: Option<Arc<Device>>,
    capture: Option<u64>,
    mute: MuteGate,
    cut: bool,
    epoch: u64,
    sequence: u64,
    joined: bool,
}

#[derive(Default)]
struct MuteGate {
    ticket: u64,
    pending: bool,
    rejoin_muted: bool,
}

#[derive(Clone, Copy)]
struct Level {
    sample: f32,
    at: Instant,
}

impl Level {
    fn current(level: Option<Self>, now: Instant) -> f32 {
        level
            .filter(|v| now.duration_since(v.at) < Duration::from_millis(120))
            .map_or(0.0, |v| v.sample)
    }
}

impl Call {
    fn update_level(&self, channel: &Mutex<Option<Level>>, pcm: &[u8]) {
        let sample = meter(pcm);
        let at = Instant::now();
        let prior = channel.lock().replace(Level { sample, at });
        if sample >= 0.10 && Level::current(prior, at) < 0.10 {
            (self.wake)();
        }
    }
    fn publish(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.state.lock();
        let mut next = (**state).clone();
        change(&mut next);
        if next != **state {
            *state = Arc::new(next);
            drop(state);
            (self.wake)();
        }
    }
    fn finish(&self, outcome: Result<(), Failure>) {
        let muted = self.gates.lock().mute.rejoin_muted;
        self.publish(|s| {
            let (phase, msg) = if self.stop.is_cancelled() {
                (Phase::Off, String::new())
            } else {
                outcome.err().unwrap_or((Phase::Off, String::new()))
            };
            s.phase = phase;
            s.muted = muted;
            s.message = msg;
            if phase == Phase::Off {
                s.key = None;
            }
        });
    }
    fn close_audio(&self) {
        let mut g = self.gates.lock();
        g.joined = false;
        g.capture = None;
        if let Some(d) = &g.device {
            d.set_muted(true);
            d.interrupt();
        }
    }
    fn stop(&self) {
        self.publish(|s| {
            self.stop.cancel();
            if matches!(s.phase, Phase::Error | Phase::Interrupted | Phase::Off) {
                s.key = None;
                s.phase = Phase::Off;
            } else {
                s.phase = Phase::Ending;
            }
            s.message.clear();
        });
        self.close_audio();
    }
}

struct AudioWorker {
    hold: std::sync::mpsc::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

enum Sound {
    Native,
    #[cfg(any(test, feature = "probe"))]
    Fixture(device::Config),
}
impl Sound {
    async fn prepare(self) -> Result<device::Config, Failure> {
        match self {
            Self::Native => {
                device::request_microphone().await.map_err(problem)?;
                Ok(device::Config::default())
            }
            #[cfg(any(test, feature = "probe"))]
            Self::Fixture(config) => Ok(config),
        }
    }
}

impl Voice {
    #[cfg(any(target_os = "macos", feature = "probe"))]
    pub fn probe(state: State) -> Self {
        Self {
            serial: state.attempt,
            idle: Arc::new(state),
            shutting_down: false,
            call: None,
        }
    }

    pub fn level(&self) -> f32 {
        let now = Instant::now();
        self.call.as_ref().map_or(0.0, |c| {
            Level::current(*c.mic_level.lock(), now)
                .max(Level::current(*c.speaker_level.lock(), now))
        })
    }

    pub fn state(&self) -> Arc<State> {
        self.call
            .as_ref()
            .map_or_else(|| self.idle.clone(), |c| c.state.lock().clone())
    }
    pub fn start(
        &mut self,
        hub: &Hub,
        key: SessionKey,
        shown: &ev_live::SessionSnap,
        muted: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) {
        let route = hub.voice_route(&key, shown);
        self.start_on(hub, key, route, Sound::Native, muted, wake);
    }

    fn start_on(
        &mut self,
        hub: &Hub,
        key: SessionKey,
        route: Option<(ev_client::Client, ev_live::DirectoryRoute)>,
        audio: Sound,
        muted: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) {
        if self.shutting_down
            || !matches!(
                self.state().phase,
                Phase::Off | Phase::Error | Phase::Interrupted
            )
        {
            return;
        }
        self.serial += 1;
        let (tx, rx) = mpsc::channel(8);
        let c = Arc::new(Call {
            state: Mutex::new(Arc::new(State {
                key: Some(key.clone()),
                attempt: self.serial,
                phase: Phase::Joining,
                muted,
                message: String::new(),
            })),
            wake: Box::new(wake),
            gates: Mutex::new(Gates {
                mute: MuteGate {
                    rejoin_muted: muted,
                    ..MuteGate::default()
                },
                ..Gates::default()
            }),
            stop: CancellationToken::new(),
            retry: Notify::new(),
            overflow: CancellationToken::new(),
            audio_worker: Mutex::default(),
            mic_level: Mutex::default(),
            speaker_level: Mutex::default(),
            controls: tx,
        });
        self.call = Some(c.clone());
        (c.wake)();

        let captions = hub.voice_captions(&key);
        hub.spawn_owned(move |shutdown| run(c, key, route, audio, rx, captions, shutdown));
    }
    pub fn end(&mut self) {
        if let Some(c) = &self.call {
            match self.state().phase {
                Phase::Off => {}
                Phase::Error | Phase::Interrupted => {
                    c.publish(|s| {
                        s.key = None;
                        s.phase = Phase::Off;
                        s.message.clear();
                    });
                }
                Phase::Ending => {
                    c.retry.notify_one();
                }
                _ => c.stop(),
            }
        }
    }

    /// Gate the devices now. The host waits for the pinned release asynchronously.
    pub fn shutdown(&mut self) {
        self.shutting_down = true;
        if let Some(c) = &self.call {
            c.stop();
            c.retry.notify_one();
        }
    }

    pub(crate) fn releasing(&self) -> bool {
        self.call
            .as_ref()
            .is_some_and(|c| c.state.lock().phase == Phase::Ending)
    }

    pub fn control(&self, action: Control) {
        let Some(c) = &self.call else { return };
        let mut g = c.gates.lock();
        if !g.joined || c.stop.is_cancelled() {
            return;
        }

        match action {
            Control::Interrupt => {
                if g.cut {
                    return;
                }
                g.cut = true;
                if let Some(d) = &g.device {
                    d.interrupt();
                }
            }
            Control::Mute | Control::Unmute => {
                g.mute.pending = true;
                g.mute.rejoin_muted = true;
                g.mute.ticket += 1;
                g.capture = None;
                if let Some(d) = &g.device {
                    d.set_muted(true);
                }
            }
        }
        if c.controls.try_send((action, g.mute.ticket)).is_err() {
            drop(g);
            c.overflow.cancel();
            c.close_audio();
        }
    }
}
#[cfg(feature = "probe")]
impl crate::app::Desk {
    /// Start the real coordinator on a synthetic audio device and a test endpoint.
    pub fn start_voice_fixture(
        &mut self,
        key: SessionKey,
        client: ev_client::Client,
        route: ev_live::DirectoryRoute,
        output: std::path::PathBuf,
    ) -> u64 {
        let wake = self.cx.waker.clone();
        self.voice.start_on(
            self.wiring.hub(),
            key,
            Some((client, route)),
            Sound::Fixture(device::Config {
                output: Some(output),
                ..Default::default()
            }),
            false,
            move || wake.wake(),
        );
        self.voice.state().attempt
    }
}
impl Drop for Voice {
    fn drop(&mut self) {
        if let Some(c) = &self.call {
            c.stop.cancel();
            c.close_audio();
            c.retry.notify_one();
        }
    }
}

type Failure = (Phase, String);
fn problem(e: impl std::fmt::Display) -> Failure {
    (Phase::Error, e.to_string())
}
fn lost(e: impl std::fmt::Display) -> Failure {
    (Phase::Interrupted, e.to_string())
}

async fn run(
    c: Arc<Call>,
    key: SessionKey,
    route: Option<(ev_client::Client, ev_live::DirectoryRoute)>,
    audio: Sound,
    rx: mpsc::Receiver<(Control, u64)>,
    captions: impl Fn(&str, u64, &[ev_client::VoiceLine]) + Sync,
    shutdown: CancellationToken,
) {
    let mut room = None;
    let mut asked = false;
    let mut socket = None;
    let Some((client, guard)) = route else {
        c.finish(Err(problem("Live Voice needs a connected session.")));
        return;
    };
    let a = match Attempt::new(client, &key.id) {
        Ok(a) => a,
        Err(e) => {
            c.finish(Err(problem(e)));
            return;
        }
    };
    let work = async {
        a.check().await.map_err(problem)?;
        let lease = MicrophoneLease::for_room().map_err(problem)?;
        let config = audio.prepare().await?;
        if c.stop.is_cancelled() || !guard.is_current() {
            return Err(lost("Voice start cancelled."));
        }
        asked = true;
        room = Some(match a.open().await {
            Ok(s) => s,
            Err(e) => {
                if matches!(
                    &e,
                    ev_client::Error::Refused {
                        status: 400 | 401 | 403 | 404 | 409 | 422,
                        ..
                    }
                ) {
                    asked = false;
                }
                return Err(problem(e));
            }
        });
        let first = room.as_ref().expect("admitted room");
        socket = Some(a.media(first).await.map_err(problem)?);
        let media = socket.as_mut().expect("attached socket");
        conversation(&c, &a, first, media, (lease, config), rx, &captions).await
    };
    let mut outcome = tokio::select! {
        biased;
        () = c.stop.cancelled() => Ok(()),
        () = shutdown.cancelled() => Ok(()),
        () = guard.clone().retired() => Err(lost("Voice server route changed.")),
        () = c.overflow.cancelled() => Err(lost("Voice controls stalled. Rejoin to continue.")),
        result = work => result,
    };
    c.close_audio();
    if let Some(media) = &mut socket {
        media.close().await;
    }
    c.gates.lock().device.take();
    let worker = c.audio_worker.lock().take();
    if let Some(worker) = worker {
        drop(worker.hold);
        let _ = worker.task.await;
    }
    if let (Err((Phase::Interrupted, _)), Some(last)) = (&outcome, &room)
        && !c.stop.is_cancelled()
        && let Ok(Ok(Some(status))) =
            tokio::time::timeout(Duration::from_secs(1), a.status(last)).await
        && matches!(status.state, Status::Ended | Status::Error | Status::Ending)
    {
        captions(status.room(), status.generation(), &status.transcripts);
        if let Err(reason) = terminal(&status) {
            outcome = Err(reason);
        }
    }
    if let Some(s) = &room {
        captions(s.room(), s.generation(), &[]);
    }
    c.publish(|s| s.phase = Phase::Ending);
    if asked {
        loop {
            match a.release(room.as_ref()).await {
                Ok(()) => break,
                Err(e) => c.publish(|s| {
                    s.message = format!("Microphone off. Release unconfirmed: {e}. Retry End.");
                }),
            }
            tokio::select! {
                () = c.retry.notified() => {}
                () = shutdown.cancelled() => return,
            }
        }
    }
    c.finish(outcome);
}
fn terminal(s: &Snapshot) -> Result<(), Failure> {
    if s.cause.as_deref() == Some("media_lost") {
        return Err(lost(
            s.error.as_deref().unwrap_or("Voice media connection lost."),
        ));
    }
    match &s.error {
        Some(e) => Err(problem(e)),
        None if s.state == Status::Error => {
            Err(problem("Live Voice failed on the session server."))
        }
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;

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
use media::conversation;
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
    at: Instant,
    start: [f32; 5],
    recent: [f32; 5],
}

impl Level {
    // follow the same -50 to -12 dB speech range as the iOS room.
    #[allow(clippy::cast_possible_truncation)]
    fn loudness(pcm: &[u8]) -> f32 {
        let rms = ev_voice::audio::level(pcm) as f32;
        ((20.0 * rms.log10() + 50.0) / 38.0).clamp(0.0, 1.0)
    }

    // interpolate from the last packet, so the display can run faster than
    // the audio. stagger recent samples from the centre out to show syllables.
    fn bars(self, now: Instant) -> Option<[f32; 5]> {
        let dt = now.duration_since(self.at).as_secs_f32();
        let fade = (-9.0 * (dt - 0.03).max(0.0)).exp();
        let mut bars = self.start;
        for (bar, index) in bars.iter_mut().zip([3, 1, 0, 2, 4]) {
            let target = self.recent[index];
            let rate = if target > *bar { 38.0 } else { 9.0 };
            *bar += (target - *bar) * (1.0 - (-rate * dt.min(0.03)).exp());
            *bar *= fade;
        }
        let rising = dt < 0.03 && self.recent.iter().any(|&sample| sample > 0.0);
        (rising || bars.iter().any(|&bar| bar > 0.01)).then_some(bars)
    }

    fn push(level: &mut Option<Self>, sample: f32, at: Instant) -> bool {
        let start = level.and_then(|v| v.bars(at));
        let mut recent = level
            .filter(|v| at.duration_since(v.at) < Duration::from_millis(100))
            .map_or([0.0; 5], |v| v.recent);
        recent.rotate_right(1);
        recent[0] = sample;
        *level = Some(Self {
            at,
            start: start.unwrap_or_default(),
            recent,
        });
        start.is_none() && sample > 0.0
    }
}

impl Call {
    fn update_level(&self, channel: &Mutex<Option<Level>>, pcm: &[u8]) {
        let sample = Level::loudness(pcm);
        if Level::push(&mut channel.lock(), sample, Instant::now()) {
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
    async fn close_media(&self, socket: Option<&mut Media>) {
        self.close_audio();
        if let Some(media) = socket {
            media.close().await;
        }
        self.gates.lock().device.take();
        let worker = self.audio_worker.lock().take();
        if let Some(worker) = worker {
            drop(worker.hold);
            let _ = worker.task.await;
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

pub(super) enum Sound {
    Native,
    #[cfg(any(test, feature = "probe"))]
    Fixture(device::Config),
    #[cfg(feature = "probe")]
    CheckedFixture(device::Config),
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
            #[cfg(feature = "probe")]
            Self::CheckedFixture(config) => Ok(config),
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

    pub(crate) fn waveform(&self) -> Option<[f32; 5]> {
        let call = self.call.as_ref()?;
        let now = Instant::now();
        let mic = *call.mic_level.lock();
        let speaker = *call.speaker_level.lock();
        match (
            mic.and_then(|v| v.bars(now)),
            speaker.and_then(|v| v.bars(now)),
        ) {
            (Some(a), Some(b)) => Some(std::array::from_fn(|i| a[i].max(b[i]))),
            (a, b) => a.or(b),
        }
    }

    pub fn state(&self) -> Arc<State> {
        self.call
            .as_ref()
            .map_or_else(|| self.idle.clone(), |c| c.state.lock().clone())
    }
    pub(super) fn start_checked(
        &mut self,
        hub: &Hub,
        key: SessionKey,
        checked: (Attempt, ev_live::DirectoryRoute),
        audio: Sound,
        muted: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) {
        self.start_routed(hub, key, Ok(checked), audio, muted, wake);
    }

    #[cfg(any(test, feature = "probe"))]
    fn start_on(
        &mut self,
        hub: &Hub,
        key: SessionKey,
        route: Option<(ev_client::Client, ev_live::DirectoryRoute)>,
        audio: Sound,
        muted: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) {
        let checked = route
            .ok_or_else(|| problem("Live Voice needs a connected session."))
            .and_then(|(client, guard)| {
                Attempt::new(client, &key.id)
                    .map(|a| (a, guard))
                    .map_err(problem)
            });
        self.start_routed(hub, key, checked, audio, muted, wake);
    }

    fn start_routed(
        &mut self,
        hub: &Hub,
        key: SessionKey,
        checked: Result<(Attempt, ev_live::DirectoryRoute), Failure>,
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
        let captions = checked
            .as_ref()
            .ok()
            .and_then(|(_, owner)| hub.voice_captions(&key, owner));
        self.serial += 1;
        let (tx, rx) = mpsc::channel(8);
        let c = Arc::new(Call {
            state: Mutex::new(Arc::new(State {
                key: Some(key),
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
        hub.spawn_owned(move |shutdown| run(c, checked, audio, rx, captions, shutdown));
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

    pub fn control(&self, action: Control) -> bool {
        let Some(c) = &self.call else { return false };
        let mut g = c.gates.lock();
        if !g.joined || c.stop.is_cancelled() {
            return false;
        }

        match action {
            Control::Interrupt => {
                if g.cut {
                    return false;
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
            return false;
        }
        true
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
    checked: Result<(Attempt, ev_live::DirectoryRoute), Failure>,
    audio: Sound,
    rx: mpsc::Receiver<(Control, u64)>,
    captions: Option<ev_live::hub::VoiceCaptions>,
    shutdown: CancellationToken,
) {
    let mut room = None;
    let mut asked = false;
    let mut socket = None;
    let (a, guard) = match checked {
        Ok(route) => route,
        Err(error) => {
            c.finish(Err(error));
            return;
        }
    };
    let mut binding = None;
    let work = async {
        if !guard.is_current() {
            return Err(lost("Voice start cancelled."));
        }
        let lease = MicrophoneLease::for_room().map_err(problem)?;
        let config = audio.prepare().await?;
        if c.stop.is_cancelled() || !guard.is_current() {
            return Err(lost("Voice start cancelled."));
        }
        binding = captions
            .as_ref()
            .and_then(|feed| feed.binding(feed.ready_epoch()?));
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
        conversation(
            &c,
            &a,
            first,
            media,
            (lease, config),
            rx,
            (captions.as_ref(), &mut binding),
        )
        .await
    };
    let mut outcome = tokio::select! {
        biased;
        () = c.stop.cancelled() => Ok(()),
        () = shutdown.cancelled() => Ok(()),
        () = guard.clone().retired() => Err(lost("Voice server route changed.")),
        () = c.overflow.cancelled() => Err(lost("Voice controls stalled. Rejoin to continue.")),
        result = work => result,
    };
    c.close_media(socket.as_mut()).await;
    if let (Err((Phase::Interrupted, _)), Some(last)) = (&outcome, &room)
        && !c.stop.is_cancelled()
        && let Ok(Ok(Some(status))) =
            tokio::time::timeout(Duration::from_secs(1), a.status(last)).await
        && matches!(status.state, Status::Ended | Status::Error | Status::Ending)
    {
        if let Some(binding) = &binding {
            binding.publish(status.room(), status.generation(), &status.transcripts);
        }
        if let Err(reason) = terminal(&status) {
            outcome = Err(reason);
        }
    }
    if let (Some(s), Some(binding)) = (&room, &binding) {
        binding.publish(s.room(), s.generation(), &[]);
    }
    c.publish(|s| s.phase = Phase::Ending);
    if asked {
        loop {
            match a.release(room.as_ref()).await {
                Ok(()) => break,
                Err(e) => c.publish(|s| {
                    s.message = format!("Microphone off. Release unconfirmed: {e}. Retry release.");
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

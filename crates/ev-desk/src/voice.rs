//! One desktop-owned live room, independent of tab focus and window frames.
use ev_client::room::{Attempt, Control, Media, Snapshot, Status};
use ev_live::{Hub, SessionKey};
use ev_protocol::voice_room::Packet;
use ev_voice::audio::{
    MicrophoneLease,
    device::{self, Device},
};
use parking_lot::Mutex;
use std::{sync::Arc, time::Duration};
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
}

struct Call {
    state: Mutex<Arc<State>>,
    gates: Mutex<Gates>,
    wake: Box<dyn Fn() + Send + Sync>,
    stop: CancellationToken,
    retry: Notify,
    overflow: CancellationToken,
    audio_worker: Mutex<Option<AudioWorker>>,
    mic_level: std::sync::atomic::AtomicU32,
    speaker_level: std::sync::atomic::AtomicU32,
    controls: mpsc::Sender<(Control, u64)>,
}

// The device remains on the worker through close. Main-thread actions only
// gate its bounded queues, never open, close, or wait for an audio worker.
#[derive(Default)]
struct Gates {
    device: Option<Arc<Device>>,
    capture: Option<u64>,
    latest_mute: u64,
    pending_mute: bool,
    cut: bool,
    epoch: u64,
    sequence: u64,
    joined: bool,
}

impl Call {
    fn update_level(&self, channel: &std::sync::atomic::AtomicU32, pcm: &[u8]) {
        let level = meter(pcm);
        let threshold = 0.10;
        let old = channel.swap(level.to_bits(), std::sync::atomic::Ordering::Relaxed);
        if level >= threshold && f32::from_bits(old) < threshold {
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
    #[cfg(test)]
    Fixture(device::Config),
}
impl Sound {
    async fn prepare(self) -> Result<device::Config, Failure> {
        match self {
            Self::Native => {
                device::request_microphone().await.map_err(problem)?;
                Ok(device::Config::default())
            }
            #[cfg(test)]
            Self::Fixture(config) => Ok(config),
        }
    }
}

impl Voice {
    #[cfg(feature = "probe")]
    pub fn probe(state: State) -> Self {
        Self {
            idle: Arc::new(state),
            ..Self::default()
        }
    }

    pub fn level(&self) -> f32 {
        use std::sync::atomic::Ordering::Relaxed;
        self.call.as_ref().map_or(0.0, |c| {
            f32::from_bits(c.mic_level.load(Relaxed).max(c.speaker_level.load(Relaxed)))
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
        if !matches!(
            self.state().phase,
            Phase::Off | Phase::Error | Phase::Interrupted
        ) {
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
            gates: Mutex::default(),
            stop: CancellationToken::new(),
            retry: Notify::new(),
            overflow: CancellationToken::new(),
            audio_worker: Mutex::default(),
            mic_level: Default::default(),
            speaker_level: Default::default(),
            controls: tx,
        });
        self.call = Some(c.clone());
        (c.wake)();

        let captions = hub.voice_captions(&key);
        hub.spawn_owned(move |shutdown| async move {
            let mut room = None;
            let mut asked = false;
            let mut socket = None;
            let Some((client, guard)) = route else {
                c.publish(|s| {
                    s.phase = Phase::Error;
                    s.message = "Live Voice needs a connected session.".into();
                });
                return;
            };
            let a = match Attempt::new(client, &key.id) {
                Ok(a) => a,
                Err(e) => {
                    c.publish(|s| {
                        s.phase = Phase::Error;
                        s.message = e.to_string();
                    });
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
            let mut outcome = tokio::select! {biased;
                ()=c.stop.cancelled()=>Ok(()),
                ()=shutdown.cancelled()=>Ok(()),
                ()=guard.clone().retired()=>Err(lost("Voice server route changed.")),
                ()=c.overflow.cancelled()=>Err(lost("Voice controls stalled. Rejoin to continue.")),
                result=work=>result,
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
                outcome = terminal(&status);
            }
            if let Some(s) = &room {
                captions(s.room(), s.generation(), &[]);
            }
            c.publish(|s| s.phase = Phase::Ending);
            while asked {
                match a.release(room.as_ref()).await {
                    Ok(()) => break,
                    Err(e) => c.publish(|s| {
                        s.message = format!("Microphone off. Release unconfirmed: {e}. Retry End.")
                    }),
                }
                tokio::select! {()=c.retry.notified()=>{},()=shutdown.cancelled()=>return}
            }
            c.publish(|s| {
                let (phase, msg) = if c.stop.is_cancelled() {
                    (Phase::Off, String::new())
                } else {
                    outcome.err().unwrap_or((Phase::Off, String::new()))
                };
                s.phase = phase;
                s.message = msg;
                if phase == Phase::Off {
                    s.key = None;
                }
            });
        });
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
                g.pending_mute = true;
                g.latest_mute += 1;
                g.capture = None;
                if let Some(d) = &g.device {
                    d.set_muted(true);
                }
            }
        }
        if c.controls.try_send((action, g.latest_mute)).is_err() {
            drop(g);
            c.overflow.cancel();
            c.close_audio();
        }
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

async fn conversation(
    c: &Call,
    a: &Attempt,
    first: &Snapshot,
    media: &mut Media,
    audio: (MicrophoneLease, device::Config),
    mut controls: mpsc::Receiver<(Control, u64)>,
    captions: &(impl Fn(&str, u64, &[ev_client::VoiceLine]) + Sync),
) -> Result<(), Failure> {
    // The opening worker owns its reservation even if cancelled during setup.
    let cancel = c.stop.child_token();
    let _cancel = cancel.clone().drop_guard();
    let (opened, mut opening) = tokio::sync::oneshot::channel();
    let (hold, closed) = std::sync::mpsc::channel::<()>();
    let task = tokio::task::spawn_blocking(move || {
        let _lease = lease;
        let result =
            Device::open_room(device::Config::default(), &cancel).and_then(|mut device| {
                let frames = device.take_capture()?;
                Ok((Arc::new(device), frames))
            });
        match result {
            Ok((device, frames)) => {
                if opened.send(Ok((device.clone(), frames))).is_ok() {
                    let _ = closed.recv();
                }
            }
            Err(e) => {
                let _ = opened.send(Err(e));
            }
        }
    });
    *c.audio_worker.lock() = Some(AudioWorker { hold, task });
    let (device, mut frames) = loop {
        tokio::select! {
            ready = &mut opening => break ready.map_err(problem)?.map_err(problem)?,
            packet = media.receive() => {packet.map_err(lost)?;}
        }
    };
    c.gates.lock().device = Some(device.clone());
    let monitor = async {
        let mut current = first.clone();
        let mut receipt = None;
        let mut prior_lines = Vec::new();
        let mut start_muted = c.state.lock().muted;
        if start_muted {
            c.gates.lock().pending_mute = true;
        }
        loop {
            if current.transcripts != prior_lines {
                captions(current.room(), current.generation(), &current.transcripts);
                prior_lines.clone_from(&current.transcripts);
            }
            if start_muted
                && matches!(
                    current.state,
                    Status::Ready | Status::Listening | Status::Muted | Status::Speaking
                )
            {
                current = a.control(&current, Control::Mute).await.map_err(lost)?;
                receipt = Some((Control::Mute, 0));
                start_muted = false;
            }
            if let Some(result) = adopt(c, &current, receipt.take()) {
                return result;
            }
            let poll = async {
                tokio::time::sleep(Duration::from_millis(150)).await;
                a.status(&current).await
            };
            let command = tokio::select! {
                command = controls.recv() => command,
                result = poll => {
                    if let Some(next) = result.map_err(lost)? { current = next; }
                    continue;
                }
            };
            let Some((action, ticket)) = command else {
                return Ok(());
            };
            current = a
                .control(&current, action)
                .await
                .map_err(|e| lost(format!("Voice control was not confirmed: {e}")))?;
            receipt = Some((action, ticket));
        }
    };
    let sound = async {
        let mut seq = 0;
        let mut next = tokio::time::Instant::now();
        loop {
            tokio::select! {
                frame = async {
                    tokio::time::sleep_until(next).await;
                    frames.recv().await
                } => {
                    let frame=frame.ok_or_else(||lost(device.error().unwrap_or_else(||"Voice microphone disconnected.".into())))?;
                    if !frame.is_fresh(std::time::Instant::now()) {continue;}
                    let epoch={let g=c.gates.lock();g.capture.filter(|_|frame.generation==device.generation()&&!c.stop.is_cancelled())};
                    if let Some(epoch) = epoch {
                        seq += 1;
                        next = tokio::time::Instant::now() + Duration::from_millis(20);
                        c.update_level(&c.mic_level, &frame.pcm);
                        let pcm = frame.pcm.as_slice().try_into().map_err(problem)?;
                        media.capture(Packet { sequence: seq, epoch, pcm }).await.map_err(lost)?;
                    }
                }
                msg=media.receive()=>{if let Some(bytes)=msg.map_err(lost)?{
                    let p=Packet::decode(&bytes).expect("validated packet");
                    let mut g=c.gates.lock();
                    if p.epoch<g.epoch || p.sequence<=g.sequence {continue;}
                    if p.epoch>g.epoch{device.interrupt();g.epoch=p.epoch;}
                    g.sequence=p.sequence;
                    if !g.joined || g.cut || c.stop.is_cancelled() {continue;}
                    c.update_level(&c.speaker_level, p.pcm);
                    device.play(p.pcm.to_vec()).map_err(lost)?;
                }}
            }
        }
    };
    tokio::select! {result=monitor=>result,result=sound=>result}
}

fn adopt(c: &Call, s: &Snapshot, receipt: Option<(Control, u64)>) -> Option<Result<(), Failure>> {
    let phase = match s.state {
        Status::Ended | Status::Ending | Status::Error => return Some(terminal(s)),
        Status::Connecting => Phase::Joining,
        _ if s.muted => Phase::Muted,
        Status::Speaking => Phase::Speaking,
        _ => Phase::Listening,
    };
    let mut g = c.gates.lock();
    if c.stop.is_cancelled() {
        return Some(Ok(()));
    }
    if let Some((action, ticket)) = receipt {
        match action {
            Control::Interrupt => g.cut = false,
            Control::Mute | Control::Unmute if ticket == g.latest_mute => {
                if s.muted != (action == Control::Mute) {
                    return Some(Err(lost("Microphone control was not confirmed.")));
                }
                g.pending_mute = false;
            }
            _ => {}
        }
    }
    let d = g.device.as_ref()?;
    if let Some(e) = d.error() {
        return Some(Err(lost(e)));
    }
    let joined = phase != Phase::Joining;
    let capture = (joined && !s.muted && !g.pending_mute).then_some(s.capture_epoch);
    if capture != g.capture {
        d.set_muted(true);
        if capture.is_some() {
            d.set_muted(false);
        }
    }
    if s.epoch > g.epoch {
        d.interrupt();
    }
    g.capture = capture;
    g.joined = joined;
    g.epoch = g.epoch.max(s.epoch);
    drop(g);
    c.publish(|state| {
        if state.phase != Phase::Ending {
            state.phase = phase;
            state.muted = s.muted;
        }
    });
    None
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

fn meter(pcm: &[u8]) -> f32 {
    let peak = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|v| i16::from_le_bytes(*v).unsigned_abs())
        .max()
        .unwrap_or(0);
    (f32::from(peak) / 32768.0).sqrt()
}

#[cfg(test)]
mod tests;

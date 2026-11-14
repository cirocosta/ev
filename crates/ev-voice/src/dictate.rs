//! Reversible bounded dictation, shared by native and stdio frontends.

use crate::{
    Error,
    audio::{self, FRAME_BYTES},
    transcription::{Audio, Client, MAX_RECORDING_DURATION},
};
use serde::Serialize;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{Notify, mpsc as async_mpsc};

mod apple;
pub use apple::Apple;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod fast_envelope;
use fast_envelope::FastEnvelope;
#[cfg(test)]
mod scripted;
#[cfg(test)]
use scripted::Script;

#[derive(Clone)]
pub struct Config {
    pub input: Option<PathBuf>,
    pub engine: Engine,
}

/// The recognizer that turns one dictation's audio into text: volatile text
/// through `preview`, the final text as the result. An enum, not a trait:
/// the set is closed (codex, apple, and the test script), each takes
/// different setup, and the loop polls it without boxing.
#[derive(Clone)]
pub enum Engine {
    /// The subscription websocket. `auth` is read only once capture is ready.
    Codex {
        auth: Arc<dyn crate::realtime::TokenSource>,
        endpoint: Option<String>,
    },
    /// On-device Apple speech; macOS only, checked before capture opens.
    Apple(Apple),
    #[cfg(test)]
    Scripted(Script),
}
impl Engine {
    /// Checks what an engine needs from this machine before any audio
    /// starts, for microphone and file input alike. Returns false when the
    /// dictation is released or cancelled meanwhile.
    async fn prepare(&self, controls: &Controls) -> Result<bool, Error> {
        match self {
            Self::Apple(apple) => apple.prepare(controls).await,
            Self::Codex { .. } => Ok(true),
            #[cfg(test)]
            Self::Scripted(_) => Ok(true),
        }
    }
    async fn transcribe(
        self,
        audio: async_mpsc::Receiver<Audio>,
        cancel: &AtomicBool,
        preview: impl FnMut(String),
    ) -> Result<String, Error> {
        match self {
            Self::Codex { auth, endpoint } => {
                let credentials = crate::realtime::credentials(auth, false).await?;
                Client {
                    credentials,
                    endpoint,
                }
                .stream(audio, cancel, preview)
                .await
            }
            Self::Apple(apple) => apple.transcribe(audio, preview).await,
            #[cfg(test)]
            Self::Scripted(script) => script.run(audio, cancel, preview).await,
        }
    }
}

pub fn run_stdio(config: Config) -> Result<(), Error> {
    run_with_io(config, std::io::stdin(), &mut std::io::stdout())
}

#[derive(Serialize)]
struct Event<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    level: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a str>,
}
impl<'a> Event<'a> {
    fn new(kind: &'a str, text: &'a str) -> Self {
        Self {
            kind,
            text,
            error: None,
            level: None,
            source: None,
        }
    }
}
fn write_event(out: &mut impl Write, event: &Event<'_>) -> Result<(), Error> {
    serde_json::to_writer(&mut *out, event)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

/// Events contain no persistent audio; frontends coalesce previews and levels.
#[derive(Debug, PartialEq)]
pub enum Update {
    Ready,
    Stopped,
    Finishing,
    Preview(String),
    Level(f64),
    Final(String),
    Error(String),
}
/// Trailing 160 ms of microphone peaks: 32 successive 5 ms bins, oldest first.
/// Values are absolute PCM amplitudes in 0..=1, without visual gain or smoothing.
pub type Waveform = [f32; 32];

trait Output {
    fn event(&mut self, event: &Event<'_>) -> Result<(), Error>;
    fn wants_waveform(&self) -> bool {
        false
    }
    fn waveform(&mut self, _waveform: Waveform) {}
}
impl<W: Write> Output for W {
    fn event(&mut self, event: &Event<'_>) -> Result<(), Error> {
        write_event(self, event)
    }
}
struct Callback<F> {
    update: F,
    waveform: Option<Box<dyn FnMut(Waveform) + Send>>,
}
impl<F: FnMut(Update)> Output for Callback<F> {
    fn event(&mut self, event: &Event<'_>) -> Result<(), Error> {
        (self.update)(match event.kind {
            "ready" => Update::Ready,
            "finishing" => Update::Finishing,
            "preview" => Update::Preview(event.text.into()),
            "level" => Update::Level(event.level.unwrap_or_default()),
            "final" => Update::Final(event.text.into()),
            "error" => Update::Error(event.error.unwrap_or("dictation failed; try again").into()),
            _ => unreachable!("internal dictation event"),
        });
        Ok(())
    }
    fn wants_waveform(&self) -> bool {
        self.waveform.is_some()
    }
    fn waveform(&mut self, waveform: Waveform) {
        if let Some(callback) = &mut self.waveform {
            callback(waveform);
        }
    }
}
fn emit(out: &mut impl Output, event: &Event<'_>) -> Result<(), Error> {
    out.event(event)
}

/// Only one dictation attempt may own capture, across windows and frontends.
static ACTIVE: AtomicBool = AtomicBool::new(false);
struct Lease;
impl Lease {
    fn acquire() -> Result<Self, Error> {
        ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| "dictation is already active; finish it and try again")?;
        Ok(Self)
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::Release);
    }
}

/// Drop only signals cancellation. Native teardown always stays on workers.
pub struct Session {
    control: Control,
}
impl Session {
    /// Opt-in envelope telemetry, independent of transcription and credentials.
    /// Both callbacks run on the session worker and must return promptly. Peaks
    /// use the existing capture input, never a second audio stream.
    pub fn start_with_waveform(
        configure: impl FnOnce() -> Result<Config, Error> + Send + 'static,
        update: impl FnMut(Update) + Send + 'static,
        waveform: impl FnMut(Waveform) + Send + 'static,
    ) -> Result<Self, Error> {
        Self::start_inner(configure, update, Some(Box::new(waveform)))
    }

    fn start_inner(
        configure: impl FnOnce() -> Result<Config, Error> + Send + 'static,
        mut update: impl FnMut(Update) + Send + 'static,
        waveform: Option<Box<dyn FnMut(Waveform) + Send>>,
    ) -> Result<Self, Error> {
        let lease = Lease::acquire()?;
        let (control, controls) = channel();
        thread::Builder::new()
            .name("dictation".into())
            .spawn(move || {
                let _lease = lease;
                let result = configure().and_then(|config| {
                    run(
                        config,
                        controls,
                        &mut Callback {
                            update: &mut update,
                            waveform,
                        },
                    )
                });
                if let Err(error) = result {
                    update(Update::Error(format!("{error}; try again")));
                }
                update(Update::Stopped);
            })?;
        Ok(Self { control })
    }
    pub fn finish(&self) {
        self.control.send(Command::Finish);
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.control.send(Command::Cancel);
    }
}

#[derive(Clone)]
struct Control {
    state: Arc<ControlState>,
}
struct ControlState {
    finish: AtomicBool,
    cancel: AtomicBool,
    startup_cancel: Arc<AtomicBool>,
    error: Mutex<Option<&'static str>>,
    changed: Notify,
}
struct Controls {
    state: Arc<ControlState>,
}
fn channel() -> (Control, Controls) {
    let state = Arc::new(ControlState {
        finish: AtomicBool::new(false),
        cancel: AtomicBool::new(false),
        startup_cancel: Arc::new(AtomicBool::new(false)),
        error: Mutex::new(None),
        changed: Notify::new(),
    });
    (
        Control {
            state: state.clone(),
        },
        Controls { state },
    )
}
impl Control {
    fn send(&self, command: Command) {
        match command {
            Command::Finish => self.state.finish.store(true, Ordering::Release),
            Command::Cancel => self.state.cancel.store(true, Ordering::Release),
            Command::Error(error) => {
                *self.state.error.lock().expect("controls mutex") = Some(error);
            }
        }
        self.state.startup_cancel.store(true, Ordering::Release);
        self.state.changed.notify_one();
    }
}
impl Controls {
    fn try_recv(&self) -> Result<Command, ()> {
        if self.state.cancel.load(Ordering::Acquire) {
            return Ok(Command::Cancel);
        }
        if let Some(error) = self.state.error.lock().expect("controls mutex").take() {
            return Ok(Command::Error(error));
        }
        if self.state.finish.swap(false, Ordering::AcqRel) {
            return Ok(Command::Finish);
        }
        Err(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Command {
    Finish,
    Cancel,
    Error(&'static str),
}
fn parse_command(line: &[u8]) -> Command {
    match line {
        b"finish" => Command::Finish,
        b"cancel" => Command::Cancel,
        _ => Command::Error("invalid dictation control; restart ev-view"),
    }
}
fn commands(input: impl Read + Send + 'static) -> Controls {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut input = BufReader::new(input);
        loop {
            let mut line = Vec::new();
            let read = input.by_ref().take(65).read_until(b'\n', &mut line);
            let command = match read {
                Ok(0) => Command::Cancel,
                Ok(_) if line.len() > 64 => {
                    Command::Error("dictation control pipe failed; restart ev-view")
                }
                Ok(_) => {
                    if line.last() == Some(&b'\n') {
                        line.pop();
                    }
                    if line.last() == Some(&b'\r') {
                        line.pop();
                    }
                    parse_command(&line)
                }
                Err(_) => Command::Error("dictation control pipe failed; restart ev-view"),
            };
            let terminal = command != Command::Finish;
            tx.send(command);
            if terminal {
                return;
            }
        }
    });
    rx
}

#[derive(Default)]
struct Pending {
    preview: Option<String>,
    level: Option<f64>,
    waveform: Option<Waveform>,
    envelope: Envelope,
    fast_sequence: u64,
}

#[derive(Default)]
struct Envelope {
    peaks: Waveform,
    partial_peak: f32,
    partial_samples: usize,
}
impl Envelope {
    fn push(&mut self, pcm: &[u8]) {
        for bytes in pcm.as_chunks::<2>().0 {
            let sample =
                f32::from(i16::from_le_bytes([bytes[0], bytes[1]]).unsigned_abs()) / 32768.0;
            self.partial_peak = self.partial_peak.max(sample);
            self.partial_samples += 1;
            if self.partial_samples == 120 {
                self.peaks.copy_within(1.., 0);
                self.peaks[31] = self.partial_peak;
                self.partial_peak = 0.0;
                self.partial_samples = 0;
            }
        }
        // The final sub-5ms bin stays partial until more samples arrive. It is
        // discarded on capture teardown rather than inventing padded samples.
    }
}

#[derive(Default)]
struct Updates {
    pending: Mutex<Pending>,
    changed: Notify,
    waveform_enabled: bool,
    fast: OnceLock<Arc<FastEnvelope>>,
}
impl Updates {
    fn with_waveform(waveform_enabled: bool) -> Self {
        Self {
            waveform_enabled,
            ..Self::default()
        }
    }
    fn preview(&self, text: String) {
        self.pending.lock().expect("updates mutex").preview = Some(text);
        self.changed.notify_one();
    }
    fn level(&self, level: f64) {
        self.pending.lock().expect("updates mutex").level = Some(level);
        self.changed.notify_one();
    }
    fn waveform(&self, pcm: &[u8]) {
        if !self.waveform_enabled || self.fast.get().is_some() {
            return;
        }
        let mut pending = self.pending.lock().expect("updates mutex");
        pending.envelope.push(pcm);
        pending.waveform = Some(pending.envelope.peaks);
        self.changed.notify_one();
    }
    fn poll_fast(&self, out: &mut impl Output, recording: bool) {
        if !recording {
            return;
        }
        if let Some(fast) = self.fast.get() {
            let snapshot = {
                let mut pending = self.pending.lock().expect("updates mutex");
                fast.snapshot(pending.fast_sequence)
                    .map(|(sequence, peaks)| {
                        pending.fast_sequence = sequence;
                        peaks
                    })
            };
            if let Some(peaks) = snapshot {
                out.waveform(peaks);
            }
        }
    }
    fn flush(&self, out: &mut impl Output) -> Result<(), Error> {
        let (preview, level, waveform) = {
            let mut pending = self.pending.lock().expect("updates mutex");
            (
                pending.preview.take(),
                pending.level.take(),
                pending.waveform.take(),
            )
        };
        // Waveform delivery precedes text and never holds the capture mutex.
        if let Some(waveform) = waveform {
            out.waveform(waveform);
        }
        if let Some(text) = preview {
            emit(out, &Event::new("preview", &text))?;
        }
        if let Some(level) = level {
            let mut event = Event::new("level", "");
            event.level = Some(level);
            emit(out, &event)?;
        }
        Ok(())
    }
}

pub fn run_with_io(
    config: Config,
    input: impl Read + Send + 'static,
    out: &mut impl Write,
) -> Result<(), Error> {
    let controls = commands(input);
    let _lease = Lease::acquire()?;
    run(config, controls, out)
}
fn run(config: Config, controls: Controls, out: &mut impl Output) -> Result<(), Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(attempt(config, controls, out));
    match result {
        Ok(Some(text)) => emit(out, &Event::new("final", &text)),
        Ok(None) => Ok(()),
        Err(error) => {
            let mut text = error.to_string();
            if ![
                "try again",
                "codex login",
                "System Settings",
                "dictation role",
                "restart ev-view",
            ]
            .iter()
            .any(|step| text.contains(step))
            {
                text.push_str("; try again");
            }
            let mut event = Event::new("error", "");
            event.error = Some(&text);
            emit(out, &event)
        }
    }
}

async fn wait_ready(capture: &Capture, controls: &Controls) -> Result<bool, Error> {
    let startup = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(startup);
    loop {
        match controls.try_recv() {
            Ok(Command::Cancel | Command::Finish) => return Ok(false),
            Ok(Command::Error(error)) => return Err(error.into()),
            Err(()) => {}
        }
        if let Ok(error) = capture.failure.try_recv() {
            return Err(error.into());
        }
        if capture.started.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            () = capture.changed.notified() => {},
            () = controls.state.changed.notified() => {},
            () = &mut startup => return Err("microphone did not start; check microphone permission in System Settings and try again".into()),
        }
    }
    Ok(true)
}

/// A file input plays back in real time, one frame per 20 ms.
const FILE_PACE: Duration = Duration::from_millis(20);

async fn attempt(
    config: Config,
    controls: Controls,
    out: &mut impl Output,
) -> Result<Option<String>, Error> {
    attempt_paced(config, controls, out, FILE_PACE).await
}

/// `pace` lets tests read a file past the frame cap without waiting.
#[allow(clippy::too_many_lines)]
async fn attempt_paced(
    config: Config,
    controls: Controls,
    out: &mut impl Output,
    pace: Duration,
) -> Result<Option<String>, Error> {
    // control cancellation takes precedence over opening hardware or credentials.
    match controls.try_recv() {
        Ok(Command::Cancel | Command::Finish) => return Ok(None),
        Ok(Command::Error(error)) => return Err(error.into()),
        Err(()) => {}
    }
    if !config.engine.prepare(&controls).await? {
        return Ok(None);
    }
    let updates = Arc::new(Updates::with_waveform(out.wants_waveform()));
    let mut capture = match Capture::start(
        config.input.as_deref(),
        pace,
        updates.clone(),
        controls.state.clone(),
    )
    .await
    {
        Ok(capture) => capture,
        Err(error) => match controls.try_recv() {
            Ok(Command::Cancel | Command::Finish) => return Ok(None),
            Ok(Command::Error(error)) => return Err(error.into()),
            Err(()) => return Err(error),
        },
    };
    if !wait_ready(&capture, &controls).await? {
        return Ok(None);
    }
    let mut ready = Event::new("ready", "");
    ready.source = Some(if config.input.is_some() {
        "file"
    } else {
        "microphone"
    });
    emit(out, &ready)?;
    let cancel = AtomicBool::new(false);
    let audio = capture.audio.take().expect("capture receiver owned once");
    let transcription = config
        .engine
        .transcribe(audio, &cancel, |text| updates.preview(text));
    tokio::pin!(transcription);
    let mut fast_poll = updates.fast.get().map(|_| {
        let mut interval = tokio::time::interval(Duration::from_millis(10));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval
    });
    let mut finishing = false;
    let mut deadline = Instant::now() + MAX_RECORDING_DURATION;

    let result = loop {
        tokio::select! {
            result = &mut transcription => {
                let text=match result {Ok(text)=>text,Err(error)=>break Err(error)};
                if !finishing { break Err("dictation ended before release; try again".into()); }
                // a cancel queued with completion must still suppress the final.
                match controls.try_recv() {
                    Ok(Command::Cancel) => break Ok(None),
                    Ok(Command::Error(error)) => break Err(error.into()),
                    _ => {}
                }
                if let Ok(error)=capture.failure.try_recv(){break Err(error.into());}
                break Ok(Some(text));
            }
            () = updates.changed.notified() => updates.flush(out)?,
            _ = async { fast_poll.as_mut().expect("fast timer enabled").tick().await },
                if !finishing && fast_poll.is_some() => updates.poll_fast(out, !finishing),
            () = async {
                tokio::select! {
                    () = controls.state.changed.notified() => {},
                    () = capture.changed.notified() => {},
                    () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {},
                }
            } => {
                match controls.try_recv() {
                    Ok(Command::Cancel) => break Ok(None),
                    Ok(Command::Error(error)) => break Err(error.into()),
                    Ok(Command::Finish) if !finishing => {
                        capture.stop()?;
                        emit(out, &Event::new("finishing", ""))?;
                        finishing = true;
                        deadline = Instant::now()+Duration::from_secs(15);
                    },
                    _ => {}
                }
                if let Ok(error) = capture.failure.try_recv() { break Err(error.into()); }
                if Instant::now() >= deadline {
                    if finishing { break Err("dictation did not finish in time; try again".into()); }
                    capture.stop()?;
                    emit(out, &Event::new("finishing", ""))?;
                    finishing = true; deadline = Instant::now()+Duration::from_secs(15);
                }
            }
        }
    };
    cancel.store(true, Ordering::Release);
    let stopped = capture.stop();
    if matches!(result, Ok(None)) {
        return Ok(None);
    }
    updates.flush(out)?;
    if let Ok(error) = capture.failure.try_recv() {
        return Err(error.into());
    }
    result.and_then(|text| stopped.map(|()| text))
}

struct Capture {
    stop: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    changed: Arc<Notify>,
    audio: Option<async_mpsc::Receiver<Audio>>,
    failure: mpsc::Receiver<String>,
    worker: Option<thread::JoinHandle<()>>,
    error: Option<String>,
    #[cfg(target_os = "macos")]
    native: Option<native::Attempt>,
}
impl Capture {
    // only the macOS capture awaits while starting
    #[cfg_attr(
        not(target_os = "macos"),
        allow(clippy::unused_async, clippy::unused_async_trait_impl)
    )]
    async fn start(
        input: Option<&std::path::Path>,
        pace: Duration,
        updates: Arc<Updates>,
        controls: Arc<ControlState>,
    ) -> Result<Self, Error> {
        let (tx, audio) = async_mpsc::channel(15001);
        let (failed, failure) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let changed = Arc::new(Notify::new());
        let mut capture = Self {
            stop: stop.clone(),
            started: started.clone(),
            changed: changed.clone(),
            audio: Some(audio),
            failure,
            worker: None,
            error: None,
            #[cfg(target_os = "macos")]
            native: None,
        };
        if let Some(path) = input {
            let file = std::fs::File::open(path)?;
            let mut bytes = Vec::new();
            file.take((audio::MAX_INPUT_BYTES + 1) as u64)
                .read_to_end(&mut bytes)?;
            let pcm = audio::parse_wav(&bytes)?;
            capture.worker = Some(thread::spawn(move || {
                let mut offset = 0;
                let mut frames = 0;
                let mut loudest = 0_f64;
                while !stop.load(Ordering::Acquire) {
                    thread::sleep(pace);
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let mut frame = vec![0; FRAME_BYTES];
                    let end = (offset + FRAME_BYTES).min(pcm.len());
                    if offset < pcm.len() {
                        frame[..end - offset].copy_from_slice(&pcm[offset..end]);
                    }
                    offset = end;
                    if !send_frame(&tx, frame, &updates, &mut frames, &mut loudest) {
                        let _ = failed.send("dictation audio buffer overflow; try again".into());
                        changed.notify_one();
                        return;
                    }
                    if !started.swap(true, Ordering::AcqRel) {
                        changed.notify_one();
                    }
                }
            }));
            return Ok(capture);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (failed, controls);
            Err("microphone capture is supported only on macOS; use --input with a PCM16 mono 24 kHz WAV file".into())
        }
        #[cfg(target_os = "macos")]
        {
            capture.native = Some(
                native::Attempt::start(tx, updates, started, changed, failed, controls).await?,
            );
            Ok(capture)
        }
    }
    fn stop(&mut self) -> Result<(), Error> {
        self.stop.store(true, Ordering::Release);
        #[cfg(target_os = "macos")]
        if let Some(mut native) = self.native.take()
            && let Err(error) = native.stop()
        {
            self.error = Some(error.to_string());
        }
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            self.error = Some("microphone capture worker failed".into());
        }
        match &self.error {
            Some(error) => Err(error.clone().into()),
            None => Ok(()),
        }
    }
}
impl Drop for Capture {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
fn send_frame(
    tx: &async_mpsc::Sender<Audio>,
    pcm: Vec<u8>,
    updates: &Updates,
    frames: &mut usize,
    loudest: &mut f64,
) -> bool {
    // drain capture after the bound without admitting more than five minutes.
    if *frames >= 15_000 {
        return true;
    }
    updates.waveform(&pcm);
    *loudest = loudest.max(audio::level(&pcm));
    *frames += 1;
    if (*frames).is_multiple_of(3) {
        updates.level(*loudest);
        *loudest = 0.0;
    }
    tx.try_send(Audio {
        pcm,
        sample_rate: audio::SAMPLE_RATE,
    })
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_protocol_rejects_unrecognized_lines() {
        assert_eq!(parse_command(b"finish"), Command::Finish);
        assert_eq!(parse_command(b"cancel"), Command::Cancel);
        for line in [b"".as_slice(), b" finish", b"finish ", b"FINISH"] {
            assert!(matches!(parse_command(line), Command::Error(_)));
        }
    }
    #[test]
    fn events_keep_viewer_wire_fields() {
        for line in include_str!("../tests/fixtures/stdio.ndjson").lines() {
            let event: serde_json::Value = serde_json::from_str(line).unwrap();
            assert!(event["type"].is_string());
            assert!(event["text"].is_string());
        }
        let mut bytes = Vec::new();
        emit(&mut bytes, &Event::new("preview", "say \"hello\"\n世界")).unwrap();
        assert_eq!(
            String::from_utf8(bytes).unwrap(),
            "{\"type\":\"preview\",\"text\":\"say \\\"hello\\\"\\n世界\"}\n"
        );
    }
    #[test]
    fn telemetry_coalesces_and_flushes_preview_before_level() {
        let updates = Updates::default();
        updates.preview("old".into());
        updates.preview("new".into());
        updates.level(0.5);
        let mut bytes = Vec::new();
        updates.flush(&mut bytes).unwrap();
        let lines = String::from_utf8(bytes).unwrap();
        assert_eq!(lines.lines().count(), 2);
        assert!(lines.starts_with("{\"type\":\"preview\",\"text\":\"new\"}"));
    }
}

#[cfg(test)]
mod waveform_tests {
    use super::*;

    #[derive(Default)]
    struct Sink(Vec<Waveform>);
    impl Output for Sink {
        fn event(&mut self, _: &Event<'_>) -> Result<(), Error> {
            Ok(())
        }
        fn waveform(&mut self, waveform: Waveform) {
            self.0.push(waveform);
        }
    }
    fn bin(sample: i16) -> Vec<u8> {
        sample.to_le_bytes().repeat(120)
    }

    #[test]
    fn peaks_preserve_pcm_sign_extremes_and_five_ms_order() {
        let mut envelope = Envelope::default();
        let pcm: Vec<u8> = [0, 16384, i16::MIN, 8192]
            .into_iter()
            .flat_map(bin)
            .collect();
        envelope.push(&pcm);
        assert_eq!(&envelope.peaks[..28], &[0.0; 28]);
        assert_eq!(&envelope.peaks[28..], &[0.0, 0.5, 1.0, 0.25]);
        envelope.push(&vec![0; 32 * 240]);
        assert_eq!(envelope.peaks, [0.0; 32]);
    }

    #[test]
    fn partial_native_frames_do_not_invent_or_lose_bins() {
        let mut envelope = Envelope::default();
        envelope.push(&i16::MIN.to_le_bytes().repeat(60));
        assert_eq!(envelope.peaks, [0.0; 32]);
        envelope.push(&[0; 120]);
        assert_eq!(envelope.peaks[31], 1.0);
        assert_eq!(envelope.partial_samples, 0);
        envelope.push(&[255]);
        assert_eq!(
            envelope.partial_samples, 0,
            "ignore incomplete PCM16 samples"
        );
    }

    #[test]
    fn coalescing_keeps_history_across_flushes_without_backlog() {
        let updates = Updates::with_waveform(true);
        let mut sink = Sink::default();
        updates.waveform(&bin(16384));
        updates.flush(&mut sink).unwrap();
        assert_eq!(sink.0[0][31], 0.5);
        updates.waveform(&bin(8192));
        updates.waveform(&bin(32767));
        updates.flush(&mut sink).unwrap();
        updates.flush(&mut sink).unwrap();
        assert_eq!(
            sink.0.len(),
            2,
            "latest snapshot, never one event per old frame"
        );
        assert_eq!(&sink.0[1][29..], &[0.5, 0.25, 32767.0 / 32768.0]);
    }

    #[test]
    fn supported_fast_source_suppresses_tap_and_stops_delivery_when_finishing() {
        let updates = Updates::with_waveform(true);
        let fast = Arc::new(FastEnvelope::new());
        assert!(updates.fast.set(fast.clone()).is_ok());
        updates.waveform(&bin(i16::MIN));
        let mut sink = Sink::default();
        updates.flush(&mut sink).unwrap();
        assert_eq!(sink.0, [] as [Waveform; 0]);
        fast.push(240, 48000.0, |_| -0.5);
        updates.poll_fast(&mut sink, true);
        updates.poll_fast(&mut sink, true);
        assert_eq!(sink.0.len(), 1, "unchanged snapshots are not repeated");
        assert_eq!(sink.0[0][31], 0.5);
        fast.push(240, 48000.0, |_| 1.0);
        updates.poll_fast(&mut sink, false);
        assert_eq!(sink.0.len(), 1, "no fast delivery while finishing");
        fast.deactivate();
        updates.poll_fast(&mut sink, true);
        assert_eq!(sink.0.len(), 1, "stale state cannot deliver after stop");
        let normal = Updates::default();
        assert!(
            normal.fast.get().is_none(),
            "new sessions never inherit a sink"
        );
    }

    #[test]
    fn existing_frontends_do_not_compute_or_emit_waveforms() {
        let updates = Updates::default();
        updates.waveform(&bin(i16::MIN));
        let pending = updates.pending.lock().unwrap();
        assert_eq!(pending.envelope.peaks, [0.0; 32]);
        assert!(pending.waveform.is_none());
        drop(pending);
        let mut wire = Vec::new();
        assert!(!wire.wants_waveform());
        updates.flush(&mut wire).unwrap();
        assert_eq!(wire, [] as [u8; 0]);
    }
}

#[cfg(test)]
mod capture_tests {
    use super::*;
    #[test]
    fn audio_queue_overflow_fails_closed_and_recording_has_a_fixed_memory_bound() {
        let (tx, _rx) = async_mpsc::channel(1);
        let updates = Updates::default();
        let mut frames = 0;
        let mut loudest = 0.0;
        assert!(send_frame(
            &tx,
            vec![0; FRAME_BYTES],
            &updates,
            &mut frames,
            &mut loudest
        ));
        assert!(!send_frame(
            &tx,
            vec![0; FRAME_BYTES],
            &updates,
            &mut frames,
            &mut loudest
        ));
        frames = 15000;
        assert!(send_frame(
            &tx,
            vec![0; FRAME_BYTES],
            &updates,
            &mut frames,
            &mut loudest
        ));
        assert_eq!(
            frames, 15000,
            "no additional memory admitted past five minutes"
        );
    }
}

#[cfg(test)]
mod authentication_tests {
    use super::*;
    use crate::realtime::Credentials;
    struct Auth {
        started: Arc<AtomicBool>,
        release: Arc<AtomicBool>,
    }
    impl crate::realtime::TokenSource for Auth {
        fn credentials(&self, force: bool) -> Result<Credentials, Error> {
            self.credentials_cancellable(force, &AtomicBool::new(false))
        }
        fn credentials_cancellable(
            &self,
            _force: bool,
            cancel: &AtomicBool,
        ) -> Result<Credentials, Error> {
            self.started.store(true, Ordering::Release);
            while !self.release.load(Ordering::Acquire) && !cancel.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(1));
            }
            Err("fixture credentials unavailable".into())
        }
    }
    fn config(root: &std::path::Path, auth: Arc<Auth>) -> Config {
        let input = root.join("input.wav");
        let mut wav = audio::wav_header(960).to_vec();
        wav.extend_from_slice(&vec![0; 960]);
        std::fs::write(&input, wav).unwrap();
        Config {
            input: Some(input),
            engine: Engine::Codex {
                auth,
                endpoint: None,
            },
        }
    }
    #[tokio::test]
    async fn waveform_arrives_before_credentials_and_without_waiting_for_rms_throttle() {
        struct Sink {
            control: Control,
            frames: Vec<Waveform>,
            ready: bool,
        }
        impl Output for Sink {
            fn event(&mut self, event: &Event<'_>) -> Result<(), Error> {
                if event.kind == "ready" {
                    self.ready = true;
                }
                Ok(())
            }
            fn wants_waveform(&self) -> bool {
                true
            }
            fn waveform(&mut self, waveform: Waveform) {
                assert!(self.ready);
                self.frames.push(waveform);
                self.control.send(Command::Cancel);
            }
        }
        let root = crate::private_tempdir().unwrap();
        let release = Arc::new(AtomicBool::new(false));
        let auth = Arc::new(Auth {
            started: Arc::new(AtomicBool::new(false)),
            release: release.clone(),
        });
        let config = config(root.path(), auth);
        let input = config.input.as_ref().unwrap();
        let mut wav = audio::wav_header(960).to_vec();
        wav.extend_from_slice(&i16::MIN.to_le_bytes().repeat(480));
        std::fs::write(input, wav).unwrap();
        let (control, controls) = channel();
        let mut sink = Sink {
            control,
            frames: Vec::new(),
            ready: false,
        };
        let result =
            tokio::time::timeout(Duration::from_secs(2), attempt(config, controls, &mut sink))
                .await;
        release.store(true, Ordering::Release);
        assert_eq!(result.unwrap().unwrap(), None);
        assert_eq!(
            &sink.frames[0][28..],
            &[1.0; 4],
            "first 20ms frame, before the 60ms RMS event"
        );
    }

    #[tokio::test]
    async fn finish_reports_capture_stopped_while_transcription_is_pending() {
        struct Output {
            bytes: Vec<u8>,
            stopped: Arc<AtomicBool>,
        }
        impl Write for Output {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.bytes.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                if self
                    .bytes
                    .windows(11)
                    .any(|bytes| bytes == b"\"finishing\"")
                {
                    self.stopped.store(true, Ordering::Release);
                }
                Ok(())
            }
        }
        let root = crate::private_tempdir().unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let stopped = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let auth = Arc::new(Auth {
            started: started.clone(),
            release: release.clone(),
        });
        let (tx, rx) = channel();
        let observed = stopped.clone();
        let trigger = tokio::spawn(async move {
            while !started.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tx.send(Command::Finish);
            while !observed.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tx.send(Command::Cancel);
        });
        let mut output = Output {
            bytes: Vec::new(),
            stopped,
        };
        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            attempt(config(root.path(), auth), rx, &mut output),
        )
        .await;
        release.store(true, Ordering::Release);
        assert_eq!(outcome.unwrap().unwrap(), None);
        trigger.await.unwrap();
        let frames: Vec<serde_json::Value> = String::from_utf8(output.bytes)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            frames
                .iter()
                .filter(|frame| frame["type"] == "finishing")
                .count(),
            1
        );
        assert_eq!(frames.first().unwrap()["type"], "ready");
    }

    #[tokio::test]
    async fn cancellation_remains_responsive_while_credentials_are_blocked() {
        let root = crate::private_tempdir().unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let auth = Arc::new(Auth {
            started: started.clone(),
            release: release.clone(),
        });
        let (tx, rx) = channel();
        let trigger = tokio::spawn(async move {
            while !started.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tx.send(Command::Cancel);
        });
        let mut output = Vec::new();
        let outcome = tokio::time::timeout(
            Duration::from_secs(1),
            attempt(config(root.path(), auth), rx, &mut output),
        )
        .await;
        release.store(true, Ordering::Release);
        assert_eq!(outcome.unwrap().unwrap(), None);
        trigger.await.unwrap();
        assert!(!String::from_utf8(output).unwrap().contains("\"final\""));
    }
    #[test]
    fn stdio_cancellation_joins_the_runtime_with_a_blocked_refresh() {
        struct Input(Arc<AtomicBool>, bool);
        impl Read for Input {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                if self.1 {
                    return Ok(0);
                }
                while !self.0.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(1));
                }
                bytes[..7].copy_from_slice(b"cancel\n");
                self.1 = true;
                Ok(7)
            }
        }
        let root = crate::private_tempdir().unwrap();
        let started = Arc::new(AtomicBool::new(false));
        let auth = Arc::new(Auth {
            started: started.clone(),
            release: Arc::new(AtomicBool::new(false)),
        });
        let _serial = session_tests::SERIAL.lock().unwrap();
        let began = Instant::now();
        let mut output = Vec::new();
        run_with_io(
            config(root.path(), auth),
            Input(started, false),
            &mut output,
        )
        .unwrap();
        assert!(began.elapsed() < Duration::from_secs(1));
        assert!(!String::from_utf8(output).unwrap().contains("\"final\""));
    }
    #[tokio::test]
    async fn credential_failure_keeps_its_diagnostic_instead_of_claiming_early_release() {
        let root = crate::private_tempdir().unwrap();
        let auth = Arc::new(Auth {
            started: Arc::new(AtomicBool::new(false)),
            release: Arc::new(AtomicBool::new(true)),
        });
        let (_tx, rx) = channel();
        let error = attempt(config(root.path(), auth), rx, &mut Vec::new())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "fixture credentials unavailable");
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod native;

#[cfg(test)]
mod session_tests {
    use super::*;
    pub(super) static SERIAL: Mutex<()> = Mutex::new(());

    #[test]
    fn session_excludes_other_windows_and_drop_never_waits_for_policy_or_native_work() {
        let _serial = SERIAL.lock().unwrap();
        // synchronize with the stdio frontend's lease without opening any device.
        let until = Instant::now() + Duration::from_secs(2);
        while ACTIVE.load(Ordering::Acquire) {
            assert!(Instant::now() < until);
            thread::yield_now();
        }
        let (entered, ready) = mpsc::sync_channel(1);
        let (release, released) = mpsc::sync_channel(1);
        let (events, receive) = mpsc::channel();
        let session = Session::start_with_waveform(
            move || {
                entered.send(()).unwrap();
                released.recv().unwrap();
                Err("fixture denied policy".into())
            },
            move |update| {
                events.send(update).unwrap();
            },
            |_| {},
        )
        .unwrap();
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = Session::start_with_waveform(
            || panic!("busy frontend must not evaluate policy or open capture"),
            |_| {},
            |_| {},
        );
        assert!(second.err().unwrap().to_string().contains("already active"));
        let before = Instant::now();
        drop(session);
        assert!(before.elapsed() < Duration::from_millis(50));
        assert!(
            receive.try_recv().is_err(),
            "policy is still blocked, drop did not join it"
        );
        release.send(()).unwrap();
        assert!(
            matches!(receive.recv_timeout(Duration::from_secs(2)).unwrap(), Update::Error(error) if error.contains("fixture denied policy"))
        );
        assert_eq!(
            receive.recv_timeout(Duration::from_secs(2)).unwrap(),
            Update::Stopped
        );
        let until = Instant::now() + Duration::from_secs(2);
        while ACTIVE.load(Ordering::Acquire) {
            assert!(Instant::now() < until);
            thread::yield_now();
        }
    }

    #[tokio::test]
    async fn release_or_cancel_before_ready_does_not_open_input_or_credentials() {
        struct NeverAuth;
        impl crate::realtime::TokenSource for NeverAuth {
            fn credentials(&self, _: bool) -> Result<crate::realtime::Credentials, Error> {
                panic!("credentials accessed before readiness")
            }
        }
        for command in [Command::Finish, Command::Cancel] {
            let (tx, rx) = channel();
            tx.send(command);
            let mut output = Vec::new();
            assert_eq!(
                attempt(
                    Config {
                        input: Some("/nonexistent/dictation.wav".into()),
                        engine: Engine::Codex {
                            auth: Arc::new(NeverAuth),
                            endpoint: None,
                        },
                    },
                    rx,
                    &mut output
                )
                .await
                .unwrap(),
                None
            );
            assert_eq!(output, [] as [u8; 0]);
        }
    }

    #[tokio::test]
    async fn first_pcm_wakes_readiness_and_stays_buffered_without_credentials() {
        let root = crate::private_tempdir().unwrap();
        let path = root.path().join("initial.wav");
        let pcm: Vec<u8> = (0..FRAME_BYTES)
            .map(|index| u8::try_from(index % 251).unwrap())
            .collect();
        let mut wav = audio::wav_header(u32::try_from(pcm.len()).unwrap()).to_vec();
        wav.extend_from_slice(&pcm);
        std::fs::write(&path, wav).unwrap();
        let mut capture = Capture::start(
            Some(&path),
            FILE_PACE,
            Arc::new(Updates::default()),
            channel().1.state,
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(1), capture.changed.notified())
            .await
            .unwrap();
        assert!(capture.started.load(Ordering::Acquire));
        assert_eq!(capture.audio.as_mut().unwrap().try_recv().unwrap().pcm, pcm);
        capture.stop().unwrap();
        assert!(capture.audio.as_mut().unwrap().recv().await.is_none());
    }
}

#[cfg(test)]
mod engine_tests {
    use super::*;

    fn input(root: &std::path::Path, frames: usize) -> PathBuf {
        let path = root.join("input.wav");
        let pcm = 1000_i16.to_le_bytes().repeat(frames * FRAME_BYTES / 2);
        let mut wav = audio::wav_header(u32::try_from(pcm.len()).unwrap()).to_vec();
        wav.extend_from_slice(&pcm);
        std::fs::write(&path, wav).unwrap();
        path
    }
    fn events(bytes: &[u8]) -> Vec<serde_json::Value> {
        String::from_utf8(bytes.to_vec())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|event: &serde_json::Value| event["type"] != "level")
            .collect()
    }
    fn scripted(path: PathBuf, script: &Script) -> Config {
        Config {
            input: Some(path),
            engine: Engine::Scripted(script.clone()),
        }
    }

    #[test]
    fn scripted_engine_streams_previews_and_the_final_text_without_credentials() {
        let root = crate::private_tempdir().unwrap();
        let (control, controls) = channel();
        let script = Script {
            previews: vec!["hel", "hello"],
            text: "hello world",
            command: Some((2, Command::Finish, control)),
            ..Script::default()
        };
        let mut out = Vec::new();
        run(scripted(input(root.path(), 3), &script), controls, &mut out).unwrap();
        let events = events(&out);
        assert_eq!(events[0]["type"], "ready");
        assert_eq!(events[0]["source"], "file");
        let preview = events.iter().position(|e| e["text"] == "hello").unwrap();
        let finishing = events
            .iter()
            .position(|e| e["type"] == "finishing")
            .unwrap();
        assert!(preview < events.len() - 1 && finishing < events.len() - 1);
        assert_eq!(
            events.last().unwrap(),
            &serde_json::json!({"type": "final", "text": "hello world"})
        );
        assert!(script.frames.load(Ordering::Acquire) >= 2);
    }

    #[test]
    fn cancel_while_the_engine_streams_suppresses_the_final_text() {
        let root = crate::private_tempdir().unwrap();
        let (control, controls) = channel();
        let script = Script {
            previews: vec!["hel"],
            text: "hello",
            command: Some((1, Command::Cancel, control)),
            ..Script::default()
        };
        let mut out = Vec::new();
        run(scripted(input(root.path(), 3), &script), controls, &mut out).unwrap();
        let events = events(&out);
        assert_eq!(events[0]["type"], "ready");
        assert!(
            events
                .iter()
                .all(|e| e["type"] != "final" && e["type"] != "error"),
            "{events:?}"
        );
    }

    #[test]
    fn an_engine_error_ends_the_dictation_with_its_message() {
        let root = crate::private_tempdir().unwrap();
        let script = Script {
            previews: vec!["hel"],
            error: Some("fixture recognizer failed"),
            text: "hello",
            ..Script::default()
        };
        let mut out = Vec::new();
        run(
            scripted(input(root.path(), 3), &script),
            channel().1,
            &mut out,
        )
        .unwrap();
        let events = events(&out);
        assert_eq!(
            events.last().unwrap(),
            &serde_json::json!({"type": "error", "text": "", "error": "fixture recognizer failed; try again"})
        );
        assert!(events.iter().all(|e| e["type"] != "final"));
        assert_eq!(script.frames.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn the_engine_receives_at_most_five_minutes_of_frames() {
        let root = crate::private_tempdir().unwrap();
        let (control, controls) = channel();
        let script = Script {
            text: "capped",
            command: Some((15_000, Command::Finish, control)),
            ..Script::default()
        };
        // capture pads a file with silence and, unpaced, outruns the cap at once.
        let config = scripted(input(root.path(), 1), &script);
        let text = tokio::time::timeout(
            Duration::from_secs(10),
            attempt_paced(config, controls, &mut Vec::new(), Duration::ZERO),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(text.as_deref(), Some("capped"));
        assert_eq!(script.frames.load(Ordering::Acquire), 15_000);
    }
}

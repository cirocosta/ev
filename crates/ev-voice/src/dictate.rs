//! One reversible, bounded NDJSON dictation attempt for the viewer.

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
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::{Notify, mpsc as async_mpsc};

#[derive(Clone)]
pub struct Config {
    pub input: Option<PathBuf>,
    pub endpoint: Option<String>,
    pub auth: Arc<dyn crate::realtime::TokenSource>,
}

pub fn run_with_auth(
    args: &[String],
    auth: Arc<dyn crate::realtime::TokenSource>,
) -> Result<(), Error> {
    run_config(
        args,
        Config {
            input: None,
            endpoint: None,
            auth,
        },
    )
}
fn run_config(args: &[String], mut config: Config) -> Result<(), Error> {
    let mut cursor = args.iter();
    while let Some(arg) = cursor.next() {
        match arg.as_str() {
            "--stdio" => {}
            "--input" => {
                config.input = Some(cursor.next().ok_or("--input requires a WAV path")?.into());
            }
            arg if arg.starts_with("--input=") => config.input = Some(arg[8..].into()),
            _ => return Err(format!("unknown dictate argument: {arg}").into()),
        }
    }
    run_stdio(config)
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
fn emit(out: &mut impl Write, event: &Event<'_>) -> Result<(), Error> {
    serde_json::to_writer(&mut *out, event)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

#[derive(Debug, PartialEq)]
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
fn commands(input: impl Read + Send + 'static) -> mpsc::Receiver<Command> {
    let (tx, rx) = mpsc::sync_channel(1);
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
            if tx.send(command).is_err() || terminal {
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
}
#[derive(Default)]
struct Updates {
    pending: Mutex<Pending>,
    changed: Notify,
}
impl Updates {
    fn preview(&self, text: String) {
        self.pending.lock().expect("updates mutex").preview = Some(text);
        self.changed.notify_one();
    }
    fn level(&self, level: f64) {
        self.pending.lock().expect("updates mutex").level = Some(level);
        self.changed.notify_one();
    }
    fn flush(&self, out: &mut impl Write) -> Result<(), Error> {
        let pending = std::mem::take(&mut *self.pending.lock().expect("updates mutex"));
        if let Some(text) = pending.preview {
            emit(out, &Event::new("preview", &text))?;
        }
        if let Some(level) = pending.level {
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

async fn attempt(
    config: Config,
    controls: mpsc::Receiver<Command>,
    out: &mut impl Write,
) -> Result<Option<String>, Error> {
    // control cancellation takes precedence over opening hardware or credentials.
    match controls.try_recv() {
        Ok(Command::Cancel | Command::Finish) => return Ok(None),
        Ok(Command::Error(error)) => return Err(error.into()),
        Err(_) => {}
    }
    let updates = Arc::new(Updates::default());
    let mut capture = Capture::start(config.input.as_deref(), updates.clone())?;
    let startup = Instant::now() + Duration::from_secs(10);
    loop {
        match controls.try_recv() {
            Ok(Command::Cancel | Command::Finish) => return Ok(None),
            Ok(Command::Error(error)) => return Err(error.into()),
            Err(_) => {}
        }
        if capture.started.load(Ordering::Acquire) {
            break;
        }
        if let Ok(error) = capture.failure.try_recv() {
            return Err(error.into());
        }
        if Instant::now() >= startup {
            return Err("microphone did not start; check microphone permission in System Settings and try again".into());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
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
    let transcription = async {
        let credentials = crate::realtime::credentials(config.auth, false).await?;
        let client = Client {
            credentials,
            endpoint: config.endpoint,
        };
        client
            .stream(audio, &cancel, |text| updates.preview(text))
            .await
    };
    tokio::pin!(transcription);
    let mut finishing = false;
    let mut deadline = Instant::now() + MAX_RECORDING_DURATION;
    let mut ticker = tokio::time::interval(Duration::from_millis(10));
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
            _ = ticker.tick() => {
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
    audio: Option<async_mpsc::Receiver<Audio>>,
    failure: mpsc::Receiver<String>,
    worker: Option<thread::JoinHandle<()>>,
    error: Option<String>,
    #[cfg(target_os = "macos")]
    process: Option<std::process::Child>,
    #[cfg(target_os = "macos")]
    control: Option<std::process::ChildStdin>,
    #[cfg(target_os = "macos")]
    directory: Option<tempfile::TempDir>,
}
impl Capture {
    fn start(input: Option<&std::path::Path>, updates: Arc<Updates>) -> Result<Self, Error> {
        let (tx, audio) = async_mpsc::channel(15001);
        let (failed, failure) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let started = Arc::new(AtomicBool::new(false));
        let mut capture = Self {
            stop: stop.clone(),
            started: started.clone(),
            audio: Some(audio),
            failure,
            worker: None,
            error: None,
            #[cfg(target_os = "macos")]
            process: None,
            #[cfg(target_os = "macos")]
            control: None,
            #[cfg(target_os = "macos")]
            directory: None,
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
                    thread::sleep(Duration::from_millis(20));
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let mut frame = vec![0; FRAME_BYTES];
                    let end = (offset + FRAME_BYTES).min(pcm.len());
                    if offset < pcm.len() {
                        frame[..end - offset].copy_from_slice(&pcm[offset..end]);
                    }
                    offset = end;
                    started.store(true, Ordering::Release);
                    if !send_frame(&tx, frame, &updates, &mut frames, &mut loudest) {
                        let _ = failed.send("dictation audio buffer overflow; try again".into());
                        return;
                    }
                }
            }));
            return Ok(capture);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = failed;
            Err("microphone capture is supported only on macOS; use --input with a PCM16 mono 24 kHz WAV file".into())
        }
        #[cfg(target_os = "macos")]
        {
            use std::{
                os::unix::process::CommandExt,
                process::{Command, Stdio},
            };
            let directory = crate::private_tempdir()?;
            let script = directory.path().join("capture.swift");
            std::fs::write(&script, include_str!("../assets/capture.swift"))?;
            let mut process = Command::new("/usr/bin/swift")
                .arg(&script)
                .process_group(0)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let stdout = process.stdout.take().ok_or("microphone pipe unavailable")?;
            capture.control = process.stdin.take();
            capture.process = Some(process);
            capture.directory = Some(directory);
            capture.worker = Some(thread::spawn(move || {
                feed_reader(stdout, &tx, &updates, &stop, &started, &failed);
            }));
            Ok(capture)
        }
    }
    fn stop(&mut self) -> Result<(), Error> {
        self.stop.store(true, Ordering::Release);
        #[cfg(target_os = "macos")]
        if let Some(mut process) = self.process.take() {
            if let Some(mut control) = self.control.take() {
                let _ = control.write_all(b"finish\n");
                let _ = control.flush();
            }
            let until = Instant::now() + Duration::from_secs(2);
            let mut exited = false;
            while Instant::now() < until {
                match process.try_wait() {
                    Ok(Some(status)) => {
                        exited = true;
                        if !status.success() {
                            self.error =
                                Some("microphone capture failed while stopping; try again".into());
                        }
                        break;
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(5)),
                    Err(error) => {
                        self.error = Some(format!("wait for microphone capture: {error}"));
                        break;
                    }
                }
            }
            if !exited {
                if let Ok(pid) = i32::try_from(process.id()) {
                    let _ = nix::sys::signal::killpg(
                        nix::unistd::Pid::from_raw(pid),
                        nix::sys::signal::Signal::SIGKILL,
                    );
                }
                let _ = process.kill();
                let _ = process.wait();
                if self.error.is_none() {
                    self.error = Some("microphone did not stop in time; try again".into());
                }
            }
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
#[cfg(any(target_os = "macos", test))]
fn feed_reader(
    mut reader: impl Read,
    tx: &async_mpsc::Sender<Audio>,
    updates: &Updates,
    stop: &AtomicBool,
    started: &AtomicBool,
    failed: &mpsc::Sender<String>,
) {
    let mut frame = Vec::with_capacity(FRAME_BYTES);
    let mut bytes = [0; 4096];
    let mut frames = 0;
    let mut loudest = 0_f64;
    loop {
        let count = match reader.read(&mut bytes) {
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                if !stop.load(Ordering::Acquire) {
                    let _=failed.send("microphone capture failed; check permission in System Settings and try again".into());
                }
                0
            }
        };
        if count == 0 {
            if !frame.len().is_multiple_of(2) {
                let _ =
                    failed.send("microphone returned incomplete PCM16 samples; try again".into());
                return;
            }
            if !frame.is_empty() && !send_frame(tx, frame, updates, &mut frames, &mut loudest) {
                let _ = failed.send("dictation audio buffer overflow; try again".into());
            }
            if !stop.load(Ordering::Acquire) {
                let _ = failed.send("microphone capture ended before release; try again".into());
            }
            return;
        }
        started.store(true, Ordering::Release);
        let mut data = &bytes[..count];
        while !data.is_empty() {
            let take = (FRAME_BYTES - frame.len()).min(data.len());
            frame.extend_from_slice(&data[..take]);
            data = &data[take..];
            if frame.len() == FRAME_BYTES {
                let ready = std::mem::replace(&mut frame, Vec::with_capacity(FRAME_BYTES));
                if !send_frame(tx, ready, updates, &mut frames, &mut loudest) {
                    let _ = failed.send("dictation audio buffer overflow; try again".into());
                    return;
                }
            }
        }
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
mod capture_tests {
    use super::*;
    struct Fragments(std::io::Cursor<Vec<u8>>);
    impl Read for Fragments {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let count = out.len().min(7);
            self.0.read(&mut out[..count])
        }
    }
    #[test]
    fn stop_drains_fragmented_pcm_including_final_partial_frame() {
        let bytes = (0..FRAME_BYTES + 22)
            .map(|index| u8::try_from(index % 251).unwrap())
            .collect::<Vec<_>>();
        let (tx, mut rx) = async_mpsc::channel(3);
        let (failed, errors) = mpsc::channel();
        let started = AtomicBool::new(false);
        feed_reader(
            Fragments(std::io::Cursor::new(bytes.clone())),
            &tx,
            &Updates::default(),
            &AtomicBool::new(true),
            &started,
            &failed,
        );
        let first = rx.try_recv().unwrap();
        let partial = rx.try_recv().unwrap();
        assert_eq!(first.pcm.len(), FRAME_BYTES);
        assert_eq!(partial.pcm.len(), 22);
        assert_eq!([first.pcm, partial.pcm].concat(), bytes);
        assert!(started.load(Ordering::Acquire));
        assert!(matches!(errors.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }
    #[test]
    fn odd_pcm_and_capture_overflow_are_errors_not_successful_finalization() {
        let (tx, _rx) = async_mpsc::channel(1);
        let (failed, errors) = mpsc::channel();
        feed_reader(
            std::io::Cursor::new(vec![0; 3]),
            &tx,
            &Updates::default(),
            &AtomicBool::new(true),
            &AtomicBool::new(false),
            &failed,
        );
        assert!(errors.try_recv().unwrap().contains("incomplete PCM16"));
        feed_reader(
            std::io::Cursor::new(vec![0; FRAME_BYTES * 3]),
            &tx,
            &Updates::default(),
            &AtomicBool::new(true),
            &AtomicBool::new(false),
            &failed,
        );
        assert!(errors.try_recv().unwrap().contains("buffer overflow"));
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
            endpoint: None,
            auth,
        }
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
        let (tx, rx) = mpsc::channel();
        let observed = stopped.clone();
        let trigger = tokio::spawn(async move {
            while !started.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tx.send(Command::Finish).unwrap();
            while !observed.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tx.send(Command::Cancel).unwrap();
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
        let (tx, rx) = mpsc::channel();
        let trigger = tokio::spawn(async move {
            while !started.load(Ordering::Acquire) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            tx.send(Command::Cancel).unwrap();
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
        let (_tx, rx) = mpsc::channel();
        let error = attempt(config(root.path(), auth), rx, &mut Vec::new())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "fixture credentials unavailable");
    }
}

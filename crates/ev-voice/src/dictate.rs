//! One reversible, bounded NDJSON dictation attempt for the viewer.

use crate::{
    Error,
    audio::{self, FRAME_BYTES},
    transcription::{Audio, Client, Credentials, MAX_RECORDING_DURATION},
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
    pub codex_home: PathBuf,
    pub endpoint: Option<String>,
}

impl Config {
    pub fn from_environment() -> Result<Self, Error> {
        let codex_home = match std::env::var_os("CODEX_HOME") {
            Some(path) => PathBuf::from(path),
            None => PathBuf::from(
                std::env::var_os("HOME")
                    .ok_or("HOME is not set; set CODEX_HOME and run codex login")?,
            )
            .join(".codex"),
        };
        Ok(Self {
            input: None,
            codex_home,
            endpoint: None,
        })
    }
}

pub fn run(args: &[String]) -> Result<(), Error> {
    let mut config = Config::from_environment()?;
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
    let credentials = Credentials::from_codex_home(&config.codex_home)?;
    let client = Client {
        credentials,
        endpoint: config.endpoint,
    };
    let cancel = AtomicBool::new(false);
    let audio = capture.audio.take().expect("capture receiver owned once");
    let transcription = client.stream(audio, &cancel, |text| updates.preview(text));
    tokio::pin!(transcription);
    let mut finishing = false;
    let mut deadline = Instant::now() + MAX_RECORDING_DURATION;
    let mut ticker = tokio::time::interval(Duration::from_millis(10));
    let result = loop {
        tokio::select! {
            result = &mut transcription => {
                if !finishing { break Err("dictation ended before release; try again".into()); }
                // a cancel queued with completion must still suppress the final.
                match controls.try_recv() {
                    Ok(Command::Cancel) => break Ok(None),
                    Ok(Command::Error(error)) => break Err(error.into()),
                    _ => {}
                }
                break result.map(Some);
            }
            () = updates.changed.notified() => updates.flush(out)?,
            _ = ticker.tick() => {
                match controls.try_recv() {
                    Ok(Command::Cancel) => break Ok(None),
                    Ok(Command::Error(error)) => break Err(error.into()),
                    Ok(Command::Finish) if !finishing => { capture.stop()?; finishing = true; deadline = Instant::now()+Duration::from_secs(15); },
                    _ => {}
                }
                if let Ok(error) = capture.failure.try_recv() { break Err(error.into()); }
                if Instant::now() >= deadline {
                    if finishing { break Err("dictation did not finish in time; try again".into()); }
                    emit(out, &Event::new("finishing", ""))?;
                    capture.stop()?; finishing = true; deadline = Instant::now()+Duration::from_secs(15);
                }
            }
        }
    };
    cancel.store(true, Ordering::Release);
    capture.stop()?;
    if !matches!(result, Ok(None)) {
        updates.flush(out)?;
    }
    result
}

struct Capture {
    stop: Arc<AtomicBool>,
    started: Arc<AtomicBool>,
    audio: Option<async_mpsc::Receiver<Audio>>,
    failure: mpsc::Receiver<String>,
    worker: Option<thread::JoinHandle<()>>,
    #[cfg(target_os = "macos")]
    process: Option<std::process::Child>,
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
            #[cfg(target_os = "macos")]
            process: None,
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
            use std::process::{Command, Stdio};
            let directory = crate::private_tempdir()?;
            let script = directory.path().join("capture.swift");
            std::fs::write(&script, include_str!("../assets/capture.swift"))?;
            let mut process = Command::new("/usr/bin/swift")
                .arg(&script)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let mut stdout = process.stdout.take().ok_or("microphone pipe unavailable")?;
            capture.process = Some(process);
            capture.directory = Some(directory);
            capture.worker = Some(thread::spawn(move || {
                let mut frames = 0;
                let mut loudest = 0_f64;
                loop {
                    let mut frame = vec![0; FRAME_BYTES];
                    match stdout.read_exact(&mut frame) {
                        Ok(()) => {
                            started.store(true, Ordering::Release);
                            if !send_frame(&tx, frame, &updates, &mut frames, &mut loudest) {
                                let _ = failed
                                    .send("dictation audio buffer overflow; try again".into());
                                return;
                            }
                        }
                        Err(_) if stop.load(Ordering::Acquire) => return,
                        Err(_) => {
                            let _=failed.send("microphone capture failed; check permission in System Settings and try again".into());
                            return;
                        }
                    }
                }
            }));
            Ok(capture)
        }
    }
    fn stop(&mut self) -> Result<(), Error> {
        self.stop.store(true, Ordering::Release);
        #[cfg(target_os = "macos")]
        if let Some(mut process) = self.process.take() {
            let _ = process.kill();
            let _ = process.wait();
        }
        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| "microphone capture worker failed")?;
        }
        Ok(())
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

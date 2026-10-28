//! Local, transient dictation helper. Only worker threads touch the process.
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde::Deserialize;

// bound the encoded helper line, including JSON escaping and envelope bytes.
// transcription separately caps backend messages and raw text at 1 MiB;
// those are different units. oversized helper lines deliberately fail closed.
const MAX_TEXT: usize = 256 * 1024;

#[derive(Deserialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(tag = "type", rename_all = "lowercase")]
enum Frame {
    Ready,
    Finishing,
    Preview {
        text: String,
    },
    Level {
        #[serde(deserialize_with = "level")]
        level: f32,
    },
    Final {
        text: String,
    },
    Error {
        error: String,
    },
}

fn level<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<f32, D::Error> {
    // internally tagged enums buffer numbers as maps with arbitrary_precision.
    // normalize that representation before decoding the bounded audio level.
    let number = serde_json::Number::deserialize(deserializer)?;
    serde_json::from_value(serde_json::Value::Number(number)).map_err(serde::de::Error::custom)
}

#[derive(Default)]
pub struct Updates {
    pub ready: bool,
    pub finishing: bool,
    pub preview: Option<String>,
    pub level: Option<f32>,
    pub terminal: Option<Result<String, String>>,
}

impl Updates {
    fn push(&mut self, frame: Frame) {
        if self.terminal.is_some() {
            return;
        }
        match frame {
            Frame::Ready => self.ready = true,
            Frame::Finishing => self.finishing = true,
            Frame::Preview { text } => self.preview = Some(text),
            Frame::Level { level } => {
                self.level = Some(if level.is_finite() {
                    level.clamp(0., 1.)
                } else {
                    0.
                });
            }
            Frame::Final { text } => self.terminal = Some(Ok(text)),
            Frame::Error { error } => self.terminal = Some(Err(error)),
        }
    }
}

/// What the supervising thread waits for: the view's commands and the
/// helper's phase changes. It never polls.
enum Signal {
    Finish,
    Cancel,
    Ready,
    Finishing,
    Ended,
}

/// Where the helper is, as the supervisor sees it. Each stage has a
/// backstop past the helper's own limit (10 s to start, 5 min of
/// recording, 15 s to finish), which reports an error of its own first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Starting,
    Recording,
    Finishing,
}

impl Stage {
    fn limit(self) -> Duration {
        Duration::from_secs(match self {
            Self::Starting => 12,
            Self::Recording => 302,
            Self::Finishing => 17,
        })
    }
}

/// One helper process. Its threads gather frames into `Updates` and wake
/// the view through the receiver `start` returns, at most one wake
/// pending, so a busy helper costs the view one update per frame it draws.
pub struct Helper {
    command: mpsc::Sender<Signal>,
    updates: Arc<Mutex<Updates>>,
}

/// Where the helper's threads deliver: the shared updates and the wake.
#[derive(Clone)]
struct Output {
    updates: Arc<Mutex<Updates>>,
    wake: async_channel::Sender<()>,
    cues: Arc<Mutex<crate::sound::Dictation>>,
}

impl Output {
    fn push(&self, frame: Frame) {
        let mut updates = self.updates.lock().unwrap();
        match &frame {
            Frame::Ready if !updates.ready && !updates.finishing && updates.terminal.is_none() => {
                self.cues.lock().unwrap().recording(true);
            }
            Frame::Finishing => self.stopped(),
            _ => {}
        }
        updates.push(frame);
        let _ = self.wake.try_send(());
    }

    fn stopped(&self) {
        self.cues.lock().unwrap().recording(false);
    }
}

impl Helper {
    pub fn start(cues: crate::sound::Dictation) -> (Self, async_channel::Receiver<()>) {
        let (command, receive) = mpsc::channel();
        let (wake, woken) = async_channel::bounded(1);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let output = Output {
            updates: updates.clone(),
            wake,
            cues: Arc::new(Mutex::new(cues)),
        };
        let signals = command.clone();
        std::thread::spawn(move || {
            let mut command = Command::new(executable());
            command.args(["dictate", "--stdio"]);
            if let Err(error) = run_command(&mut command, &signals, &receive, &output) {
                output.push(Frame::Error { error });
            }
        });
        (Self { command, updates }, woken)
    }

    /// A helper without a process, whose updates the caller writes.
    #[cfg(any(test, feature = "perf"))]
    pub(crate) fn fixture() -> (Self, Arc<Mutex<Updates>>) {
        let (command, _) = mpsc::channel();
        let updates = Arc::new(Mutex::new(Updates::default()));
        (
            Self {
                command,
                updates: updates.clone(),
            },
            updates,
        )
    }

    pub fn finish(&self) {
        let _ = self.command.send(Signal::Finish);
    }
    pub fn take(&self) -> Updates {
        let mut updates = self.updates.lock().unwrap();
        let result = std::mem::take(&mut *updates);
        updates.ready = result.ready;
        updates.finishing = result.finishing;
        updates.terminal.clone_from(&result.terminal);
        result
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.command.send(Signal::Cancel);
    }
}

fn executable() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("EV_BIN") {
        return path.into();
    }
    if let Ok(path) = std::env::current_exe()
        && let Some(parent) = path.parent()
    {
        let sibling = parent.join("ev");
        if sibling.is_file() {
            return sibling;
        }
    }
    "ev".into()
}

/// Reads the helper's frames until a terminal one, which end of output
/// also is, and tells the supervisor about phase changes.
fn read_frames(stdout: impl Read, output: &Output, signals: &mpsc::Sender<Signal>) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .by_ref()
            .take((MAX_TEXT + 1) as u64)
            .read_until(b'\n', &mut line);
        let frame = match read {
            Ok(0) => Frame::Error { error: "Dictation helper closed before a final result. Try again.".into() },
            Ok(_) if line.len() <= MAX_TEXT => match serde_json::from_slice(&line) {
                Ok(frame) => frame,
                Err(_) => Frame::Error { error: "Invalid dictation helper response. Update ev and try again.".into() },
            },
            _ => Frame::Error { error: "Dictation response exceeded its limit or could not be read. Try a shorter recording.".into() },
        };
        let signal = match frame {
            Frame::Ready => Some(Signal::Ready),
            Frame::Finishing => Some(Signal::Finishing),
            Frame::Final { .. } | Frame::Error { .. } => Some(Signal::Ended),
            Frame::Preview { .. } | Frame::Level { .. } => None,
        };
        output.push(frame);
        if let Some(signal) = signal {
            let ended = matches!(signal, Signal::Ended);
            let _ = signals.send(signal);
            if ended {
                return;
            }
        }
    }
}

fn run_command(
    command: &mut Command,
    signals: &mpsc::Sender<Signal>,
    receive: &mpsc::Receiver<Signal>,
    output: &Output,
) -> Result<(), String> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            "Could not start dictation. Install ev beside ev-view or set EV_BIN.".to_string()
        })?;
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take().unwrap();
    let reader = {
        let (output, signals) = (output.clone(), signals.clone());
        std::thread::spawn(move || read_frames(stdout, &output, &signals))
    };
    let result = supervise(&mut stdin, receive);
    drop(stdin);
    reap(&mut child);
    let _ = reader.join();
    // cancellation can drop the view before the helper has released capture.
    // report the cut only after reaping, including malformed/failed helpers.
    output.stopped();
    result
}

fn reap(child: &mut std::process::Child) {
    // native capture shutdown can drain for two seconds. let the helper
    // release its microphone child before the supervisor's hard backstop.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Sends the view's finish to the helper and waits until the helper ends,
/// the view cancels, or a phase outlives its backstop.
fn supervise(
    stdin: &mut Option<std::process::ChildStdin>,
    receive: &mpsc::Receiver<Signal>,
) -> Result<(), String> {
    let mut stage = Stage::Starting;
    let mut since = Instant::now();
    loop {
        let next = match receive.recv_timeout(stage.limit().saturating_sub(since.elapsed())) {
            Ok(Signal::Finish) if stage != Stage::Finishing => {
                if stdin
                    .as_mut()
                    .is_none_or(|input| input.write_all(b"finish\n").is_err())
                {
                    return Err("Could not finish dictation. Try again.".into());
                }
                Stage::Finishing
            }
            Ok(Signal::Ready) if stage == Stage::Starting => Stage::Recording,
            Ok(Signal::Finishing) => Stage::Finishing,
            Ok(Signal::Cancel | Signal::Ended) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Ok(());
            }
            Ok(_) => continue,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                return Err("Dictation timed out. Check microphone access and try again.".into());
            }
        };
        if next != stage {
            stage = next;
            since = Instant::now();
        }
    }
}

/// Whether the event being handled holds the left Option key alone of
/// the two. Only an event carries the device bits (left 0x20, right
/// 0x40): `NSEvent::modifierFlags_class()` drops them, so a check of it
/// never saw the left key and the shortcut never started.
#[cfg(target_os = "macos")]
pub fn left_option() -> bool {
    objc2::MainThreadMarker::new()
        .and_then(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).currentEvent())
        .is_some_and(|event| event.modifierFlags().bits() & 0x60 == 0x20)
}
#[cfg(not(target_os = "macos"))]
pub fn left_option() -> bool {
    false
}

/// Whether a key press starts dictation; `left` runs last, only for an
/// Option-Space press.
pub fn shortcut(
    key: &str,
    held: bool,
    modifiers: gpui::Modifiers,
    left: impl FnOnce() -> bool,
) -> bool {
    key == "space"
        && !held
        && modifiers.alt
        && !modifiers.control
        && !modifiers.platform
        && !modifiers.shift
        && !modifiers.function
        && left()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIRE_FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-voice/tests/fixtures/stdio.ndjson"
    ));

    #[test]
    fn shared_wire_fixtures_decode_all_helper_frames() {
        let text = "say \"hello\"\n世界";
        let expected = [
            Frame::Ready,
            Frame::Preview {
                text: String::new(),
            },
            Frame::Preview { text: text.into() },
            Frame::Level { level: 0. },
            Frame::Level { level: 0.5 },
            Frame::Finishing,
            Frame::Final { text: text.into() },
            Frame::Final {
                text: String::new(),
            },
            Frame::Error {
                error: "Microphone unavailable. Try again.".into(),
            },
        ];
        assert_eq!(WIRE_FIXTURE.lines().count(), expected.len());
        for (line, frame) in WIRE_FIXTURE.lines().zip(expected) {
            assert_eq!(serde_json::from_str::<Frame>(line).unwrap(), frame);
        }
    }

    #[test]
    fn audio_levels_accept_numbers_and_reject_other_payloads() {
        for (value, level) in [("0", 0.), ("0.5", 0.5), ("1e-3", 0.001)] {
            let frame: Frame =
                serde_json::from_str(&format!(r#"{{"type":"level","level":{value}}}"#)).unwrap();
            assert_eq!(frame, Frame::Level { level });
        }
        for value in [r#""0.5""#, "null", "true", "{}"] {
            assert!(
                serde_json::from_str::<Frame>(&format!(r#"{{"type":"level","level":{value}}}"#))
                    .is_err()
            );
        }
    }

    pub(super) fn output() -> (Output, async_channel::Receiver<()>) {
        let (wake, woken) = async_channel::bounded(1);
        let updates = Arc::new(Mutex::new(Updates::default()));
        (
            Output {
                updates,
                wake,
                // a unit struct off macOS, where cues are silent.
                #[allow(clippy::default_constructed_unit_structs)]
                cues: Arc::new(Mutex::new(crate::sound::Dictation::default())),
            },
            woken,
        )
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn cues_follow_confirmed_capture_not_requests_or_duplicate_frames(
        cx: &mut gpui::TestAppContext,
    ) {
        let (mut output, _) = output();
        let take = cx.update(|cx| {
            let take = crate::sound::test_sink(cx);
            output.cues = Arc::new(Mutex::new(crate::sound::Dictation::new(cx)));
            take
        });
        assert_eq!(take(), None, "starting a helper is not recording");
        output.push(Frame::Preview {
            text: "early".into(),
        });
        assert_eq!(take(), None);
        output.push(Frame::Ready);
        assert_eq!(take(), Some(crate::sound::Cue::DictationStart));
        output.push(Frame::Ready);
        assert_eq!(take(), None);
        output.push(Frame::Finishing);
        assert_eq!(take(), Some(crate::sound::Cue::DictationStop));
        output.push(Frame::Finishing);
        output.push(Frame::Ready);
        output.stopped();
        assert_eq!(take(), None, "one pair per capture, with no late restart");
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn canceled_and_failed_processes_sound_the_cut_after_reaping(cx: &mut gpui::TestAppContext) {
        for cancel in [false, true] {
            let (mut output, _) = output();
            let take = cx.update(|cx| {
                let take = crate::sound::test_sink(cx);
                output.cues = Arc::new(Mutex::new(crate::sound::Dictation::new(cx)));
                take
            });
            let (signals, receive) = mpsc::channel();
            let worker_signals = signals.clone();
            let worker_output = output.clone();
            let worker = std::thread::spawn(move || {
                let mut command = Command::new("/bin/sh");
                command.args([
                    "-c",
                    "printf '%s\\n' '{\"type\":\"ready\"}'; IFS= read -r action; exit 3",
                ]);
                run_command(&mut command, &worker_signals, &receive, &worker_output)
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !output.updates.lock().unwrap().ready {
                assert!(Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(take(), Some(crate::sound::Cue::DictationStart));
            signals
                .send(if cancel {
                    Signal::Cancel
                } else {
                    Signal::Finish
                })
                .unwrap();
            worker.join().unwrap().unwrap();
            assert_eq!(take(), Some(crate::sound::Cue::DictationStop));
            output.stopped();
            assert_eq!(take(), None);
        }
    }

    #[test]
    fn shared_wire_finishing_precedes_final_and_terminal_wins() {
        let (output, woken) = output();
        let (signals, received) = mpsc::channel();
        read_frames(WIRE_FIXTURE.as_bytes(), &output, &signals);
        assert_eq!(woken.len(), 1, "one wake stays pending however many frames");
        let phases: Vec<_> = received.try_iter().collect();
        assert!(matches!(
            phases[..],
            [Signal::Ready, Signal::Finishing, Signal::Ended]
        ));
        let updates = output.updates.lock().unwrap();
        assert!(updates.ready);
        assert!(updates.finishing);
        assert_eq!(updates.preview.as_deref(), Some("say \"hello\"\n世界"));
        assert_eq!(updates.level, Some(0.5));
        assert_eq!(updates.terminal, Some(Ok("say \"hello\"\n世界".into())));
    }

    #[test]
    fn frames_coalesce_and_terminal_wins() {
        let mut updates = Updates::default();
        updates.push(Frame::Ready);
        for i in 0..1000 {
            updates.push(Frame::Preview {
                text: i.to_string(),
            });
        }
        updates.push(Frame::Level { level: f32::NAN });
        updates.push(Frame::Final {
            text: "final".into(),
        });
        updates.push(Frame::Preview {
            text: "late".into(),
        });
        assert!(updates.ready);
        assert_eq!(updates.preview.as_deref(), Some("999"));
        assert_eq!(updates.level, Some(0.));
        assert_eq!(updates.terminal, Some(Ok("final".into())));
    }
    #[test]
    fn recording_watchdog_allows_five_minutes() {
        assert!(Stage::Recording.limit() > Duration::from_secs(300));
    }

    #[test]
    fn shortcut_rejects_repeat_right_option_and_extra_modifiers() {
        let alt = gpui::Modifiers {
            alt: true,
            ..Default::default()
        };
        assert!(shortcut("space", false, alt, || true));
        assert!(!shortcut("space", true, alt, || true));
        assert!(!shortcut("space", false, alt, || false));
        assert!(!shortcut("x", false, alt, || panic!(
            "checked a key that is not space"
        )));
        for modifiers in [
            gpui::Modifiers { shift: true, ..alt },
            gpui::Modifiers {
                control: true,
                ..alt
            },
            gpui::Modifiers {
                platform: true,
                ..alt
            },
            gpui::Modifiers {
                function: true,
                ..alt
            },
        ] {
            assert!(!shortcut("space", false, modifiers, || true));
        }
    }
}

#[cfg(test)]
mod process_tests {
    use super::*;

    fn spawn(
        script: &'static str,
    ) -> (
        mpsc::Sender<Signal>,
        Output,
        std::thread::JoinHandle<Result<(), String>>,
    ) {
        let (signals, receive) = mpsc::channel();
        let (output, _) = super::tests::output();
        let (worker_signals, worker_output) = (signals.clone(), output.clone());
        let worker = std::thread::spawn(move || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            run_command(&mut command, &worker_signals, &receive, &worker_output)
        });
        (signals, output, worker)
    }

    #[test]
    fn protocol_rejects_oversized_malformed_and_unconfirmed_close() {
        for input in [b"{broken}\n".to_vec(), vec![b'x'; MAX_TEXT + 1], Vec::new()] {
            let (output, _) = super::tests::output();
            let (signals, _received) = mpsc::channel();
            read_frames(std::io::Cursor::new(input), &output, &signals);
            assert!(
                output
                    .updates
                    .lock()
                    .unwrap()
                    .terminal
                    .as_ref()
                    .unwrap()
                    .is_err()
            );
        }
    }

    #[test]
    fn actual_helper_process_streams_and_finalizes_only_after_finish() {
        let (signals, output, worker) = spawn(
            "printf '%s\\n' '{\"type\":\"ready\"}' '{\"type\":\"preview\",\"text\":\"世界\"}'; IFS= read -r action; test \"$action\" = finish || exit 1; printf '%s\\n' '{\"type\":\"final\",\"text\":\"hello world\"}'",
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !output.updates.lock().unwrap().ready {
            assert!(Instant::now() < deadline, "fixture did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(output.updates.lock().unwrap().terminal.is_none());
        signals.send(Signal::Finish).unwrap();
        worker.join().unwrap().unwrap();
        let updates = output.updates.lock().unwrap();
        assert_eq!(updates.preview.as_deref(), Some("世界"));
        assert_eq!(updates.terminal, Some(Ok("hello world".into())));
    }

    #[test]
    fn a_helper_that_exits_early_ends_the_supervisor_at_once() {
        let started = Instant::now();
        let (_signals, output, worker) = spawn("exit 3");
        worker.join().unwrap().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            output
                .updates
                .lock()
                .unwrap()
                .terminal
                .as_ref()
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn cancellation_allows_native_capture_cleanup_before_reaping() {
        let (signals, output, worker) = spawn(
            "printf '%s\\n' '{\"type\":\"ready\"}'; IFS= read -r action; sleep 0.2; printf '%s\\n' '{\"type\":\"error\",\"error\":\"capture released\"}'",
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while !output.updates.lock().unwrap().ready {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        signals.send(Signal::Cancel).unwrap();
        worker.join().unwrap().unwrap();
        assert_eq!(
            output.updates.lock().unwrap().terminal,
            Some(Err("capture released".into()))
        );
    }

    #[test]
    fn cancellation_before_ready_reaps_a_blocked_process() {
        let (signals, output, worker) = spawn("IFS= read -r action; exit 0");
        signals.send(Signal::Cancel).unwrap();
        worker.join().unwrap().unwrap();
        assert!(!output.updates.lock().unwrap().ready);
    }

    #[test]
    fn process_launch_error_is_actionable_and_does_not_include_os_details() {
        let (signals, receive) = mpsc::channel();
        let (output, _) = super::tests::output();
        let error = run_command(
            &mut Command::new("/nonexistent/ev-dictation-fixture"),
            &signals,
            &receive,
            &output,
        )
        .unwrap_err();
        assert!(error.contains("Install ev"));
        assert!(!error.contains("/nonexistent"));
    }
}

//! Local, transient dictation helper. Only worker threads touch the process.
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde::Deserialize;

// bound the encoded helper line, including JSON escaping and envelope bytes.
// Go transcription separately caps backend messages and raw text at 1 MiB;
// those are different units. oversized helper lines deliberately fail closed.
const MAX_TEXT: usize = 256 * 1024;

#[derive(Deserialize)]
#[cfg_attr(test, derive(Debug, PartialEq))]
#[serde(tag = "type", rename_all = "lowercase")]
enum Frame {
    Ready,
    Finishing,
    Preview { text: String },
    Level { level: f32 },
    Final { text: String },
    Error { error: String },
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

pub struct Helper {
    command: mpsc::Sender<bool>,
    updates: Arc<Mutex<Updates>>,
}

impl Helper {
    pub fn start() -> Self {
        let (command, receive) = mpsc::channel();
        let updates = Arc::new(Mutex::new(Updates::default()));
        let output = updates.clone();
        std::thread::spawn(move || {
            if let Err(error) = run(&receive, &output) {
                output.lock().unwrap().push(Frame::Error { error });
            }
        });
        Self { command, updates }
    }

    #[cfg(test)]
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
        let _ = self.command.send(true);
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
        let _ = self.command.send(false);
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

fn read_frames(stdout: impl Read, updates: &Mutex<Updates>) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut line = Vec::new();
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
        let terminal = matches!(frame, Frame::Final { .. } | Frame::Error { .. });
        updates.lock().unwrap().push(frame);
        if terminal {
            return;
        }
    }
}

fn run(receive: &mpsc::Receiver<bool>, updates: &Arc<Mutex<Updates>>) -> Result<(), String> {
    let mut command = Command::new(executable());
    command.args(["dictate", "--stdio"]);
    run_command(&mut command, receive, updates)
}

fn run_command(
    command: &mut Command,
    receive: &mpsc::Receiver<bool>,
    updates: &Arc<Mutex<Updates>>,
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
    let output = updates.clone();
    let reader = std::thread::spawn(move || read_frames(stdout, &output));
    let result = supervise(&mut child, &mut stdin, receive, updates);
    drop(stdin);
    reap(&mut child);
    let _ = reader.join();
    result
}

fn reap(child: &mut std::process::Child) {
    // give EOF cancellation a short grace period before the hard backstop.
    for _ in 0..10 {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn supervise(
    child: &mut std::process::Child,
    stdin: &mut Option<std::process::ChildStdin>,
    receive: &mpsc::Receiver<bool>,
    updates: &Mutex<Updates>,
) -> Result<(), String> {
    let started = Instant::now();
    let mut finishing = None;
    let mut recording = None;
    loop {
        match receive.recv_timeout(Duration::from_millis(10)) {
            Ok(true) if finishing.is_none() => {
                if stdin
                    .as_mut()
                    .is_none_or(|input| input.write_all(b"finish\n").is_err())
                {
                    return Err("Could not finish dictation. Try again.".into());
                }
                finishing = Some(Instant::now());
            }
            Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            _ => {}
        }
        {
            let output = updates.lock().unwrap();
            if output.ready {
                recording.get_or_insert_with(Instant::now);
            }
            if output.finishing {
                finishing.get_or_insert_with(Instant::now);
            }
            if output.terminal.is_some() {
                return Ok(());
            }
        }
        if child
            .try_wait()
            .map_err(|_| "Could not monitor dictation helper.".to_string())?
            .is_some()
        {
            return Ok(());
        }
        let timed_out = finishing.map_or_else(
            || {
                recording.map_or_else(
                    || started.elapsed() > Duration::from_secs(10),
                    |time: Instant| time.elapsed() > Duration::from_secs(76),
                )
            },
            |time| time.elapsed() > Duration::from_secs(15),
        );
        if timed_out {
            return Err("Dictation timed out. Check microphone access and try again.".into());
        }
    }
}

#[cfg(target_os = "macos")]
pub fn left_option() -> bool {
    objc2_app_kit::NSEvent::modifierFlags_class().bits() & 0x60 == 0x20
}
#[cfg(not(target_os = "macos"))]
pub fn left_option() -> bool {
    false
}

pub fn shortcut(key: &str, held: bool, modifiers: gpui::Modifiers, left: bool) -> bool {
    key == "space"
        && !held
        && left
        && modifiers.alt
        && !modifiers.control
        && !modifiers.platform
        && !modifiers.shift
        && !modifiers.function
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIRE_FIXTURE: &str = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../internal/dictate/testdata/stdio.ndjson"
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
    fn shared_wire_finishing_precedes_final_and_terminal_wins() {
        let updates = Mutex::new(Updates::default());
        read_frames(WIRE_FIXTURE.as_bytes(), &updates);
        let updates = updates.lock().unwrap();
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
    fn shortcut_rejects_repeat_right_option_and_extra_modifiers() {
        let alt = gpui::Modifiers {
            alt: true,
            ..Default::default()
        };
        assert!(shortcut("space", false, alt, true));
        assert!(!shortcut("space", true, alt, true));
        assert!(!shortcut("space", false, alt, false));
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
            assert!(!shortcut("space", false, modifiers, true));
        }
    }
}

#[cfg(test)]
mod process_tests {
    use super::*;

    #[test]
    fn protocol_rejects_oversized_malformed_and_unconfirmed_close() {
        for input in [b"{broken}\n".to_vec(), vec![b'x'; MAX_TEXT + 1], Vec::new()] {
            let updates = Mutex::new(Updates::default());
            read_frames(std::io::Cursor::new(input), &updates);
            assert!(updates.lock().unwrap().terminal.as_ref().unwrap().is_err());
        }
    }

    #[test]
    fn actual_helper_process_streams_and_finalizes_only_after_finish() {
        let (send, receive) = mpsc::channel();
        let updates = Arc::new(Mutex::new(Updates::default()));
        let output = updates.clone();
        let worker = std::thread::spawn(move || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "printf '%s\\n' '{\"type\":\"ready\"}' '{\"type\":\"preview\",\"text\":\"世界\"}'; IFS= read -r action; test \"$action\" = finish || exit 1; printf '%s\\n' '{\"type\":\"final\",\"text\":\"hello world\"}'"]);
            run_command(&mut command, &receive, &output)
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !updates.lock().unwrap().ready {
            assert!(Instant::now() < deadline, "fixture did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(updates.lock().unwrap().terminal.is_none());
        send.send(true).unwrap();
        worker.join().unwrap().unwrap();
        let output = updates.lock().unwrap();
        assert_eq!(output.preview.as_deref(), Some("世界"));
        assert_eq!(output.terminal, Some(Ok("hello world".into())));
    }

    #[test]
    fn cancellation_before_ready_reaps_a_blocked_process() {
        let (send, receive) = mpsc::channel();
        let updates = Arc::new(Mutex::new(Updates::default()));
        let output = updates.clone();
        let worker = std::thread::spawn(move || {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "IFS= read -r action; exit 0"]);
            run_command(&mut command, &receive, &output)
        });
        send.send(false).unwrap();
        worker.join().unwrap().unwrap();
        assert!(!updates.lock().unwrap().ready);
    }

    #[test]
    fn process_launch_error_is_actionable_and_does_not_include_os_details() {
        let (_, receive) = mpsc::channel();
        let updates = Arc::new(Mutex::new(Updates::default()));
        let error = run_command(
            &mut Command::new("/nonexistent/ev-dictation-fixture"),
            &receive,
            &updates,
        )
        .unwrap_err();
        assert!(error.contains("Install ev"));
        assert!(!error.contains("/nonexistent"));
    }
}

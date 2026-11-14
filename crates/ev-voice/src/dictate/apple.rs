//! The on-device Apple speech engine: the permission and model checks that
//! run before capture opens, and the loop that feeds captured audio to one
//! recognition. The Speech framework sits behind [`Speech`], so tests drive
//! each decision here without it.
use super::{Command, Controls};
use crate::{Error, transcription::Audio};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, mpsc, oneshot};

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod native;

const DENIED: &str = "speech recognition access denied; allow ev in System Settings > Privacy & Security > Speech Recognition";
const RESTRICTED: &str = "speech recognition is restricted on this Mac; check System Settings > Screen Time or ask the Mac's administrator";
/// macOS asks for speech permission only on behalf of an app bundle whose
/// Info.plist explains why; without one the request crashes the process.
const UNBUNDLED: &str = "speech recognition needs permission, and macOS asks for it only from an app bundle; dictate from the ev app, or allow the app that started ev in System Settings > Privacy & Security > Speech Recognition";
#[cfg(any(test, not(target_os = "macos")))]
const NOT_MACOS: &str =
    "the apple dictation engine runs only on macOS; choose codex for the dictation role";
const EARLY: &str = "speech recognition ended before release; try again";
/// How long the final result may take after the audio ends, inside the
/// dictation's own 15 second finishing limit.
const DRAIN: Duration = Duration::from_secs(10);

/// Speech recognition permission, as the framework reports it.
// only the macOS framework and tests report one; elsewhere `Unsupported`
// fails before any answer exists.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Authorization {
    NotDetermined,
    Denied,
    Restricted,
    Authorized,
}

/// The framework operations the engine needs: native on macOS, a refusal
/// elsewhere, fakes in tests.
pub(super) trait Speech: Send + Sync {
    /// Reads the permission without asking. Fails where there is no engine.
    fn authorization(&self) -> Result<Authorization, Error>;
    /// Whether this process may ask for permission at all.
    fn can_ask(&self) -> bool;
    /// Asks once. The answer arrives from a framework queue.
    fn ask(&self) -> oneshot::Receiver<Authorization>;
    /// Fails unless `locale` (the system's when `None`) is recognized on the
    /// device, in that language, right now.
    fn check(&self, locale: Option<&str>) -> Result<(), Error>;
    /// Starts one on-device recognition that reports into `inbox`. Checks
    /// the locale again: the model can go away between dictations.
    fn start(&self, locale: Option<&str>, inbox: Arc<Inbox>)
    -> Result<Box<dyn Recognition>, Error>;
}

/// One running recognition. Dropping it cancels the native task.
pub(super) trait Recognition {
    fn append(&mut self, pcm: &[u8]) -> Result<(), Error>;
    /// No more audio follows; the recognizer delivers its final result.
    fn end(&mut self);
}

/// The `apple` engine: speech recognition on this Mac, which sends nothing
/// off the machine and needs no credentials.
#[derive(Clone)]
pub struct Apple {
    speech: Arc<dyn Speech>,
    locale: Option<String>,
    policy: Policy,
}
/// The frontend's dictation role check: fails when the role is disabled,
/// changed, or logged out since the dictation began.
type Policy = Arc<dyn Fn() -> Result<(), Error> + Send + Sync>;
impl Apple {
    /// Transcribes in the system's language. `policy` is checked again once
    /// permission is settled, before capture opens: macOS may ask for a long
    /// time, and the role can change meanwhile.
    pub fn system(policy: impl Fn() -> Result<(), Error> + Send + Sync + 'static) -> Self {
        Self {
            speech: platform(),
            locale: None,
            policy: Arc::new(policy),
        }
    }
    /// Transcribes in `locale`, such as `en-US`, for checks that need a
    /// known language.
    #[cfg(all(test, target_os = "macos"))]
    fn with_locale(locale: &str) -> Self {
        Self {
            locale: Some(locale.into()),
            ..Self::system(|| Ok(()))
        }
    }
    #[cfg(test)]
    fn with_speech(speech: Arc<dyn Speech>) -> Self {
        Self::with_policy(speech, Arc::new(|| Ok(())))
    }
    #[cfg(test)]
    fn with_policy(speech: Arc<dyn Speech>, policy: Policy) -> Self {
        Self {
            speech,
            locale: None,
            policy,
        }
    }

    /// Checks permission, the on-device model, and then the role again,
    /// before any audio starts. Asks for permission when macOS has no answer
    /// yet and this process can ask. Returns false when the dictation is
    /// released or cancelled while macOS asks.
    pub(super) async fn prepare(&self, controls: &Controls) -> Result<bool, Error> {
        match self.speech.authorization()? {
            Authorization::Authorized => {}
            Authorization::Denied => return Err(DENIED.into()),
            Authorization::Restricted => return Err(RESTRICTED.into()),
            Authorization::NotDetermined => {
                if !self.speech.can_ask() {
                    return Err(UNBUNDLED.into());
                }
                let answer = self.speech.ask();
                tokio::pin!(answer);
                let status = loop {
                    match controls.try_recv() {
                        Ok(Command::Cancel | Command::Finish) => return Ok(false),
                        Ok(Command::Error(error)) => return Err(error.into()),
                        Err(()) => {}
                    }
                    tokio::select! {
                        status = &mut answer => break status.map_err(|_| "speech recognition permission request failed; try again")?,
                        () = controls.state.changed.notified() => {}
                    }
                };
                match status {
                    Authorization::Authorized => {}
                    Authorization::Restricted => return Err(RESTRICTED.into()),
                    Authorization::Denied | Authorization::NotDetermined => {
                        return Err(DENIED.into());
                    }
                }
            }
        }
        self.speech.check(self.locale.as_deref())?;
        (self.policy)()?;
        Ok(true)
    }

    pub(super) async fn transcribe(
        self,
        audio: mpsc::Receiver<Audio>,
        preview: impl FnMut(String),
    ) -> Result<String, Error> {
        let inbox = Arc::new(Inbox::default());
        let mut recognition = self.speech.start(self.locale.as_deref(), inbox.clone())?;
        // dropping this future drops the recognition, which cancels it.
        drive(audio, recognition.as_mut(), &inbox, preview, DRAIN).await
    }
}

#[cfg(target_os = "macos")]
fn platform() -> Arc<dyn Speech> {
    Arc::new(native::Native)
}
#[cfg(not(target_os = "macos"))]
fn platform() -> Arc<dyn Speech> {
    Arc::new(Unsupported)
}
#[cfg(not(target_os = "macos"))]
struct Unsupported;
#[cfg(not(target_os = "macos"))]
impl Speech for Unsupported {
    fn authorization(&self) -> Result<Authorization, Error> {
        Err(NOT_MACOS.into())
    }
    fn can_ask(&self) -> bool {
        false
    }
    fn ask(&self) -> oneshot::Receiver<Authorization> {
        oneshot::channel().1
    }
    fn check(&self, _: Option<&str>) -> Result<(), Error> {
        Err(NOT_MACOS.into())
    }
    fn start(&self, _: Option<&str>, _: Arc<Inbox>) -> Result<Box<dyn Recognition>, Error> {
        Err(NOT_MACOS.into())
    }
}

/// How a recognition ended, as its result handler reported it.
// only the macOS framework and tests deliver results.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug, PartialEq)]
pub(super) enum Outcome {
    Final(String),
    Failed {
        message: String,
        /// the recognizer heard no speech, which is an empty dictation.
        no_speech: bool,
    },
}

/// What one recognition's result handler delivered, owned by Rust. The
/// handler runs on the recognizer's queue and only copies text in here.
#[derive(Default)]
pub(super) struct Inbox {
    state: Mutex<Delivered>,
    changed: Notify,
}
#[derive(Default)]
struct Delivered {
    closed: bool,
    partial: Option<String>,
    outcome: Option<Outcome>,
}
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl Inbox {
    /// Ignored once closed, so a callback that arrives after cancel changes
    /// nothing. Each recognition has its own inbox, so a late callback can
    /// never reach a later dictation. The first outcome wins.
    pub(super) fn deliver(&self, partial: Option<String>, outcome: Option<Outcome>) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if state.closed || state.outcome.is_some() {
            return;
        }
        if partial.is_some() {
            state.partial = partial;
        }
        state.outcome = outcome;
        drop(state);
        self.changed.notify_one();
    }
    pub(super) fn close(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
        }
    }
    fn take(&self) -> (Option<String>, Option<Outcome>) {
        let Ok(mut state) = self.state.lock() else {
            return (None, None);
        };
        (state.partial.take(), state.outcome.take())
    }
}

/// Feeds every frame to the recognition and returns its final text once the
/// audio has ended. A recognition that finishes while audio still flows is
/// refused, not restarted. After the audio ends, an error or a missing final
/// result falls back to the last partial text.
async fn drive(
    mut audio: mpsc::Receiver<Audio>,
    recognition: &mut dyn Recognition,
    inbox: &Inbox,
    mut preview: impl FnMut(String),
    drain: Duration,
) -> Result<String, Error> {
    let mut last = String::new();
    let mut deadline = None;
    loop {
        let (partial, outcome) = inbox.take();
        if let Some(text) = partial {
            last.clone_from(&text);
            preview(text);
        }
        let ended = deadline.is_some();
        match outcome {
            Some(Outcome::Final(text)) if ended => return Ok(text),
            Some(Outcome::Final(_)) => return Err(EARLY.into()),
            Some(Outcome::Failed { no_speech, .. }) if ended && (no_speech || !last.is_empty()) => {
                return Ok(last);
            }
            Some(Outcome::Failed { message, .. }) => return Err(message.into()),
            None => {}
        }
        tokio::select! {
            frame = audio.recv(), if !ended => {
                if let Some(frame) = frame {
                    recognition.append(&frame.pcm)?;
                } else {
                    recognition.end();
                    deadline = Some(tokio::time::Instant::now() + drain);
                }
            }
            () = inbox.changed.notified() => {}
            () = async { tokio::time::sleep_until(deadline.expect("drain deadline")).await }, if ended => {
                return Ok(last);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        audio::{self, FRAME_BYTES},
        dictate::{Config, Control, Engine, attempt_paced, channel, run},
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A Speech framework that answers as told and records what it was asked.
    #[derive(Default)]
    struct Fake {
        status: Option<Authorization>,
        can_ask: bool,
        /// held so the test decides when, and whether, macOS answers.
        answer: Mutex<Option<oneshot::Sender<Authorization>>>,
        asked: AtomicUsize,
        check: Option<&'static str>,
        checked: AtomicUsize,
        /// the final text the recognition delivers when the audio ends.
        text: &'static str,
        frames: Arc<AtomicUsize>,
        cancelled: Arc<AtomicBool>,
        /// a control command sent once this many frames have arrived.
        command: Option<(usize, Command, Control)>,
    }
    impl Speech for Fake {
        fn authorization(&self) -> Result<Authorization, Error> {
            self.status.ok_or_else(|| NOT_MACOS.into())
        }
        fn can_ask(&self) -> bool {
            self.can_ask
        }
        fn ask(&self) -> oneshot::Receiver<Authorization> {
            self.asked.fetch_add(1, Ordering::AcqRel);
            let (tx, rx) = oneshot::channel();
            *self.answer.lock().unwrap() = Some(tx);
            rx
        }
        fn check(&self, _: Option<&str>) -> Result<(), Error> {
            self.checked.fetch_add(1, Ordering::AcqRel);
            self.check.map_or(Ok(()), |error| Err(error.into()))
        }
        fn start(
            &self,
            locale: Option<&str>,
            inbox: Arc<Inbox>,
        ) -> Result<Box<dyn Recognition>, Error> {
            self.check(locale)?;
            Ok(Box::new(Running {
                inbox,
                text: self.text,
                frames: self.frames.clone(),
                cancelled: self.cancelled.clone(),
                command: self.command.clone(),
            }))
        }
    }
    struct Running {
        inbox: Arc<Inbox>,
        text: &'static str,
        frames: Arc<AtomicUsize>,
        cancelled: Arc<AtomicBool>,
        command: Option<(usize, Command, Control)>,
    }
    impl Recognition for Running {
        fn append(&mut self, _: &[u8]) -> Result<(), Error> {
            let frames = self.frames.fetch_add(1, Ordering::AcqRel) + 1;
            self.inbox.deliver(Some(format!("frame {frames}")), None);
            if let Some((at, command, control)) = &self.command
                && frames == *at
            {
                control.send(*command);
            }
            Ok(())
        }
        fn end(&mut self) {
            self.inbox
                .deliver(None, Some(Outcome::Final(self.text.into())));
        }
    }
    impl Drop for Running {
        fn drop(&mut self) {
            self.inbox.close();
            self.cancelled.store(true, Ordering::Release);
        }
    }

    fn authorized(text: &'static str) -> Fake {
        Fake {
            status: Some(Authorization::Authorized),
            text,
            ..Fake::default()
        }
    }
    fn wav(root: &std::path::Path, frames: usize) -> std::path::PathBuf {
        let path = root.join("input.wav");
        let pcm = 1000_i16.to_le_bytes().repeat(frames * FRAME_BYTES / 2);
        let mut wav = audio::wav_header(u32::try_from(pcm.len()).unwrap()).to_vec();
        wav.extend_from_slice(&pcm);
        std::fs::write(&path, wav).unwrap();
        path
    }
    fn config(input: std::path::PathBuf, fake: &Arc<Fake>) -> Config {
        Config {
            input: Some(input),
            engine: Engine::Apple(Apple::with_speech(fake.clone())),
        }
    }
    fn events(bytes: &[u8]) -> Vec<serde_json::Value> {
        String::from_utf8(bytes.to_vec())
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|event: &serde_json::Value| event["type"] != "level")
            .collect()
    }
    async fn prepared(fake: Fake) -> (Result<bool, Error>, Arc<Fake>) {
        let fake = Arc::new(fake);
        let result = Apple::with_speech(fake.clone()).prepare(&channel().1).await;
        (result, fake)
    }

    #[tokio::test]
    async fn denied_and_restricted_permission_fail_without_asking_or_loading_a_model() {
        for (status, error) in [
            (Authorization::Denied, DENIED),
            (Authorization::Restricted, RESTRICTED),
        ] {
            let (result, fake) = prepared(Fake {
                status: Some(status),
                can_ask: true,
                ..Fake::default()
            })
            .await;
            assert_eq!(result.unwrap_err().to_string(), error);
            assert_eq!(fake.asked.load(Ordering::Acquire), 0);
            assert_eq!(fake.checked.load(Ordering::Acquire), 0);
        }
        assert!(DENIED.contains("System Settings > Privacy & Security > Speech Recognition"));
    }

    #[tokio::test]
    async fn undetermined_permission_without_a_bundle_is_refused_without_asking() {
        let (result, fake) = prepared(Fake {
            status: Some(Authorization::NotDetermined),
            ..Fake::default()
        })
        .await;
        assert_eq!(result.unwrap_err().to_string(), UNBUNDLED);
        assert_eq!(fake.asked.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn undetermined_permission_asks_once_and_follows_the_answer() {
        for (answer, expected) in [
            (Authorization::Authorized, None),
            (Authorization::Denied, Some(DENIED)),
            (Authorization::Restricted, Some(RESTRICTED)),
        ] {
            let fake = Arc::new(Fake {
                status: Some(Authorization::NotDetermined),
                can_ask: true,
                ..Fake::default()
            });
            let apple = Apple::with_speech(fake.clone());
            let controls = channel().1;
            let pending = apple.prepare(&controls);
            tokio::pin!(pending);
            // macOS has not answered yet: the check waits.
            assert!(
                tokio::time::timeout(Duration::from_millis(20), &mut pending)
                    .await
                    .is_err()
            );
            let tx = fake.answer.lock().unwrap().take().unwrap();
            tx.send(answer).unwrap();
            let result = pending.await;
            match expected {
                None => assert!(result.unwrap()),
                Some(error) => assert_eq!(result.unwrap_err().to_string(), error),
            }
            assert_eq!(fake.asked.load(Ordering::Acquire), 1);
            assert_eq!(
                fake.checked.load(Ordering::Acquire),
                usize::from(expected.is_none())
            );
        }
    }

    #[tokio::test]
    async fn release_or_cancel_while_macos_asks_ends_the_dictation_quietly() {
        for command in [Command::Cancel, Command::Finish] {
            let fake = Arc::new(Fake {
                status: Some(Authorization::NotDetermined),
                can_ask: true,
                ..Fake::default()
            });
            let apple = Apple::with_speech(fake.clone());
            let (control, controls) = channel();
            let pending = apple.prepare(&controls);
            tokio::pin!(pending);
            assert!(
                tokio::time::timeout(Duration::from_millis(20), &mut pending)
                    .await
                    .is_err()
            );
            control.send(command);
            let result = tokio::time::timeout(Duration::from_millis(500), pending)
                .await
                .unwrap();
            assert!(!result.unwrap());
            assert_eq!(fake.checked.load(Ordering::Acquire), 0);
            // a late answer reaches a dropped receiver and changes nothing.
            let tx = fake.answer.lock().unwrap().take().unwrap();
            assert!(tx.send(Authorization::Authorized).is_err());
        }
    }

    #[tokio::test]
    async fn a_role_disabled_while_macos_asks_stops_before_capture() {
        let root = crate::private_tempdir().unwrap();
        let fake = Arc::new(Fake {
            status: Some(Authorization::NotDetermined),
            can_ask: true,
            ..authorized("unused")
        });
        let disabled = Arc::new(AtomicBool::new(false));
        let role = disabled.clone();
        let policy: Policy = Arc::new(move || {
            if role.load(Ordering::Acquire) {
                Err("dictation provider role is disabled".into())
            } else {
                Ok(())
            }
        });
        let config = Config {
            input: Some(wav(root.path(), 3)),
            engine: Engine::Apple(Apple::with_policy(fake.clone(), policy)),
        };
        let mut out = Vec::new();
        let result = {
            let pending = attempt_paced(config, channel().1, &mut out, Duration::ZERO);
            tokio::pin!(pending);
            // macOS is asking: nothing has started yet.
            assert!(
                tokio::time::timeout(Duration::from_millis(20), &mut pending)
                    .await
                    .is_err()
            );
            disabled.store(true, Ordering::Release);
            let tx = fake.answer.lock().unwrap().take().unwrap();
            tx.send(Authorization::Authorized).unwrap();
            tokio::time::timeout(Duration::from_secs(2), pending)
                .await
                .unwrap()
        };
        assert!(result.unwrap_err().to_string().contains("disabled"));
        assert_eq!(out, [] as [u8; 0], "no ready event: capture never opened");
        assert_eq!(fake.frames.load(Ordering::Acquire), 0);
        assert!(!fake.cancelled.load(Ordering::Acquire), "never started");
    }

    #[tokio::test]
    async fn a_missing_on_device_model_fails_before_wav_input_starts() {
        let root = crate::private_tempdir().unwrap();
        let fake = Arc::new(Fake {
            check: Some("fixture: no on-device model; see System Settings"),
            ..authorized("unused")
        });
        let mut out = Vec::new();
        let error = attempt_paced(
            config(wav(root.path(), 3), &fake),
            channel().1,
            &mut out,
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("no on-device model"));
        assert!(out.is_empty(), "no ready event: capture never started");
        assert_eq!(fake.frames.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn permission_is_checked_before_wav_input_starts() {
        let root = crate::private_tempdir().unwrap();
        let fake = Arc::new(Fake {
            status: Some(Authorization::Denied),
            ..Fake::default()
        });
        let mut out = Vec::new();
        let error = attempt_paced(
            config(wav(root.path(), 3), &fake),
            channel().1,
            &mut out,
            Duration::ZERO,
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), DENIED);
        assert_eq!(out, [] as [u8; 0]);
    }

    #[tokio::test]
    async fn without_an_engine_the_platform_refuses_before_audio() {
        let (result, _) = prepared(Fake::default()).await;
        assert_eq!(result.unwrap_err().to_string(), NOT_MACOS);
    }

    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn apple_is_a_configuration_error_off_macos() {
        let error = Apple::system(|| Ok(()))
            .prepare(&channel().1)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), NOT_MACOS);
    }

    #[test]
    fn the_engine_types_its_final_text_after_release() {
        let root = crate::private_tempdir().unwrap();
        let (control, controls) = channel();
        let fake = Arc::new(Fake {
            command: Some((3, Command::Finish, control)),
            ..authorized("hello from the device")
        });
        let mut out = Vec::new();
        run(config(wav(root.path(), 3), &fake), controls, &mut out).unwrap();
        let events = events(&out);
        assert_eq!(events[0]["type"], "ready");
        assert!(events.iter().any(|e| e["type"] == "preview"));
        assert_eq!(
            events.last().unwrap(),
            &serde_json::json!({"type": "final", "text": "hello from the device"})
        );
        assert!(fake.cancelled.load(Ordering::Acquire), "task released");
    }

    #[test]
    fn cancel_drops_the_recognition_and_suppresses_the_final_text() {
        let root = crate::private_tempdir().unwrap();
        let (control, controls) = channel();
        let fake = Arc::new(Fake {
            command: Some((2, Command::Cancel, control)),
            ..authorized("unused")
        });
        let mut out = Vec::new();
        run(config(wav(root.path(), 3), &fake), controls, &mut out).unwrap();
        let events = events(&out);
        assert!(
            events
                .iter()
                .all(|e| e["type"] != "final" && e["type"] != "error"),
            "{events:?}"
        );
        assert!(fake.cancelled.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn the_apple_engine_receives_at_most_five_minutes_of_frames() {
        let root = crate::private_tempdir().unwrap();
        let (control, controls) = channel();
        let fake = Arc::new(Fake {
            command: Some((15_000, Command::Finish, control)),
            ..authorized("capped")
        });
        let text = tokio::time::timeout(
            Duration::from_secs(10),
            attempt_paced(
                config(wav(root.path(), 1), &fake),
                controls,
                &mut Vec::new(),
                Duration::ZERO,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(text.as_deref(), Some("capped"));
        assert_eq!(fake.frames.load(Ordering::Acquire), 15_000);
    }

    /// A recognition that only records what the loop asked of it.
    #[derive(Default)]
    struct Probe {
        frames: usize,
        ended: bool,
    }
    impl Recognition for Probe {
        fn append(&mut self, _: &[u8]) -> Result<(), Error> {
            self.frames += 1;
            Ok(())
        }
        fn end(&mut self) {
            self.ended = true;
        }
    }
    /// A recognition that fails once the audio ends.
    struct Fails(Arc<Inbox>, bool);
    impl Recognition for Fails {
        fn append(&mut self, _: &[u8]) -> Result<(), Error> {
            Ok(())
        }
        fn end(&mut self) {
            self.0.deliver(
                None,
                Some(Outcome::Failed {
                    message: "fixture failure".into(),
                    no_speech: self.1,
                }),
            );
        }
    }
    fn frame() -> Audio {
        Audio {
            pcm: vec![0; FRAME_BYTES],
            sample_rate: audio::SAMPLE_RATE,
        }
    }

    #[tokio::test]
    async fn a_final_result_before_release_is_refused_not_restarted() {
        let (tx, rx) = mpsc::channel(4);
        tx.send(frame()).await.unwrap();
        let inbox = Inbox::default();
        inbox.deliver(None, Some(Outcome::Final("early".into())));
        let mut probe = Probe::default();
        let error = drive(rx, &mut probe, &inbox, |_| {}, DRAIN)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), EARLY);
        assert_eq!(probe.frames, 0, "no audio is fed after an early end");
        assert!(!probe.ended);
        drop(tx);
    }

    #[tokio::test]
    async fn after_release_errors_and_silence_fall_back_to_the_last_partial() {
        let cases = [
            (Some("hello"), false, Ok("hello")),
            (None, true, Ok("")),
            (None, false, Err("fixture failure")),
        ];
        for (partial, no_speech, expected) in cases {
            let (tx, rx) = mpsc::channel(4);
            tx.send(frame()).await.unwrap();
            drop(tx);
            let inbox = Arc::new(Inbox::default());
            if let Some(text) = partial {
                inbox.deliver(Some(text.into()), None);
            }
            let mut previews = Vec::new();
            let result = drive(
                rx,
                &mut Fails(inbox.clone(), no_speech),
                &inbox,
                |text| previews.push(text),
                DRAIN,
            )
            .await;
            match expected {
                Ok(text) => assert_eq!(result.unwrap(), text),
                Err(error) => assert_eq!(result.unwrap_err().to_string(), error),
            }
            assert_eq!(previews.len(), usize::from(partial.is_some()));
        }
    }

    #[tokio::test]
    async fn a_missing_final_result_returns_the_last_partial_after_the_drain() {
        let (tx, rx) = mpsc::channel(4);
        drop(tx);
        let inbox = Inbox::default();
        inbox.deliver(Some("partial".into()), None);
        let mut probe = Probe::default();
        let text = drive(rx, &mut probe, &inbox, |_| {}, Duration::from_millis(10))
            .await
            .unwrap();
        assert_eq!(text, "partial");
        assert!(probe.ended);
    }

    #[test]
    fn late_callbacks_after_cancel_or_a_new_attempt_change_nothing() {
        let first = Inbox::default();
        first.deliver(Some("one".into()), None);
        first.close();
        first.deliver(Some("late".into()), Some(Outcome::Final("late".into())));
        assert_eq!(first.take(), (Some("one".into()), None));
        let second = Inbox::default();
        first.deliver(None, Some(Outcome::Final("stale".into())));
        assert_eq!(second.take(), (None, None));
        // the first outcome wins over a later one.
        second.deliver(None, Some(Outcome::Final("a".into())));
        second.deliver(None, Some(Outcome::Final("b".into())));
        assert_eq!(second.take(), (None, Some(Outcome::Final("a".into()))));
    }

    /// Speaks a sentence with `say`, converts it with `afconvert`, and
    /// transcribes it on the device. Needs speech recognition permission for
    /// the process that runs the test and the en-US on-device model; it
    /// never asks for permission from a bare test binary.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "needs speech recognition permission and the en-US on-device model"]
    fn apple_engine_transcribes_a_wav_file_on_the_device() {
        let root = crate::private_tempdir().unwrap();
        let spoken = root.path().join("spoken.aiff");
        let input = root.path().join("spoken.wav");
        let say = std::process::Command::new("/usr/bin/say")
            .args(["-v", "Samantha", "-o"])
            .arg(&spoken)
            .arg("the quick brown fox jumps over the lazy dog")
            .status()
            .unwrap();
        assert!(say.success());
        let convert = std::process::Command::new("/usr/bin/afconvert")
            .args(["-f", "WAVE", "-d", "LEI16@24000", "-c", "1"])
            .arg(&spoken)
            .arg(&input)
            .status()
            .unwrap();
        assert!(convert.success());
        let bytes = std::fs::read(&input).unwrap();
        let frames = audio::parse_wav(&bytes).unwrap().len() / FRAME_BYTES;
        let (control, controls) = channel();
        // release one second after the speech ends, as a person would.
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20 * frames as u64 + 1000));
            control.send(Command::Finish);
        });
        let mut out = Vec::new();
        let config = Config {
            input: Some(input),
            engine: Engine::Apple(Apple::with_locale("en-US")),
        };
        run(config, controls, &mut out).unwrap();
        release.join().unwrap();
        let events = events(&out);
        println!("apple engine events: {events:?}");
        let last = events.last().unwrap();
        assert_eq!(last["type"], "final", "{last}");
        let text = last["text"].as_str().unwrap().to_lowercase();
        assert!(text.contains("fox") && text.contains("dog"), "{text}");
    }
}

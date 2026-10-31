//! Local transient dictation; policy, capture, and network stay off the UI.
use std::sync::{Arc, Mutex};

use serde::Deserialize;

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

/// Owns one in-process attempt. Drop signals cancellation without waiting.
pub struct Helper {
    session: Option<ev_voice::dictate::Session>,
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
        let (wake, woken) = async_channel::bounded(1);
        let updates = Arc::new(Mutex::new(Updates::default()));
        let output = Output {
            updates: updates.clone(),
            wake,
            cues: Arc::new(Mutex::new(cues)),
        };
        let sink = output.clone();
        let session = match ev_voice::dictate::Session::start(configure, move |update| {
            use ev_voice::dictate::Update;
            let frame = match update {
                Update::Ready => Frame::Ready,
                Update::Finishing => Frame::Finishing,
                Update::Preview(text) => Frame::Preview { text },
                Update::Level(level) => {
                    // the meter clamps this unit-interval value; f32 precision is sufficient.
                    #[allow(clippy::cast_possible_truncation)]
                    let level = level as f32;
                    Frame::Level { level }
                }
                Update::Final(text) => Frame::Final { text },
                Update::Error(error) => Frame::Error { error },
                Update::Stopped => {
                    sink.stopped();
                    return;
                }
            };
            sink.push(frame);
        }) {
            Ok(session) => Some(session),
            Err(error) => {
                output.push(Frame::Error {
                    error: error.to_string(),
                });
                None
            }
        };
        (Self { session, updates }, woken)
    }

    /// A helper without a process, whose updates the caller writes.
    #[cfg(any(test, feature = "perf"))]
    pub(crate) fn fixture() -> (Self, Arc<Mutex<Updates>>) {
        let updates = Arc::new(Mutex::new(Updates::default()));
        (
            Self {
                session: None,
                updates: updates.clone(),
            },
            updates,
        )
    }

    pub fn finish(&self) {
        if let Some(session) = &self.session {
            session.finish();
        }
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

struct Auth(ev_provider::dictation::Subscription);
impl ev_voice::realtime::TokenSource for Auth {
    fn credentials(&self, force: bool) -> Result<ev_voice::realtime::Credentials, ev_voice::Error> {
        self.credentials_cancellable(force, &std::sync::atomic::AtomicBool::new(false))
    }
    fn credentials_cancellable(
        &self,
        force: bool,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<ev_voice::realtime::Credentials, ev_voice::Error> {
        let credentials = self.0.credentials(force, cancel)?;
        Ok(ev_voice::realtime::Credentials {
            token: credentials.token,
            account_id: credentials.account,
        })
    }
}
fn configure() -> Result<ev_voice::dictate::Config, ev_voice::Error> {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or("Cannot locate home directory")?;
    let path = |key: &str, default| -> Result<std::path::PathBuf, std::io::Error> {
        std::path::absolute(
            std::env::var_os(key)
                .filter(|value| !value.is_empty())
                .map_or(default, Into::into),
        )
    };
    configure_at(
        path("EV_HOME", home.join(".ev"))?,
        path("CODEX_HOME", home.join(".codex"))?,
        std::env::vars().collect(),
    )
}
fn configure_at(
    home: std::path::PathBuf,
    codex: std::path::PathBuf,
    environment: std::collections::BTreeMap<String, String>,
) -> Result<ev_voice::dictate::Config, ev_voice::Error> {
    let policy = ev_provider::dictation::Subscription::new(home, codex, environment)?;
    Ok(ev_voice::dictate::Config {
        input: None,
        endpoint: None,
        auth: Arc::new(Auth(policy)),
    })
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
    use std::collections::BTreeMap;

    #[test]
    fn viewer_dictation_policy_is_checked_without_opening_credentials_or_capture() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let codex = root.path().join("absent-codex");
        let store =
            ev_provider::config::Store::new(home.clone(), codex.clone(), BTreeMap::default());
        let (mut config, revision) = store.config().unwrap();
        config.defaults.dictation.enabled = false;
        store.save(&revision, config).unwrap();
        assert!(
            configure_at(home, codex.clone(), BTreeMap::default())
                .err()
                .unwrap()
                .to_string()
                .contains("disabled")
        );
        assert!(!codex.exists());
    }

    #[test]
    fn viewer_dictation_has_no_process_launch_path() {
        assert!(!include_str!("dictation.rs").contains(concat!("Command", "::new")));
    }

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

    // its one caller is a macOS test
    #[cfg(target_os = "macos")]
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

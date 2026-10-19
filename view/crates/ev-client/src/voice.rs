//! Voice: the one spoken conversation a server attaches to a session.
//! The server that owns the microphone, the local one, owns the voice,
//! even when the session lives on another machine (API 5).

use std::io::BufRead;
use std::ops::ControlFlow;
use std::time::Duration;

use ev_protocol::Time;
use serde::{Deserialize, Serialize};

use crate::{Client, Error, ended, optional};

const FIRST_DELAY: Duration = Duration::from_millis(500);
const MAX_DELAY: Duration = Duration::from_secs(10);

// voice statuses.
pub const VOICE_OFF: &str = "off";
pub const VOICE_CONNECTING: &str = "connecting";
pub const VOICE_LIVE: &str = "live";
pub const VOICE_MUTED: &str = "muted";
pub const VOICE_ERROR: &str = "error";

// request statuses.
pub const REQUEST_SENT: &str = "sent";
pub const REQUEST_ACCEPTED: &str = "accepted";
pub const REQUEST_RUNNING: &str = "running";
pub const REQUEST_DONE: &str = "done";
pub const REQUEST_FAILED: &str = "failed";

/// Where the voice stands: `off`, `connecting`, `live`, `muted`, or
/// `error` with why, and the session it is attached to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VoiceState {
    pub status: String,
    pub machine: String,
    pub session: String,
    pub since: Option<Time>,
    pub voice: String,
    pub error: String,
}

impl VoiceState {
    /// Whether a voice is attached: connecting, live, or muted.
    pub fn attached(&self) -> bool {
        matches!(
            self.status.as_str(),
            VOICE_CONNECTING | VOICE_LIVE | VOICE_MUTED
        )
    }

    /// Whether the voice is attached to, or failed on, this session.
    pub fn on(&self, machine: &str, session: &str) -> bool {
        self.session == session && self.machine == machine
    }
}

/// What a client asks of the voice. Starting while a voice is live moves
/// it to the new session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum VoiceAction {
    Start { machine: String, session: String },
    Stop,
    Mute,
    Unmute,
}

/// A line the person or the voice speaks. Partial lines share an id and
/// replace each other; the final one ends it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VoiceLine {
    pub id: String,
    pub role: String,
    pub text: String,
    #[serde(rename = "final")]
    pub done: bool,
}

/// Work the voice handed to the session: the delegation, the input it
/// became, what was asked, and how far it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VoiceRequest {
    pub id: String,
    pub input: String,
    pub text: String,
    pub status: String,
    pub revision: u64,
}

/// One frame of `GET /v1/voice/events`.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceFrame {
    State(VoiceState),
    /// How loud the microphone and the speaker are, from 0 to 1.
    Level {
        mic: f32,
        out: f32,
    },
    Line(VoiceLine),
    Request(VoiceRequest),
}

/// What following the voice reports.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceSignal {
    /// The connection dropped; the follow reconnects after a delay.
    Lost(String),
    Frame(VoiceFrame),
}

#[derive(Deserialize)]
struct Frame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    state: Option<VoiceState>,
    #[serde(default)]
    mic: f32,
    #[serde(default)]
    out: f32,
    #[serde(flatten)]
    rest: serde_json::Value,
}

fn decode<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(|err| Error::Decode(err.to_string()))
}

/// Decodes one line of the stream; `None` for a keep-alive or a frame of
/// a kind this client does not know.
fn frame(line: &str) -> Result<Option<VoiceFrame>, Error> {
    let f: Frame = serde_json::from_str(line).map_err(|err| Error::Decode(err.to_string()))?;
    Ok(match f.kind.as_str() {
        "state" => f.state.map(VoiceFrame::State),
        "level" => Some(VoiceFrame::Level {
            mic: f.mic.clamp(0., 1.),
            out: f.out.clamp(0., 1.),
        }),
        "transcript" => Some(VoiceFrame::Line(decode(f.rest)?)),
        "request" => Some(VoiceFrame::Request(decode(f.rest)?)),
        _ => None,
    })
}

impl Client {
    /// Where the voice stands, or `None` from a server without voice.
    pub fn voice(&self) -> Result<Option<VoiceState>, Error> {
        optional(self.get_json("/v1/voice"))
    }

    /// Starts, stops, mutes, or unmutes the voice, and answers where it
    /// stands then.
    pub fn voice_action(&self, action: &VoiceAction) -> Result<VoiceState, Error> {
        self.send("/v1/voice", action)
    }

    /// Appends a voice event to a session's log, as the server that runs
    /// the voice does for a session on another machine.
    pub fn append_voice(&self, session: &str, voice: &ev_protocol::Voice) -> Result<(), Error> {
        self.post(&format!("/v1/sessions/{session}/voice"), voice)
    }

    /// Delivers the voice's frames, the state first on each connection,
    /// reconnecting when the connection drops, until the handler breaks
    /// or the server refuses, as one without voice does with 404.
    pub fn follow_voice(
        &self,
        mut handle: impl FnMut(VoiceSignal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let mut delay = FIRST_DELAY;
        loop {
            let lost = match self.voice_once(&mut delay, &mut handle) {
                Ok(()) => return Ok(()),
                Err(err @ Error::Refused { .. }) => return Err(err),
                Err(err) => err.to_string(),
            };
            if handle(VoiceSignal::Lost(lost)).is_break() {
                return Ok(());
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(MAX_DELAY);
        }
    }

    fn voice_once(
        &self,
        delay: &mut Duration,
        handle: &mut impl FnMut(VoiceSignal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let body = self.stream("/v1/voice/events")?;
        *delay = FIRST_DELAY;
        for line in body.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let Some(frame) = frame(&line)? else { continue };
            if handle(VoiceSignal::Frame(frame)).is_break() {
                return Ok(());
            }
        }
        Err(ended("voice stream"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_frames() {
        let state = frame(r#"{"type":"state","state":{"status":"live","machine":"xps","session":"s1","since":"2026-10-19T10:00:00Z","voice":"maple","error":""}}"#)
            .unwrap();
        let Some(VoiceFrame::State(state)) = state else {
            panic!("{state:?}")
        };
        assert!(state.attached() && state.on("xps", "s1") && !state.on("air", "s1"));
        assert_eq!(
            frame(r#"{"type":"level","mic":0.25,"out":1.5}"#).unwrap(),
            Some(VoiceFrame::Level { mic: 0.25, out: 1. })
        );
        assert_eq!(
            frame(
                r#"{"type":"transcript","id":"u1","role":"user","text":"run the","final":false}"#
            )
            .unwrap(),
            Some(VoiceFrame::Line(VoiceLine {
                id: "u1".into(),
                role: "user".into(),
                text: "run the".into(),
                done: false,
            }))
        );
        let request = frame(r#"{"type":"request","id":"d1","input":"i1","text":"Run the tests","status":"running","revision":2}"#).unwrap();
        assert!(
            matches!(request, Some(VoiceFrame::Request(r)) if r.input == "i1" && r.status == REQUEST_RUNNING && r.revision == 2)
        );
        assert_eq!(frame(r#"{"type":"ping"}"#).unwrap(), None);
        assert_eq!(frame(r#"{"type":"later","x":1}"#).unwrap(), None);
        assert!(frame("nope").is_err());
        let off: VoiceState = serde_json::from_str(r#"{"status":"off"}"#).unwrap();
        assert!(!off.attached());
    }

    #[test]
    fn actions_name_what_they_do() {
        let start = VoiceAction::Start {
            machine: "xps".into(),
            session: "s1".into(),
        };
        assert_eq!(
            serde_json::to_string(&start).unwrap(),
            r#"{"action":"start","machine":"xps","session":"s1"}"#
        );
        assert_eq!(
            serde_json::to_string(&VoiceAction::Unmute).unwrap(),
            r#"{"action":"unmute"}"#
        );
    }
}

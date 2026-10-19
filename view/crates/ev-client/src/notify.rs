//! Notifications: what a server brings to the user's attention, the
//! actions that answer each, and Jev's verdicts on finished turns.

use std::collections::BTreeMap;
use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::time::Duration;

use ev_protocol::Time;
use serde::{Deserialize, Serialize};

use crate::{Client, Error, HEAD_TIMEOUT, encode, http, is_404, refusal};

const FIRST_DELAY: Duration = Duration::from_millis(500);
const MAX_DELAY: Duration = Duration::from_secs(10);
/// How long a stream may stay quiet before the connection counts as
/// lost; the server pings every 15 s.
const SILENCE: Duration = Duration::from_secs(45);

/// One notification, in the slot of a session or machine that it fills.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Notification {
    pub id: String,
    pub kind: String,
    /// `important`, `normal`, or `quiet`.
    pub level: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub target: Target,
    #[serde(default)]
    pub actions: Vec<Action>,
    /// The state it shows; a new one raises it again.
    #[serde(default)]
    pub state: String,
    pub created: Time,
    pub updated: Time,
    #[serde(default)]
    pub read: bool,
    /// How an action answered it, such as `Approved`.
    #[serde(default)]
    pub done: String,
    #[serde(default)]
    pub jev: Option<Verdict>,
    #[serde(default)]
    pub version: u64,
}

impl Notification {
    pub fn important(&self) -> bool {
        self.level == "important"
    }

    pub fn quiet(&self) -> bool {
        self.level == "quiet"
    }
}

/// What a notification is about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Target {
    pub session: String,
    pub machine: String,
    pub cwd: String,
    pub repo: String,
}

/// One way to answer a notification. `effect` is `open`, `approve`,
/// `deny`, `answer`, `steer`, `retry`, or `dismiss`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct Action {
    pub id: String,
    pub label: String,
    pub effect: String,
    pub primary: bool,
    pub approval: String,
    pub question: String,
    pub option: usize,
    pub text: String,
}

/// What Jev decided about one finished turn.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Verdict {
    pub turn: String,
    pub ended: Option<Time>,
    /// `verified`, `not_done`, or `uncertain`; in a listing also
    /// `checking` or `unavailable`.
    pub verdict: String,
    pub reason: String,
    /// `finish`, `continue`, `awaiting-user`, or `blocked`.
    pub choice: String,
    pub confidence: f64,
    pub probabilities: BTreeMap<String, f64>,
    pub gap: String,
    pub gap_confidence: f64,
    pub evidence: Option<VerdictEvidence>,
    pub model: String,
    pub usage: Option<VerdictUsage>,
    pub time: Option<Time>,
}

/// What an audit read of the transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VerdictEvidence {
    pub objective: String,
    pub updates: u32,
    pub messages: u32,
    pub tool_results: u32,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct VerdictUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// What following a server's notifications reports.
#[derive(Debug, Clone, PartialEq)]
pub enum NotifySignal {
    /// The connection dropped; the follow reconnects after a delay.
    Lost(String),
    /// Every notification, as a connection starts.
    Snapshot(Vec<Notification>),
    /// One notification added or changed.
    Upsert(Box<Notification>),
    /// One notification left its slot.
    Remove(String),
}

#[derive(Deserialize)]
struct Frame {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    notifications: Vec<Notification>,
    #[serde(default)]
    notification: Option<Notification>,
    #[serde(default)]
    id: String,
}

impl Client {
    /// Delivers the notifications of the server: a snapshot on each
    /// connection, then each change, reconnecting when the connection
    /// drops, until the handler breaks or the server refuses, as one
    /// without notifications does with 404.
    pub fn follow_notifications(
        &self,
        mut handle: impl FnMut(NotifySignal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let mut delay = FIRST_DELAY;
        loop {
            let lost = match self.notifications_once(&mut delay, &mut handle) {
                Ok(()) => return Ok(()),
                Err(err @ Error::Refused { .. }) => return Err(err),
                Err(err) => err.to_string(),
            };
            if handle(NotifySignal::Lost(lost)).is_break() {
                return Ok(());
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(MAX_DELAY);
        }
    }

    fn notifications_once(
        &self,
        delay: &mut Duration,
        handle: &mut impl FnMut(NotifySignal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let path = "/v1/notifications/events";
        let response = http::get(self.endpoint(), path, self.id(), HEAD_TIMEOUT, SILENCE)?;
        if response.status != 200 {
            let mut body = Vec::new();
            response.body.take(64 << 10).read_to_end(&mut body)?;
            return Err(refusal(response.status, &body));
        }
        *delay = FIRST_DELAY;
        for line in response.body.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let frame: Frame =
                serde_json::from_str(&line).map_err(|err| Error::Decode(err.to_string()))?;
            let signal = match frame.kind.as_str() {
                "snapshot" => NotifySignal::Snapshot(frame.notifications),
                "upsert" => match frame.notification {
                    Some(n) => NotifySignal::Upsert(Box::new(n)),
                    None => continue,
                },
                "remove" => NotifySignal::Remove(frame.id),
                _ => continue,
            };
            if handle(signal).is_break() {
                return Ok(());
            }
        }
        Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the notification stream ended",
        )))
    }

    /// Marks notifications read: those of `ids`, or all when `all`.
    pub fn read_notifications(&self, ids: &[String], all: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "<[String]>::is_empty")]
            ids: &'a [String],
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            all: bool,
        }
        self.post("/v1/notifications/read", &encode(&Body { ids, all })?)
    }

    /// Removes a notification; its state does not raise it again.
    pub fn dismiss(&self, id: &str) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
        }
        self.post("/v1/notifications/dismiss", &encode(&Body { id })?)
    }

    /// Runs one action of a notification on its session, taking control
    /// first when `claim`.
    pub fn act(&self, id: &str, action: &str, claim: bool) -> Result<(), Error> {
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            action: &'a str,
            #[serde(skip_serializing_if = "std::ops::Not::not")]
            claim: bool,
        }
        self.post(
            "/v1/notifications/act",
            &encode(&Body { id, action, claim })?,
        )
    }

    /// Jev's verdicts on a session's turns, oldest first; none from a
    /// server without them.
    pub fn verdicts(&self, session: &str) -> Result<Vec<Verdict>, Error> {
        #[derive(Deserialize)]
        struct Verdicts {
            #[serde(default)]
            verdicts: Vec<Verdict>,
        }
        match self.get_json::<Verdicts>(&format!("/v1/sessions/{session}/verdicts")) {
            Ok(v) => Ok(v.verdicts),
            Err(err) if is_404(&err) && err.code() != Some("not_found") => Ok(Vec::new()),
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_notification_and_its_verdict() {
        let n: Notification = serde_json::from_value(serde_json::json!({
            "id": "session/a", "kind": "jev", "level": "important",
            "title": "Jev: not done", "detail": "Add the parser: checks did not run",
            "target": {"session": "a", "cwd": "/w"},
            "actions": [{"id": "continue", "label": "Continue", "effect": "steer",
                         "primary": true, "text": "go on"}],
            "state": "jev:t1",
            "created": "2026-10-19T09:00:00Z", "updated": "2026-10-19T09:01:00Z",
            "jev": {"turn": "t1", "verdict": "not_done", "confidence": 0.97,
                    "probabilities": {"finish": 0.02, "continue": 0.97},
                    "evidence": {"objective": "Add the parser", "messages": 4, "tool_results": 2}},
            "version": 7,
        }))
        .unwrap();
        assert!(n.important() && !n.read);
        assert_eq!(n.actions[0].effect, "steer");
        let v = n.jev.unwrap();
        assert_eq!(v.evidence.unwrap().tool_results, 2);
        assert!((v.probabilities["continue"] - 0.97).abs() < 1e-9);
    }
}

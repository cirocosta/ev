//! Notifications: what a server brings to the user's attention, the
//! actions that answer each, and Jev's verdicts on finished turns.

use std::ops::ControlFlow;

use ev_protocol::Time;
use serde::{Deserialize, Serialize};

use crate::raw_follow::{network_error, timeout_error};
use crate::{Client, Error, HEAD_TIMEOUT, SILENCE, Transport, ended, refusal, split_lines};

/// The most one line of the stream may hold: a snapshot of every
/// notification is one line.
const MAX_LINE: usize = 16 << 20;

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
    /// Full pending question context, absent on older servers.
    #[serde(default)]
    pub question: Option<ev_protocol::Question>,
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

pub use ev_protocol::Verdict;

/// An action to run on one state of a notification. `key` is the
/// client's own id for this attempt; a retry sends the same one.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Act {
    #[serde(skip)]
    pub id: String,
    pub state: String,
    pub action: String,
    pub key: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub claim: bool,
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

/// The body of `POST /v1/notifications/read`.
#[derive(Serialize)]
struct ReadBody<'a> {
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    ids: &'a [String],
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    all: bool,
}

/// Where an action of a notification goes.
fn act_path(act: &Act) -> String {
    format!("/v1/notifications/{}/act", crate::escape(&act.id))
}

/// Decodes one line of the stream; `None` for a frame of a kind this
/// client does not know.
fn signal(line: &str) -> Result<Option<NotifySignal>, Error> {
    let frame: Frame = serde_json::from_str(line).map_err(|err| Error::Decode(err.to_string()))?;
    Ok(match frame.kind.as_str() {
        "snapshot" => Some(NotifySignal::Snapshot(frame.notifications)),
        "upsert" => frame
            .notification
            .map(|n| NotifySignal::Upsert(Box::new(n))),
        "remove" => Some(NotifySignal::Remove(frame.id)),
        _ => None,
    })
}

impl Client {
    /// Delivers the notifications of the server: a snapshot on each
    /// connection, then each change, reconnecting when the connection
    /// drops, until the handler breaks, `stop` is seen at a frame boundary,
    /// or the server refuses, as one without notifications does with 404.
    /// A healthy idle stream sees `stop` on its next keep-alive.
    pub fn follow_notifications_until(
        &self,
        stop: &std::sync::atomic::AtomicBool,
        handle: impl FnMut(NotifySignal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        self.follow_lines_until(
            ("/v1/notifications/events", "notification stream"),
            signal,
            NotifySignal::Lost,
            stop,
            handle,
        )
    }

    /// Marks notifications read: those of `ids`, or all when `all`.
    pub fn read_notifications(&self, ids: &[String], all: bool) -> Result<(), Error> {
        self.post("/v1/notifications/read", &ReadBody { ids, all })
    }

    /// Runs one action of a notification on its session, taking control
    /// first when `claim`. Sending the same `act` again, as after a lost
    /// answer, succeeds without running it twice.
    pub fn act(&self, act: &Act) -> Result<(), Error> {
        self.post(&act_path(act), act)
    }

    /// Jev's verdicts on a session's turns, oldest first; none from a
    /// server without them.
    pub fn verdicts(&self, session: &str) -> Result<Vec<Verdict>, Error> {
        #[derive(Deserialize)]
        struct Verdicts {
            #[serde(default)]
            verdicts: Vec<Verdict>,
        }
        let verdicts: Verdicts = self.get_json(&format!("/v1/sessions/{session}/verdicts"))?;
        Ok(verdicts.verdicts)
    }
}

impl Transport {
    /// Delivers the notifications of the server on one connection: a
    /// snapshot first, then each change, until `handle` breaks (it
    /// returns `Ok`) or the connection ends or fails (it returns the
    /// error). It does not reconnect: the caller does, and the next
    /// connection starts with a snapshot again, as
    /// [`Client::follow_notifications_until`] does across its
    /// reconnects. The head must come within the usual timeout and a
    /// line within the stream's silence limit (45 s; the server's
    /// keep-alives count). A server without notifications refuses with
    /// 404. Dropping the future closes the connection.
    pub async fn follow_notifications(
        &self,
        mut handle: impl FnMut(NotifySignal) -> ControlFlow<()> + Send,
    ) -> Result<(), Error> {
        let request = self.request(reqwest::Method::GET, "/v1/notifications/events");
        let mut response = tokio::time::timeout(HEAD_TIMEOUT, request.send())
            .await
            .map_err(|_| timeout_error())?
            .map_err(network_error)?;
        if response.status().as_u16() != 200 {
            let status = response.status().as_u16();
            let body = response.bytes().await.map_err(network_error)?;
            return Err(refusal(status, &body[..body.len().min(64 << 10)]));
        }
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let chunk = tokio::time::timeout(SILENCE, response.chunk())
                .await
                .map_err(|_| timeout_error())?
                .map_err(network_error)?;
            let Some(chunk) = chunk else {
                return Err(ended("notification stream"));
            };
            let flow = split_lines(&mut pending, &chunk, |line| {
                let line = String::from_utf8_lossy(line);
                if line.trim().is_empty() {
                    return ControlFlow::Continue(());
                }
                match signal(&line) {
                    Ok(Some(signal)) => handle(signal).map_break(Ok),
                    Ok(None) => ControlFlow::Continue(()),
                    Err(err) => ControlFlow::Break(Err(err)),
                }
            });
            if let ControlFlow::Break(done) = flow {
                return done;
            }
            if pending.len() > MAX_LINE {
                return Err(Error::Decode("notification line too large".into()));
            }
        }
    }

    /// Marks notifications read, once, as [`Client::read_notifications`]
    /// does: those of `ids`, or all when `all`.
    pub async fn read_notifications(&self, ids: &[String], all: bool) -> Result<(), Error> {
        self.send_unit(
            reqwest::Method::POST,
            "/v1/notifications/read",
            &ReadBody { ids, all },
        )
        .await
    }

    /// Runs one action of a notification, once, as [`Client::act`] does:
    /// the same route and body. Sending the same `act` again, as after
    /// a lost answer, succeeds without running it twice.
    pub async fn act(&self, act: &Act) -> Result<(), Error> {
        self.send_unit(reqwest::Method::POST, &act_path(act), act)
            .await
    }
}

#[cfg(test)]
mod follow_tests;

#[cfg(test)]
mod async_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_context_is_optional_and_preserves_recommendations() {
        let mut value = serde_json::json!({
            "id": "q", "kind": "question", "level": "important", "title": "Choose",
            "created": "2026-10-19T09:00:00Z", "updated": "2026-10-19T09:01:00Z"
        });
        let old: Notification = serde_json::from_value(value.clone()).unwrap();
        assert!(old.question.is_none());
        value["question"] = serde_json::json!({
            "id": "q", "call_id": "c", "questions": [{"question": "Choose",
            "hint": "Full context", "multiple": true,
            "options": [{"title": "One", "recommended": true}, {"title": "Two"}]}]
        });
        let new: Notification = serde_json::from_value(value).unwrap();
        let query = &new.question.as_ref().unwrap().questions[0];
        assert!(query.multiple);
        assert!(query.options[0].recommended);
        assert!(!query.options[1].recommended);
        assert_eq!(query.hint, "Full context");
    }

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

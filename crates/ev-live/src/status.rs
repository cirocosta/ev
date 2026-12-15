//! A session's state as one line: the tone of its dot, a word, and what
//! follows it (`Running`, `responding, 12s`). A pure function over the
//! facts a snapshot holds, ported from the old viewer's `attention.rs`
//! with its tests.
//!
//! Times are named in the zone of `now`, so the caller picks the zone
//! (the local one) and a test picks any.

use ev_client::{
    LABEL_BLOCKED, SESSION_APPROVAL, SESSION_CLOSED, SESSION_IDLE, SESSION_QUESTION,
    SESSION_RUNNING,
};
use ev_protocol::{TURN_INTERRUPTED, Time};

use crate::row::hints::tool_label;
use crate::session::{SessionSnap, Status as Connection};

/// How a session is, as its dot shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// A turn runs: a muted dot.
    Running,
    /// An approval waits: amber.
    Waiting,
    /// A question waits: blue.
    Question,
    /// Nothing runs: no dot.
    Idle,
    /// Nothing runs and the label says the work cannot go on: a red dot,
    /// muted words.
    Blocked,
    /// The last turn failed: red.
    Failed,
    /// Archived: faint.
    Closed,
}

/// A session's state as one line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub tone: Tone,
    pub word: &'static str,
    pub detail: String,
}

/// What [`status`] reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts<'a> {
    /// `running`, `approval`, `question`, `closed`, or `idle`.
    pub status: &'a str,
    /// What the running turn does, such as `responding`.
    pub activity: &'a str,
    pub started: Option<Time>,
    /// How the last turn ended: its time, status, and error.
    pub ended: Option<(Time, &'a str, &'a str)>,
    /// The waiting approval's call, or the waiting question.
    pub waiting: &'a str,
    /// What the label says is left, when it says the session is blocked.
    pub blocked: Option<&'a str>,
}

/// What a running session's activity says, with a remote tool named as
/// its calls read: `running mcp__S__T` reads `running T on S`.
fn activity(text: &str) -> std::borrow::Cow<'_, str> {
    match text
        .strip_prefix("running ")
        .filter(|name| name.starts_with("mcp_"))
    {
        Some(name) => format!("running {}", tool_label(name)).into(),
        None => text.into(),
    }
}

/// The state line of a session at `now`.
pub fn status(f: &Facts, now: Time) -> Status {
    let first = |text: &str| text.lines().next().unwrap_or_default().trim().to_string();
    let line = |tone, word, detail| Status { tone, word, detail };
    match f.status {
        SESSION_APPROVAL => {
            return line(Tone::Waiting, "Waiting for your approval", first(f.waiting));
        }
        SESSION_QUESTION => {
            return line(Tone::Question, "Waiting for your answer", first(f.waiting));
        }
        SESSION_CLOSED => return line(Tone::Closed, "Archived", String::new()),
        SESSION_RUNNING => {
            let what = if f.activity.is_empty() {
                "working".into()
            } else {
                activity(f.activity)
            };
            let detail = match f.started {
                Some(started) => format!("{what}, {}", elapsed(started, now)),
                None => what.to_string(),
            };
            return line(Tone::Running, "Running", detail);
        }
        _ => {}
    }
    if let Some((_, status, error)) = f.ended
        && ev_protocol::turn_failed(status)
    {
        return line(Tone::Failed, "Failed", first(error));
    }
    if let Some(reason) = f.blocked {
        let detail = match first(reason) {
            reason if reason.is_empty() => "blocked".to_string(),
            reason => format!("blocked: {reason}"),
        };
        return line(Tone::Blocked, "Idle", detail);
    }
    let detail = match f.ended {
        Some((time, TURN_INTERRUPTED, _)) => format!("stopped {}", since(time, now)),
        Some((time, _, _)) => format!("since {}", since(time, now)),
        None => "no turns yet".to_string(),
    };
    line(Tone::Idle, "Idle", detail)
}

/// A past time as a state line names it: `14:02` today, `Oct 18` before.
fn since(time: Time, now: Time) -> String {
    let zone = now.timezone();
    let time = time.with_timezone(&zone);
    if time.date_naive() == now.date_naive() {
        time.format("%H:%M").to_string()
    } else {
        time.format("%b %-d").to_string()
    }
}

/// How long a turn has run: `12s`, `4m`, `2h`.
fn elapsed(start: Time, now: Time) -> String {
    let seconds = (now - start).num_seconds().max(0);
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

impl SessionSnap {
    /// The state line of the session at `now`, as the old viewer's
    /// inspector shows it: from the log and the live status, which are
    /// fresher than a listing. Until the history has arrived it says
    /// `Connecting`; a lost connection says `Reconnecting`.
    pub fn state_line(&self, now: Time) -> Status {
        let line = |tone, word, detail: String| Status { tone, word, detail };
        match &self.status {
            Connection::Connecting | Connection::Replaying => {
                return line(Tone::Idle, "Connecting", String::new());
            }
            Connection::Lost(why) => return line(Tone::Blocked, "Reconnecting", why.to_string()),
            Connection::Missing => return line(Tone::Failed, "Stopped", String::new()),
            Connection::MissingReason(why) => {
                return line(Tone::Failed, "Stopped", why.to_string());
            }
            Connection::Live => {}
        }
        let facts = &*self.facts;
        let listing = if self.closed {
            SESSION_CLOSED
        } else if self.approval.is_some() {
            SESSION_APPROVAL
        } else if self.question.is_some() {
            SESSION_QUESTION
        } else if facts.can_stop {
            SESSION_RUNNING
        } else {
            SESSION_IDLE
        };
        let background = !self.running && facts.can_stop;
        status(
            &Facts {
                status: listing,
                activity: if background {
                    "background work"
                } else {
                    &self.activity
                },
                started: facts.started,
                ended: facts
                    .ended
                    .as_ref()
                    .map(|e| (e.time, &*e.status, &*e.error)),
                waiting: &facts.waiting,
                blocked: facts
                    .label
                    .as_ref()
                    .filter(|label| label.state == LABEL_BLOCKED)
                    .map(|label| label.next.as_str()),
            },
            now,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: u32) -> Time {
        chrono::DateTime::parse_from_rfc3339(&format!("2026-10-18T10:{minute:02}:00Z")).unwrap()
    }

    fn line(facts: &Facts) -> (Tone, &'static str, String) {
        let st = status(facts, at(10));
        (st.tone, st.word, st.detail)
    }

    fn idle() -> Facts<'static> {
        Facts {
            status: "idle",
            ..Facts::default()
        }
    }

    // ported from the old viewer's `a_state_line_agrees_with_its_dot`.
    #[test]
    fn a_state_line_agrees_with_its_dot() {
        let failed = Facts {
            ended: Some((at(9), ev_protocol::TURN_FAILED, "boom\nmore")),
            ..idle()
        };
        assert_eq!(line(&failed), (Tone::Failed, "Failed", "boom".into()));
        let done = Facts {
            ended: Some((at(5), "done", "")),
            ..idle()
        };
        let (tone, word, detail) = line(&done);
        assert_eq!((tone, word), (Tone::Idle, "Idle"));
        assert_eq!(detail, "since 10:05", "today: the time");
        let mut running = Facts {
            status: "running",
            started: Some(at(9)),
            ..Facts::default()
        };
        assert_eq!(
            line(&running),
            (Tone::Running, "Running", "working, 1m".into())
        );
        running.activity = "running mcp__fake__sleep";
        assert_eq!(
            line(&running),
            (Tone::Running, "Running", "running sleep on fake, 1m".into())
        );
        assert_eq!(line(&idle()), (Tone::Idle, "Idle", "no turns yet".into()));
        // a blocked label reads as idle with a red dot, not a red "Idle".
        let blocked = Facts {
            blocked: Some("Provide the details."),
            ..idle()
        };
        assert_eq!(
            line(&blocked),
            (
                Tone::Blocked,
                "Idle",
                "blocked: Provide the details.".into()
            )
        );
        let asking = Facts {
            status: "approval",
            waiting: "make test\nsecond line",
            ..Facts::default()
        };
        assert_eq!(
            line(&asking),
            (
                Tone::Waiting,
                "Waiting for your approval",
                "make test".into()
            )
        );
        let questioning = Facts {
            status: "question",
            waiting: "Which one?",
            ..Facts::default()
        };
        assert_eq!(
            line(&questioning),
            (
                Tone::Question,
                "Waiting for your answer",
                "Which one?".into()
            )
        );
    }

    #[test]
    fn a_generated_blocker_does_not_outlive_a_failed_turn() {
        let facts = Facts {
            ended: Some((at(5), ev_protocol::TURN_FAILED, "boom")),
            blocked: Some("later"),
            ..idle()
        };
        assert_eq!(line(&facts).1, "Failed");
        // the interrupted turn says when it stopped.
        let stopped = Facts {
            ended: Some((at(5), "interrupted", "")),
            ..idle()
        };
        assert_eq!(line(&stopped), (Tone::Idle, "Idle", "stopped 10:05".into()));
        let closed = Facts {
            status: "closed",
            ..Facts::default()
        };
        assert_eq!(line(&closed), (Tone::Closed, "Archived", String::new()));
        assert_eq!(
            line(&Facts {
                blocked: Some(""),
                ..idle()
            })
            .2,
            "blocked"
        );
    }

    #[test]
    fn earlier_days_name_the_date_in_the_zone_of_now() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-19T01:00:00+02:00").unwrap();
        let ended = chrono::DateTime::parse_from_rfc3339("2026-10-18T22:00:00Z").unwrap();
        // 22:00Z is 00:00 on the 19th at +02:00: the same day as now.
        let facts = Facts {
            ended: Some((ended, "done", "")),
            ..idle()
        };
        assert_eq!(status(&facts, now).detail, "since 00:00");
        let facts = Facts {
            ended: Some((ended - chrono::Duration::days(1), "done", "")),
            ..idle()
        };
        assert_eq!(status(&facts, now).detail, "since Oct 18");
    }

    #[test]
    fn a_turn_that_ran_long_counts_in_the_fewest_units() {
        let running = |minutes: i64| {
            let started = at(0) - chrono::Duration::minutes(minutes);
            let facts = Facts {
                status: "running",
                started: Some(started),
                ..Facts::default()
            };
            status(&facts, at(0)).detail
        };
        assert_eq!(running(0), "working, 0s");
        assert_eq!(running(4), "working, 4m");
        assert_eq!(running(125), "working, 2h");
        assert_eq!(running(3000), "working, 2d");
    }
}

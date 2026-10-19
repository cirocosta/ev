use std::io::BufRead;
use std::ops::ControlFlow;
use std::time::Duration;

use ev_protocol::{Event, TYPE_CLOSE, TYPE_PING};

use crate::{Client, Error, ended};

const FIRST_DELAY: Duration = Duration::from_millis(200);
const MAX_DELAY: Duration = Duration::from_secs(5);

/// What a follow reports to its handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    /// A connection came up; the replay of missed events follows.
    Connected,
    /// The connection dropped; the follow reconnects after a delay.
    Lost(String),
    /// The server no longer has the events after the last sequence; the
    /// handler must drop what it has, since the replay starts from zero.
    Reset,
    /// A persisted event or a live frame other than a keep-alive.
    Event(Box<Event>),
    /// A persisted event that could not be decoded, with why; the follow
    /// moves past it.
    Unreadable(u64, String),
}

enum End {
    /// The handler asked to stop, or the session closed.
    Stop,
    /// The cursor is past the end of the log.
    Reset,
}

impl Client {
    /// Delivers the events of a session after `after`, reconnecting with
    /// the last delivered sequence when the connection drops, until the
    /// handler breaks, the session closes, or the server refuses the
    /// stream. It never claims control.
    pub fn follow(
        &self,
        session: &str,
        mut after: u64,
        mut handle: impl FnMut(Signal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        if session.is_empty() || !session.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Error::Invalid(format!("invalid session id {session:?}")));
        }
        let mut delay = FIRST_DELAY;
        loop {
            let lost = match self.follow_once(session, &mut after, &mut delay, &mut handle) {
                Ok(End::Stop) => return Ok(()),
                Ok(End::Reset) => {
                    after = 0;
                    if handle(Signal::Reset).is_break() {
                        return Ok(());
                    }
                    continue;
                }
                Err(err @ Error::Refused { .. }) => return Err(err),
                Err(err) => err.to_string(),
            };
            if handle(Signal::Lost(lost)).is_break() {
                return Ok(());
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(MAX_DELAY);
        }
    }

    fn follow_once(
        &self,
        session: &str,
        after: &mut u64,
        delay: &mut Duration,
        handle: &mut impl FnMut(Signal) -> ControlFlow<()>,
    ) -> Result<End, Error> {
        let path = format!("/v1/sessions/{session}/events?after={after}");
        let body = match self.stream(&path) {
            Err(err) if err.code() == Some("cursor") => return Ok(End::Reset),
            result => result?,
        };
        *delay = FIRST_DELAY;
        if handle(Signal::Connected).is_break() {
            return Ok(End::Stop);
        }
        for line in body.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let e: Event = match serde_json::from_str(&line) {
                Ok(e) => e,
                Err(err) => {
                    // the next event of the log, in a shape this viewer
                    // cannot read: report it and move past it, since
                    // reconnecting would only replay it.
                    let seq = unreadable_seq(&line)
                        .filter(|seq| *seq == *after + 1)
                        .ok_or_else(|| Error::Decode(err.to_string()))?;
                    *after = seq;
                    if handle(Signal::Unreadable(seq, err.to_string())).is_break() {
                        return Ok(End::Stop);
                    }
                    continue;
                }
            };
            if e.kind == TYPE_PING {
                continue;
            }
            if e.persisted() {
                if e.seq != *after + 1 {
                    return Err(Error::Decode(format!("event {} after {}", e.seq, after)));
                }
                *after = e.seq;
            }
            let closed = e.persisted() && e.kind == TYPE_CLOSE;
            if handle(Signal::Event(Box::new(e))).is_break() || closed {
                return Ok(End::Stop);
            }
        }
        Err(ended("event stream"))
    }
}

/// The sequence number of a line that is JSON but not a readable event.
fn unreadable_seq(line: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    value.get("seq")?.as_u64().filter(|seq| *seq > 0)
}

#[cfg(test)]
mod tests {
    use super::unreadable_seq;

    #[test]
    fn finds_the_sequence_of_an_unreadable_event() {
        assert_eq!(
            unreadable_seq(r#"{"seq":7,"type":"compact","compact":{"start":-1}}"#),
            Some(7)
        );
        assert_eq!(unreadable_seq(r#"{"type":"status"}"#), None);
        assert_eq!(unreadable_seq("not json"), None);
    }
}

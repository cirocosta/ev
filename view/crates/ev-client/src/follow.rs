use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::time::Duration;

use ev_protocol::{Event, TYPE_CLOSE, TYPE_PING};

use crate::{Client, Error, HEAD_TIMEOUT, http, refusal};

const FIRST_DELAY: Duration = Duration::from_millis(200);
const MAX_DELAY: Duration = Duration::from_secs(5);
/// How long a stream may stay quiet, keep-alives included, before the
/// connection counts as lost. The server pings every 15 s.
const SILENCE: Duration = Duration::from_secs(45);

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
            return Err(Error::Decode(format!("invalid session id {session:?}")));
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
        let response = http::get(&self.endpoint, &path, &self.id, HEAD_TIMEOUT, SILENCE)?;
        if response.status != 200 {
            let mut body = Vec::new();
            response.body.take(64 << 10).read_to_end(&mut body)?;
            let err = refusal(response.status, &body);
            return match err.code() {
                Some("cursor") => Ok(End::Reset),
                _ => Err(err),
            };
        }
        *delay = FIRST_DELAY;
        if handle(Signal::Connected).is_break() {
            return Ok(End::Stop);
        }
        for line in response.body.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let e: Event =
                serde_json::from_str(&line).map_err(|err| Error::Decode(err.to_string()))?;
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
        Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the event stream ended",
        )))
    }
}

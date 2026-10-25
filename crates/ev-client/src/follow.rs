use std::io::{BufRead, Read};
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
    /// The server's keep-alive on a quiet stream, which lets a handler
    /// that no longer wants the events stop.
    KeepAlive,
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
        if read_events(body, after, handle)? {
            Ok(End::Stop)
        } else {
            Err(ended("event stream"))
        }
    }
}

/// Hands each event of an NDJSON stream after `after` to `handle`,
/// moving `after` past each persisted one. Returns whether it stopped,
/// because the handler broke or the session closed, before the stream
/// ended.
pub fn read_events(
    mut body: impl BufRead,
    after: &mut u64,
    mut handle: impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<bool, Error> {
    let mut line = Vec::new();
    loop {
        // the whole lines in the buffer decode where they lie, with one
        // decoder, which keeps its scratch space from line to line.
        let buf = body.fill_buf()?;
        // up to the last newline, so that a cut line is not decoded twice.
        let buf = buf
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(&buf[..0], |last| &buf[..=last]);
        if buf.len() > crate::MAX_EVENT_LINE
            && buf
                .split_inclusive(|byte| *byte == b'\n')
                .any(|line| line.len() > crate::MAX_EVENT_LINE)
        {
            return Err(Error::Decode("event exceeds the maximum frame size".into()));
        }
        // text checked once skips a UTF-8 check per string.
        let (used, stopped) = match std::str::from_utf8(buf) {
            Ok(text) => deliver_lines(
                buf,
                serde_json::Deserializer::from_str(text).into_iter(),
                after,
                &mut handle,
            )?,
            Err(_) => deliver_lines(
                buf,
                serde_json::Deserializer::from_slice(buf).into_iter(),
                after,
                &mut handle,
            )?,
        };
        if stopped {
            return Ok(true);
        }
        if used > 0 {
            body.consume(used);
            continue;
        }
        // a line that is not whole in the buffer, blank, or not exactly
        // one event is copied out.
        line.clear();
        let read = body
            .by_ref()
            .take((crate::MAX_EVENT_LINE + 1) as u64)
            .read_until(b'\n', &mut line)?;
        if line.len() > crate::MAX_EVENT_LINE {
            return Err(Error::Decode("event exceeds the maximum frame size".into()));
        }
        if read == 0 {
            return Ok(false);
        }
        if line.trim_ascii().is_empty() {
            continue;
        }
        let stop = match serde_json::from_slice::<Box<Event>>(&line) {
            Ok(e) => deliver(e, after, &mut handle)?,
            Err(err) => {
                // the next event of the log, in a shape this viewer
                // cannot read: report it and move past it, since
                // reconnecting would only replay it.
                let seq = unreadable_seq(&line)
                    .filter(|seq| *seq == *after + 1)
                    .ok_or_else(|| Error::Decode(err.to_string()))?;
                *after = seq;
                handle(Signal::Unreadable(seq, err.to_string())).is_break()
            }
        };
        if stop {
            return Ok(true);
        }
    }
}

/// Delivers the events of `buf` that `values` decodes, each alone on its
/// line, until one is not. Returns how many bytes they used and whether the
/// follow stops.
fn deliver_lines<'a, R: serde_json::de::Read<'a>>(
    buf: &[u8],
    mut values: serde_json::StreamDeserializer<'a, R, Box<Event>>,
    after: &mut u64,
    handle: &mut impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<(usize, bool), Error> {
    let mut used = 0;
    while let Some(Ok(e)) = values.next() {
        let Some(end) = line_end(buf, values.byte_offset()) else {
            break;
        };
        used = end;
        if deliver(e, after, handle)? {
            return Ok((used, true));
        }
    }
    Ok((used, false))
}

/// Where the line ends whose JSON value ends at `end` of `buf`: past its
/// newline, when only blanks come before it.
fn line_end(buf: &[u8], end: usize) -> Option<usize> {
    let blanks = buf[end..]
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\r'))?;
    (buf[end + blanks] == b'\n').then_some(end + blanks + 1)
}

/// Hands `e` to `handle`, a keep-alive as [`Signal::KeepAlive`], moving
/// `after` past a persisted event, and returns whether the follow stops.
fn deliver(
    e: Box<Event>,
    after: &mut u64,
    handle: &mut impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<bool, Error> {
    if e.kind == TYPE_PING {
        return Ok(handle(Signal::KeepAlive).is_break());
    }
    if e.persisted() {
        if e.seq != *after + 1 {
            return Err(Error::Decode(format!("event {} after {}", e.seq, after)));
        }
        *after = e.seq;
    }
    let closed = e.persisted() && e.kind == TYPE_CLOSE;
    Ok(handle(Signal::Event(e)).is_break() || closed)
}

/// How long following a server-wide stream waits before it reconnects,
/// at first and at most.
const LINES_FIRST_DELAY: Duration = Duration::from_millis(500);
const LINES_MAX_DELAY: Duration = Duration::from_secs(10);

impl Client {
    /// Follows the NDJSON stream at `path`, which messages call `what`,
    /// reconnecting with a growing delay when the connection drops, until
    /// the handler breaks or the server refuses. `decode` makes a line a
    /// signal, or `None` to skip it; `lost` makes the signal of a dropped
    /// connection.
    pub(crate) fn follow_lines<S>(
        &self,
        (path, what): (&str, &str),
        decode: impl FnMut(&str) -> Result<Option<S>, Error>,
        lost: fn(String) -> S,
        handle: impl FnMut(S) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        self.follow_lines_until((path, what), decode, lost, None, handle)
    }

    pub(crate) fn follow_lines_until<S>(
        &self,
        (path, what): (&str, &str),
        mut decode: impl FnMut(&str) -> Result<Option<S>, Error>,
        lost: fn(String) -> S,
        stop: Option<&std::sync::atomic::AtomicBool>,
        mut handle: impl FnMut(S) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let mut delay = LINES_FIRST_DELAY;
        loop {
            if stopping(stop) {
                return Ok(());
            }
            let err = match self.stream(path) {
                Ok(body) => {
                    delay = LINES_FIRST_DELAY;
                    match lines_until(body, what, &mut decode, &mut handle, stop) {
                        Ok(()) => return Ok(()),
                        Err(err) => err,
                    }
                }
                Err(err @ Error::Refused { .. }) => return Err(err),
                Err(err) => err,
            };
            if handle(lost(err.to_string())).is_break() {
                return Ok(());
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(LINES_MAX_DELAY);
        }
    }
}

/// Hands each decoded line of one connection to `handle`.
#[cfg(test)]
fn lines<S>(
    body: impl BufRead,
    what: &str,
    decode: &mut impl FnMut(&str) -> Result<Option<S>, Error>,
    handle: &mut impl FnMut(S) -> ControlFlow<()>,
) -> Result<(), Error> {
    lines_until(body, what, decode, handle, None)
}

fn stopping(stop: Option<&std::sync::atomic::AtomicBool>) -> bool {
    stop.is_some_and(|stop| stop.load(std::sync::atomic::Ordering::Acquire))
}
fn lines_until<S>(
    mut body: impl BufRead,
    what: &str,
    decode: &mut impl FnMut(&str) -> Result<Option<S>, Error>,
    handle: &mut impl FnMut(S) -> ControlFlow<()>,
    stop: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(), Error> {
    const MAX_REUSED_LINE: usize = 64 << 10;
    let mut line = String::new();
    loop {
        if stopping(stop) {
            return Ok(());
        }
        // reuse ordinary lines without retaining a one-off large record.
        if line.capacity() > MAX_REUSED_LINE {
            line = String::new();
        } else {
            line.clear();
        }
        let read = body
            .by_ref()
            .take((crate::MAX_EVENT_LINE + 1) as u64)
            .read_line(&mut line)?;
        if line.len() > crate::MAX_EVENT_LINE {
            return Err(Error::Decode(
                "stream frame exceeds the maximum frame size".into(),
            ));
        }
        if read == 0 {
            return Err(ended(what));
        }
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        if stopping(stop) {
            return Ok(());
        }
        if line.trim().is_empty() {
            continue;
        }
        if let Some(signal) = decode(&line)?
            && handle(signal).is_break()
        {
            return Ok(());
        }
    }
}

/// The sequence number of a line that is JSON but not a readable event.
fn unreadable_seq(line: &[u8]) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_slice(line).ok()?;
    value.get("seq")?.as_u64().filter(|seq| *seq > 0)
}

#[cfg(test)]
mod tests {
    use std::io::BufReader;
    use std::ops::ControlFlow;

    use super::{Signal, read_events, unreadable_seq};

    /// What `read_events` hands over from `body` read through a buffer of
    /// `capacity` bytes, and how it ends.
    fn signals(body: &str, capacity: usize) -> (Vec<String>, String) {
        let mut seen = Vec::new();
        let ended = read_events(
            BufReader::with_capacity(capacity, body.as_bytes()),
            &mut 0,
            |signal| {
                seen.push(match signal {
                    Signal::Event(e) => format!("{} {}", e.seq, e.kind),
                    other => format!("{other:?}"),
                });
                ControlFlow::Continue(())
            },
        );
        (seen, format!("{ended:?}"))
    }

    /// What `body` gives through a large buffer, after checking that
    /// every smaller buffer gives the same.
    fn alike(body: &str) -> (Vec<String>, String) {
        let whole = signals(body, 1 << 20);
        for capacity in 1..=body.len() {
            assert_eq!(signals(body, capacity), whole, "capacity {capacity}");
        }
        whole
    }

    /// Lines decode alike wherever the buffer splits them: blank lines,
    /// CRLF, a keep-alive, an unreadable event, a cut last line, and a
    /// line with more than one value.
    #[test]
    fn events_decode_alike_through_any_buffer() {
        let lines = [
            r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"s","cwd":"/"}}"#,
            "",
            r#"  {"seq":2,"time":"2026-10-18T10:00:01.5+02:00","type":"turn.start","turn_start":{"id":"t"}} "#,
            r#"{"time":"2026-10-18T10:00:02Z","type":"ping"}"#,
            "{\"seq\":3,\"time\":\"2026-10-18T10:00:03Z\",\"type\":\"compact\",\"compact\":{\"start\":-1}}\r",
            r#"{"time":"2026-10-18T10:00:04Z","type":"status","status":{"activity":"thinking"}}"#,
            r#"{"seq":4,"time":"2026-10-18T10:00:05Z","type":"close"}"#,
        ];
        let (seen, ended) = alike(&lines.join("\n"));
        assert_eq!(seen.len(), 6, "{seen:?}");
        assert_eq!(seen[2], "KeepAlive");
        assert!(seen[3].starts_with("Unreadable(3"), "{seen:?}");
        assert_eq!((seen[5].as_str(), ended.as_str()), ("4 close", "Ok(true)"));

        let body = lines[..6].join("\n") + "\n" + &lines[6][..20];
        let (seen, ended) = alike(&body);
        assert_eq!(
            (seen.len(), ended.as_str()),
            (
                5,
                "Err(Decode(\"EOF while parsing a string at line 1 column 20\"))"
            )
        );

        let two = lines[0].to_string() + "\n" + lines[2] + r#" {"seq":3}"#;
        let (seen, ended) = alike(&two);
        assert_eq!(seen, ["1 session"]);
        assert!(ended.contains("trailing characters"), "{ended}");
    }

    #[test]
    fn finds_the_sequence_of_an_unreadable_event() {
        assert_eq!(
            unreadable_seq(br#"{"seq":7,"type":"compact","compact":{"start":-1}}"#),
            Some(7)
        );
        assert_eq!(unreadable_seq(br#"{"type":"status"}"#), None);
        assert_eq!(unreadable_seq(b"not json"), None);
    }
}

#[cfg(test)]
#[path = "follow_perf.rs"]
mod workload_perf;

#[cfg(test)]
#[path = "follow_lines_tests.rs"]
mod line_tests;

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
        if read_events_pipelined(body, after, handle)? {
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

/// What a block of a stream's lines decodes into, line by line.
enum Decoded {
    Event(Box<Event>),
    /// A line this viewer cannot read, with the sequence it claims.
    Unreadable(Option<u64>, String),
    TooLong,
}

/// Blocks of whole lines from at least this many bytes are decoded on
/// several threads: a long replay arrives faster than one decodes it.
const PARALLEL_BYTES: usize = 256 << 10;

/// About how many bytes of lines one thread decodes at a time.
const PART_BYTES: usize = 128 << 10;

/// As [`read_events`], but a thread of its own reads the stream and
/// another decodes what has arrived meanwhile, on several threads, while
/// this one delivers what was decoded before. Neither holds a decoded
/// event while it waits for more: each wait follows the hand-off of
/// everything read before it. The other threads end at the stream's end,
/// or at its next line once this one returns.
pub fn read_events_pipelined(
    body: Box<dyn BufRead + Send>,
    after: &mut u64,
    mut handle: impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<bool, Error> {
    let (blocks_tx, blocks_rx) = std::sync::mpsc::sync_channel(64);
    let (decoded_tx, decoded_rx) = std::sync::mpsc::sync_channel(4);
    std::thread::Builder::new()
        .name("ev-follow-read".into())
        .spawn(move || read_blocks(body, &blocks_tx))?;
    std::thread::Builder::new()
        .name("ev-follow-decode".into())
        .spawn(move || decode_stream(&blocks_rx, &decoded_tx))?;
    loop {
        match decoded_rx.recv() {
            Ok(Ok(Some(decoded))) => {
                for line in decoded {
                    if deliver_decoded(line, after, &mut handle)? {
                        return Ok(true);
                    }
                }
            }
            Ok(Ok(None)) | Err(_) => return Ok(false),
            Ok(Err(error)) => return Err(error.into()),
        }
    }
}

/// What a stage of the pipelined reader hands on: a block of lines or
/// what it decodes into, or the stream's end as `None`.
type Part<T> = std::io::Result<Option<T>>;

/// Decodes the blocks [`read_blocks`] sends, each batch of those that
/// arrived together at once, and sends on what they decode in order,
/// until the receiver is gone.
fn decode_stream(
    rx: &std::sync::mpsc::Receiver<Part<Vec<u8>>>,
    tx: &std::sync::mpsc::SyncSender<Part<Vec<Decoded>>>,
) {
    let mut blocks = Vec::new();
    loop {
        blocks.clear();
        let mut end = None;
        match rx.recv() {
            Ok(Ok(Some(block))) => blocks.push(block),
            Ok(Ok(None)) | Err(_) => {
                let _ = tx.send(Ok(None));
                return;
            }
            Ok(Err(error)) => {
                let _ = tx.send(Err(error));
                return;
            }
        }
        // what else arrived while the last blocks were decoded.
        while end.is_none() && blocks.len() < 256 {
            match rx.try_recv() {
                Ok(Ok(Some(block))) => blocks.push(block),
                Ok(Ok(None)) => end = Some(Ok(None)),
                Ok(Err(error)) => end = Some(Err(error)),
                Err(_) => break,
            }
        }
        let mut decoded = Vec::new();
        decode_blocks(&blocks, &mut decoded);
        if tx.send(Ok(Some(decoded))).is_err() {
            return;
        }
        if let Some(end) = end {
            let _ = tx.send(end);
            return;
        }
    }
}

/// Reads `body` in blocks of whole lines for [`read_events_pipelined`],
/// `None` at its end, until the receiver is gone.
fn read_blocks(mut body: Box<dyn BufRead + Send>, tx: &std::sync::mpsc::SyncSender<Part<Vec<u8>>>) {
    loop {
        let buf = match body.fill_buf() {
            Ok(buf) => buf,
            Err(error) => {
                let _ = tx.send(Err(error));
                return;
            }
        };
        if buf.is_empty() {
            let _ = tx.send(Ok(None));
            return;
        }
        let block = if let Some(last) = buf.iter().rposition(|&b| b == b'\n') {
            let block = buf[..=last].to_vec();
            body.consume(last + 1);
            block
        } else {
            // a line longer than the buffer, or the stream's last.
            let mut line = Vec::new();
            if let Err(error) = body
                .by_ref()
                .take((crate::MAX_EVENT_LINE + 1) as u64)
                .read_until(b'\n', &mut line)
            {
                let _ = tx.send(Err(error));
                return;
            }
            line
        };
        if tx.send(Ok(Some(block))).is_err() {
            return;
        }
    }
}

/// Decodes `blocks` in order into `out`, on several threads when they are
/// large, in parts cut at line ends.
fn decode_blocks(blocks: &[Vec<u8>], out: &mut Vec<Decoded>) {
    let total: usize = blocks.iter().map(Vec::len).sum();
    if total < PARALLEL_BYTES {
        for block in blocks {
            decode_lines(block, out);
        }
        return;
    }
    let mut parts = Vec::new();
    for block in blocks {
        let mut rest = &block[..];
        while rest.len() > PART_BYTES {
            let cut = rest[PART_BYTES..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(rest.len(), |at| PART_BYTES + at + 1);
            parts.push(&rest[..cut]);
            rest = &rest[cut..];
        }
        if !rest.is_empty() {
            parts.push(rest);
        }
    }
    let threads = parallelism().min(parts.len()).max(1);
    let per = parts.len().div_ceil(threads);
    let decoded: Vec<Vec<Decoded>> = std::thread::scope(|scope| {
        let handles: Vec<_> = parts
            .chunks(per)
            .map(|parts| {
                scope.spawn(move || {
                    let mut out = Vec::new();
                    for part in parts {
                        decode_lines(part, &mut out);
                    }
                    out
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    for part in decoded {
        out.extend(part);
    }
}

/// How many threads decode a large block; asked once, as the answer
/// reads files on some systems.
fn parallelism() -> usize {
    static THREADS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *THREADS.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(8)))
}

/// Decodes the lines of `block` as [`read_events`] reads them: with one
/// decoder while each event sits alone on its line, then line by line.
fn decode_lines(block: &[u8], out: &mut Vec<Decoded>) {
    if block.len() > crate::MAX_EVENT_LINE
        && block
            .split_inclusive(|byte| *byte == b'\n')
            .any(|line| line.len() > crate::MAX_EVENT_LINE)
    {
        out.push(Decoded::TooLong);
        return;
    }
    let mut used = 0;
    if let Ok(text) = std::str::from_utf8(block) {
        let mut values = serde_json::Deserializer::from_str(text).into_iter::<Box<Event>>();
        while let Some(Ok(e)) = values.next() {
            let Some(end) = line_end(block, values.byte_offset()) else {
                break;
            };
            used = end;
            out.push(Decoded::Event(e));
        }
    }
    for line in block[used..].split_inclusive(|byte| *byte == b'\n') {
        if line.trim_ascii().is_empty() {
            continue;
        }
        out.push(match serde_json::from_slice::<Box<Event>>(line) {
            Ok(e) => Decoded::Event(e),
            Err(err) => Decoded::Unreadable(unreadable_seq(line), err.to_string()),
        });
    }
}

/// Delivers one decoded line as [`read_events`] does, and returns whether
/// the follow stops.
fn deliver_decoded(
    line: Decoded,
    after: &mut u64,
    handle: &mut impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<bool, Error> {
    match line {
        Decoded::Event(e) => deliver(e, after, handle),
        Decoded::Unreadable(seq, error) => {
            let seq = seq
                .filter(|seq| *seq == *after + 1)
                .ok_or_else(|| Error::Decode(error.clone()))?;
            *after = seq;
            Ok(handle(Signal::Unreadable(seq, error)).is_break())
        }
        Decoded::TooLong => Err(Error::Decode("event exceeds the maximum frame size".into())),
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

    use super::{Signal, read_events, read_events_pipelined, unreadable_seq};

    fn shown(signal: Signal) -> String {
        match signal {
            Signal::Event(e) => format!("{} {}", e.seq, e.kind),
            other => format!("{other:?}"),
        }
    }

    /// What `read_events` hands over from `body` read through a buffer of
    /// `capacity` bytes, and how it ends, after checking that the
    /// pipelined reader hands over the same.
    fn signals(body: &str, capacity: usize) -> (Vec<String>, String) {
        let mut seen = Vec::new();
        let ended = read_events(
            BufReader::with_capacity(capacity, body.as_bytes()),
            &mut 0,
            |signal| {
                seen.push(shown(signal));
                ControlFlow::Continue(())
            },
        );
        let serial = (seen, format!("{ended:?}"));
        assert_eq!(
            pipelined(body, capacity, usize::MAX),
            serial,
            "capacity {capacity}"
        );
        serial
    }

    /// What `read_events_pipelined` hands over, stopping after `stop`
    /// signals.
    fn pipelined(body: &str, capacity: usize, stop: usize) -> (Vec<String>, String) {
        let mut seen = Vec::new();
        let reader =
            BufReader::with_capacity(capacity, std::io::Cursor::new(body.as_bytes().to_vec()));
        let ended = read_events_pipelined(Box::new(reader), &mut 0, |signal| {
            seen.push(shown(signal));
            if seen.len() >= stop {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        (seen, format!("{ended:?}"))
    }

    /// A replay long enough to be decoded on several threads, with blank
    /// lines, a ping, and a line this viewer cannot read, matches the
    /// serial reader, and stops where its handler breaks.
    #[test]
    fn a_long_replay_decodes_alike_on_several_threads() {
        use std::fmt::Write as _;
        let mut body = String::new();
        for seq in 1..=10_000_u64 {
            if seq == 1777 {
                writeln!(body, "{{\"seq\":{seq},\"type\":7}}\n").unwrap();
                continue;
            }
            writeln!(
                body,
                "{{\"seq\":{seq},\"time\":\"2026-10-25T00:00:00Z\",\"type\":\"message\",\"message\":{{\"role\":\"assistant\",\"text\":\"{}\"}}}}",
                "word ".repeat(20)
            )
            .unwrap();
            if seq % 500 == 0 {
                body.push_str("{\"time\":\"2026-10-25T00:00:00Z\",\"type\":\"ping\"}\n");
            }
        }
        assert!(body.len() > 4 * super::PARALLEL_BYTES);
        for capacity in [64 << 10, 1 << 20, 8 << 20] {
            let (seen, ended) = signals(&body, capacity);
            assert_eq!(seen.len(), 10_000 + 20, "capacity {capacity}: {ended}");
            assert!(seen.iter().any(|s| s.starts_with("Unreadable(1777")));
            assert_eq!(ended, "Ok(false)");
            let (stopped, ended) = pipelined(&body, capacity, 2500);
            assert_eq!(stopped[..], seen[..2500]);
            assert_eq!(ended, "Ok(true)");
        }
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

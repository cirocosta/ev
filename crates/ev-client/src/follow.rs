use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ev_protocol::{Event, Jitter, TYPE_CLOSE, TYPE_PING};

use crate::{Client, Error, Stop, ended};

/// How long following a session waits before it reconnects, at least
/// and at most.
pub(crate) const FIRST_DELAY: Duration = Duration::from_millis(200);
pub(crate) const MAX_DELAY: Duration = Duration::from_secs(5);

/// The wait before each reconnect of a follow. Its floor doubles from
/// `first` while the attempts fail, and each wait is drawn from the floor
/// up to twice it: followers that lose their server in the same instant,
/// as when it restarts, would otherwise all return in the same instant
/// at every step. No wait is under `first`, which a server that is
/// starting needs, or over `max`; `first` is at most half of `max`.
pub(crate) struct Backoff {
    first: Duration,
    max: Duration,
    floor: Duration,
    jitter: Jitter,
}

impl Backoff {
    pub(crate) fn new(first: Duration, max: Duration, jitter: Jitter) -> Self {
        Self {
            first,
            max,
            floor: first,
            jitter,
        }
    }

    /// Starts again from the first wait, once the server has answered.
    pub(crate) fn reset(&mut self) {
        self.floor = self.first;
    }

    /// The wait before the next attempt.
    pub(crate) fn wait(&mut self) -> Duration {
        let wait = self.jitter.at_least(self.floor);
        // twice the last floor is the most a wait reaches.
        self.floor = (self.floor * 2).min(self.max / 2);
        wait
    }
}

/// A caller-supplied cursor has no provenance until the first response.
/// A legacy server can continue another unnamed stream, never a named one.
#[derive(Default, PartialEq)]
pub(crate) enum Lineage {
    #[default]
    Unpinned,
    Legacy,
    Named(String),
}

impl Lineage {
    pub(crate) fn name(&self) -> Option<&str> {
        match self {
            Self::Named(name) => Some(name),
            Self::Unpinned | Self::Legacy => None,
        }
    }
    pub(crate) fn accept(&mut self, after: u64, name: Option<String>) -> bool {
        let next = name.map_or(Self::Legacy, Self::Named);
        if after > 0 && *self != Self::Unpinned && *self != next {
            return false;
        }
        *self = next;
        true
    }
}

pub(crate) fn response_lineage(
    headers: &reqwest::header::HeaderMap,
) -> Result<Option<String>, Error> {
    crate::http::response_lineage(headers).map_err(|error| Error::Invalid(error.to_string()))
}

/// What a follow reports to its handler.
#[derive(Debug, Clone, PartialEq)]
pub enum Signal {
    /// A connection came up; the replay of missed events follows.
    Connected,
    /// Journal lineage of the new connection, before replay records.
    Lineage(String),
    /// The connection dropped; the follow reconnects after a delay.
    Lost(String),
    /// The cursor or lineage changed; the handler must drop what it has,
    /// since the replay starts from zero.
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
    /// stream. It never claims control. The first cursor is unpinned;
    /// subsequent streams check their lineage when the cursor is nonzero.
    /// Two streams without lineage retain legacy cursor behavior. A complete
    /// malformed frame or invalid sequence ends the follow with a decode error.
    pub fn follow(
        &self,
        session: &str,
        after: u64,
        handle: impl FnMut(Signal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let backoff = Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::new());
        let sleep = |wait| {
            std::thread::sleep(wait);
            false
        };
        self.follow_paced(session, after, handle, (backoff, sleep), None)
    }

    /// Follows as [`Client::follow`] does until `stop` is set, from any
    /// thread: the stop ends the connection or the wait to reconnect, so
    /// the follow returns without waiting for the server's next frame. A
    /// stream it cannot decode ends it with the error, as
    /// [`Client::follow_events_with_status`] does.
    pub fn follow_until(
        &self,
        session: &str,
        after: u64,
        stop: &Stop,
        handle: impl FnMut(Signal) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let backoff = Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::new());
        let sleep = |wait| stop.sleep(wait);
        let result = self.follow_paced(session, after, handle, (backoff, sleep), Some(stop));
        stop.release();
        result
    }

    /// Follows as its callers say: waiting what `backoff` gives through
    /// `sleep`, which a test scripts and which reports a stop; ending
    /// once `stop` is set. Structural errors cannot be repaired by
    /// reconnecting at the same cursor.
    fn follow_paced(
        &self,
        session: &str,
        mut after: u64,
        mut handle: impl FnMut(Signal) -> ControlFlow<()>,
        (mut backoff, mut sleep): (Backoff, impl FnMut(Duration) -> bool),
        stop: Option<&Stop>,
    ) -> Result<(), Error> {
        if session.is_empty() || !session.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Err(Error::Invalid(format!("invalid session id {session:?}")));
        }
        let mut lineage = Lineage::default();
        loop {
            let lost = match self.follow_once(
                session,
                &mut after,
                &mut lineage,
                &mut backoff,
                &mut handle,
                stop,
            ) {
                // a stop ends the connection, whose end then says nothing.
                _ if stop.is_some_and(Stop::is_stopped) => return Ok(()),
                Ok(End::Stop) => return Ok(()),
                Ok(End::Reset) => {
                    after = 0;
                    lineage = Lineage::Unpinned;
                    if handle(Signal::Reset).is_break() {
                        return Ok(());
                    }
                    continue;
                }
                Err(err)
                    if refused(&err)
                        || matches!(err, Error::Invalid(_) | Error::Decode(_))
                        || matches!(&err, Error::Io(e) if e.kind() == std::io::ErrorKind::InvalidData) =>
                {
                    return Err(err);
                }
                Err(err) => err.to_string(),
            };
            if handle(Signal::Lost(lost)).is_break() || sleep(backoff.wait()) {
                return Ok(());
            }
        }
    }

    fn follow_once(
        &self,
        session: &str,
        after: &mut u64,
        lineage: &mut Lineage,
        backoff: &mut Backoff,
        handle: &mut impl FnMut(Signal) -> ControlFlow<()>,
        stop: Option<&Stop>,
    ) -> Result<End, Error> {
        let path = format!("/v1/sessions/{session}/events?after={after}");
        let response = match self.stream_response(&path, stop) {
            Err(err) if err.code() == Some("cursor") => return Ok(End::Reset),
            result => result?,
        };
        if !lineage.accept(*after, response.lineage) {
            return Ok(End::Reset);
        }
        backoff.reset();
        if handle(Signal::Connected).is_break()
            || lineage
                .name()
                .is_some_and(|id| handle(Signal::Lineage(id.to_owned())).is_break())
        {
            return Ok(End::Stop);
        }
        if read_events(response.body, after, handle)? {
            Ok(End::Stop)
        } else {
            Err(ended("event stream"))
        }
    }
}

/// What a block of a stream's lines decodes into, line by line.
pub(crate) enum Decoded {
    Event(Box<Event>),
    /// A line this viewer cannot read, with the sequence it claims.
    Unreadable(Option<u64>, String),
    /// A `ping` this viewer cannot read, which is a keep-alive all the same.
    KeepAlive,
    /// The stream's last line, cut before its end: the connection was
    /// lost inside an event, which a replay sends whole.
    Cut,
    TooLong,
}

/// Blocks of whole lines from at least this many bytes are decoded on
/// several threads: a long replay arrives faster than one decodes it.
pub(crate) const PARALLEL_BYTES: usize = 256 << 10;

/// About how many bytes of lines one thread decodes at a time.
const PART_BYTES: usize = 128 << 10;

/// Hands each event of an NDJSON stream after `after` to `handle`,
/// moving `after` past each persisted one. The stream's replay may start
/// at or before `after`, as a reconnect's may: until the first event past
/// `after`, the ones up to it are skipped. Returns whether it stopped,
/// because the handler broke or the session closed, before the stream
/// ended. This thread delivers the first block it reads itself; then a
/// thread of its own reads the stream and
/// another decodes what has arrived meanwhile, on several threads, while
/// this one delivers what was decoded before. Neither holds a decoded
/// event while it waits for more: each wait follows the hand-off of
/// everything read before it. The other threads end at the stream's end,
/// or at its next line once this one returns.
pub fn read_events(
    mut body: Box<dyn BufRead + Send>,
    after: &mut u64,
    mut handle: impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<bool, Error> {
    // the first block, a replay's start or the first live frame, would
    // otherwise wait for the threads to start.
    let Some(first) = next_block(&mut body)? else {
        return Ok(false);
    };
    let mut boundary = true;
    let mut decoded = Vec::new();
    decode_lines(&first, &mut decoded);
    for line in decoded {
        if deliver_decoded(line, after, &mut boundary, &mut handle)? {
            return Ok(true);
        }
    }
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
                    if deliver_decoded(line, after, &mut boundary, &mut handle)? {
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

/// Reads `body` in blocks of whole lines for [`read_events`],
/// `None` at its end, until the receiver is gone.
fn read_blocks(mut body: Box<dyn BufRead + Send>, tx: &std::sync::mpsc::SyncSender<Part<Vec<u8>>>) {
    loop {
        let block = next_block(&mut body);
        let more = matches!(block, Ok(Some(_)));
        if tx.send(block).is_err() || !more {
            return;
        }
    }
}

/// The next block of whole lines of `body`, `None` at its end.
fn next_block(body: &mut dyn BufRead) -> Part<Vec<u8>> {
    let buf = body.fill_buf()?;
    if buf.is_empty() {
        return Ok(None);
    }
    if let Some(last) = buf.iter().rposition(|&b| b == b'\n') {
        let block = buf[..=last].to_vec();
        body.consume(last + 1);
        return Ok(Some(block));
    }
    // a line longer than the buffer, or the stream's last.
    let mut line = Vec::new();
    body.take((crate::MAX_EVENT_LINE + 1) as u64)
        .read_until(b'\n', &mut line)?;
    Ok(Some(line))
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

/// Decodes the lines of `block`: with one decoder while each event sits
/// alone on its line, then line by line.
pub(crate) fn decode_lines(block: &[u8], out: &mut Vec<Decoded>) {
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
        // only the stream's end leaves a line without its newline.
        if line.last() != Some(&b'\n') {
            out.push(Decoded::Cut);
            continue;
        }
        out.push(match serde_json::from_slice::<Box<Event>>(line) {
            Ok(e) => Decoded::Event(e),
            Err(err) => undecodable(line, err.to_string()),
        });
    }
}

/// Delivers one decoded line, and returns whether the follow stops.
/// While `boundary` holds, a persisted line up to `after` is skipped; the
/// first one past it ends the boundary.
pub(crate) fn deliver_decoded(
    line: Decoded,
    after: &mut u64,
    boundary: &mut bool,
    handle: &mut impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<bool, Error> {
    match line {
        Decoded::Event(e) => deliver(e, after, boundary, handle),
        Decoded::Unreadable(Some(seq), _) if *boundary && seq <= *after => Ok(false),
        Decoded::Unreadable(seq, error) => {
            let Some(seq) = seq.filter(|seq| Some(*seq) == after.checked_add(1)) else {
                return Err(Error::Decode(error));
            };
            *after = seq;
            *boundary = false;
            Ok(handle(Signal::Unreadable(seq, error)).is_break())
        }
        Decoded::KeepAlive => Ok(handle(Signal::KeepAlive).is_break()),
        Decoded::Cut => Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the event stream ended inside an event",
        ))),
        Decoded::TooLong => Err(Error::Decode("event exceeds the maximum frame size".into())),
    }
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
/// While `boundary` holds, a persisted event up to `after` is skipped.
fn deliver(
    e: Box<Event>,
    after: &mut u64,
    boundary: &mut bool,
    handle: &mut impl FnMut(Signal) -> ControlFlow<()>,
) -> Result<bool, Error> {
    if e.kind == TYPE_PING {
        return Ok(handle(Signal::KeepAlive).is_break());
    }
    if e.persisted() {
        if *boundary && e.seq <= *after {
            return Ok(false);
        }
        if Some(e.seq) != after.checked_add(1) {
            return Err(Error::Decode(format!("event {} after {}", e.seq, after)));
        }
        *after = e.seq;
        *boundary = false;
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
    /// `stop` is set, the handler breaks or the server refuses. `decode`
    /// makes a line a signal, or `None` to skip it; `lost` makes the signal
    /// of a dropped connection.
    pub(crate) fn follow_lines_until<S>(
        &self,
        (path, what): (&str, &str),
        mut decode: impl FnMut(&str) -> Result<Option<S>, Error>,
        lost: fn(String) -> S,
        stop: &AtomicBool,
        mut handle: impl FnMut(S) -> ControlFlow<()>,
    ) -> Result<(), Error> {
        let mut backoff = Backoff::new(LINES_FIRST_DELAY, LINES_MAX_DELAY, Jitter::new());
        loop {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let err = match self.stream(path, None) {
                Ok(body) => {
                    backoff.reset();
                    match lines_until(body, what, &mut decode, &mut handle, stop) {
                        Ok(()) => return Ok(()),
                        Err(err) => err,
                    }
                }
                Err(err) if refused(&err) => return Err(err),
                Err(err) => err,
            };
            if handle(lost(err.to_string())).is_break() {
                return Ok(());
            }
            std::thread::sleep(backoff.wait());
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
    lines_until(body, what, decode, handle, &AtomicBool::new(false))
}

fn lines_until<S>(
    mut body: impl BufRead,
    what: &str,
    decode: &mut impl FnMut(&str) -> Result<Option<S>, Error>,
    handle: &mut impl FnMut(S) -> ControlFlow<()>,
    stop: &AtomicBool,
) -> Result<(), Error> {
    const MAX_REUSED_LINE: usize = 64 << 10;
    let mut line = String::new();
    loop {
        if stop.load(Ordering::Acquire) {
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
        if stop.load(Ordering::Acquire) {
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

/// What a line that is not a readable event is: any `ping`, which is a
/// keep-alive whatever else it holds, or an unreadable line with the
/// sequence it claims.
fn undecodable(line: &[u8], error: String) -> Decoded {
    let value: Option<serde_json::Value> = serde_json::from_slice(line).ok();
    let field = |name| value.as_ref().and_then(|value| value.get(name));
    if field("type").and_then(serde_json::Value::as_str) == Some(TYPE_PING) {
        return Decoded::KeepAlive;
    }
    let seq = field("seq")
        .and_then(serde_json::Value::as_u64)
        .filter(|seq| *seq > 0);
    Decoded::Unreadable(seq, error)
}

/// A status a proxy answers with during a cut, which says nothing of the server.
pub(crate) fn transient(status: u16) -> bool {
    matches!(status, 408 | 429 | 502 | 503 | 504)
}

/// Whether the server itself turned the request down, so a retry cannot help.
pub(crate) fn refused(error: &Error) -> bool {
    matches!(error, Error::Refused { status, .. } if !transient(*status))
}

#[cfg(test)]
mod tests {
    #[test]
    fn lineage_comparison_preserves_initial_and_legacy_cursors() {
        use super::Lineage;
        let mut seen = Lineage::default();
        assert!(seen.accept(7, Some("a".into())));
        assert!(seen.accept(8, Some("a".into())));
        assert!(!seen.accept(8, None));
        assert!(!seen.accept(8, Some("b".into())));
        seen = Lineage::Unpinned;
        assert!(seen.accept(9, None));
        assert!(seen.accept(10, None));
        assert!(!seen.accept(10, Some("a".into())));
        assert!(seen.accept(0, Some("a".into())));
    }

    #[test]
    fn malformed_lineage_headers_are_refused() {
        use super::response_lineage;
        use crate::http::lineage;
        assert!(lineage(b"").is_err());
        assert!(lineage(b"a,b").is_err());
        assert!(lineage(b"a b").is_err());
        let mut headers = reqwest::header::HeaderMap::new();
        headers.append("x-ev-lineage", "a".parse().unwrap());
        headers.append("x-ev-lineage", "b".parse().unwrap());
        assert!(response_lineage(&headers).is_err());
    }

    use std::io::BufReader;
    use std::ops::ControlFlow;

    use super::{Decoded, Signal, read_events, undecodable};

    fn shown(signal: Signal) -> String {
        match signal {
            Signal::Event(e) => format!("{} {}", e.seq, e.kind),
            other => format!("{other:?}"),
        }
    }

    #[test]
    fn a_proxys_answer_during_a_cut_is_not_the_servers_refusal() {
        for status in [408, 429, 502, 503, 504] {
            assert!(super::transient(status), "{status}");
        }
        for status in [400, 401, 403, 404, 409, 500] {
            assert!(!super::transient(status), "{status}");
        }
    }

    /// What `read_events` hands over, stopping after `stop`
    /// signals.
    fn pipelined(body: &str, capacity: usize, stop: usize) -> (Vec<String>, String) {
        let mut seen = Vec::new();
        let reader =
            BufReader::with_capacity(capacity, std::io::Cursor::new(body.as_bytes().to_vec()));
        let ended = read_events(Box::new(reader), &mut 0, |signal| {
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
    /// lines, a ping, and a line this viewer cannot read, is delivered
    /// whole, and stops where its handler breaks.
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
            let (seen, ended) = pipelined(&body, capacity, usize::MAX);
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
        let whole = pipelined(body, 1 << 20, usize::MAX);
        for capacity in 1..=body.len() {
            assert_eq!(
                pipelined(body, capacity, usize::MAX),
                whole,
                "capacity {capacity}"
            );
        }
        whole
    }

    /// Lines decode alike wherever the buffer splits them: blank lines,
    /// CRLF, a keep-alive, an unreadable event, a cut last line, which is
    /// a lost connection, and a line with more than one value, which is
    /// an error.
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
        let (seen, ended) = alike(&(lines.join("\n") + "\n"));
        assert_eq!(seen.len(), 6, "{seen:?}");
        assert_eq!(seen[2], "KeepAlive");
        assert!(seen[3].starts_with("Unreadable(3"), "{seen:?}");
        assert_eq!((seen[5].as_str(), ended.as_str()), ("4 close", "Ok(true)"));

        // a stream cut inside its last line lost its connection there.
        let body = lines[..6].join("\n") + "\n" + &lines[6][..20];
        let (seen, ended) = alike(&body);
        assert_eq!(seen.len(), 5, "{seen:?}");
        assert!(ended.contains("ended inside an event"), "{ended}");

        // a whole line that is not one event is not.
        let two = lines[0].to_string() + "\n" + lines[2] + r#" {"seq":3}"#;
        let (seen, ended) = alike(&(two.clone() + "\n"));
        assert_eq!(seen, ["1 session"]);
        assert!(ended.contains("trailing characters"), "{ended}");
        let (seen, ended) = alike(&two);
        assert_eq!(seen, ["1 session"]);
        assert!(ended.contains("ended inside an event"), "{ended}");
    }

    /// A keep-alive is one whatever else it holds: without a time, with
    /// a field this client cannot read, or with a reason it does not know.
    #[test]
    fn any_ping_is_a_keep_alive() {
        let lines = [
            r#"{"type":"ping"}"#,
            r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"missed":"x"}}"#,
            r#"{"time":"2026-11-13T10:00:00Z","type":"ping","ping":{"reason":"later"}}"#,
            r#"{"seq":1,"time":"2026-11-13T10:00:00Z","type":"close"}"#,
        ];
        let (seen, ended) = alike(&(lines.join("\n") + "\n"));
        assert_eq!(seen, ["KeepAlive", "KeepAlive", "KeepAlive", "1 close"]);
        assert_eq!(ended, "Ok(true)");
    }

    #[test]
    fn finds_the_sequence_of_an_unreadable_event() {
        let seq = |line: &[u8]| match undecodable(line, String::new()) {
            Decoded::Unreadable(seq, _) => seq,
            _ => panic!("not unreadable"),
        };
        assert_eq!(
            seq(br#"{"seq":7,"type":"compact","compact":{"start":-1}}"#),
            Some(7)
        );
        assert_eq!(seq(br#"{"type":"status"}"#), None);
        assert_eq!(seq(b"not json"), None);
    }
}

#[cfg(test)]
mod workload_perf;

#[cfg(test)]
mod line_tests;

#[cfg(test)]
mod reconnect_tests;

#[cfg(test)]
mod stop_tests;

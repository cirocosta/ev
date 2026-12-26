//! Following a session on a shared [`Transport`], in batches: one
//! callback for each network read, with every frame that read held.
//!
//! Many follows share one HTTP client, none occupies a thread, and a
//! large replay decodes on the blocking pool so it does not stall the
//! runtime's workers. The semantics are those of [`Client::follow`]: it
//! reconnects from the last persisted sequence it delivered, after the
//! blocking follow's jittered backoff; the server refusing the cursor
//! (`409` `cursor`) is [`Signal::Reset`] and a restart from zero; a
//! `close` event ends it after it is delivered. A session the server does
//! not know (`404`), and any other refusal, ends it with that error. It
//! never claims control.

use std::future::Future;
use std::ops::ControlFlow;

use ev_protocol::{Jitter, TYPE_LIVE};
use futures_util::FutureExt as _;
use tokio_util::sync::CancellationToken;

use crate::follow::{
    Backoff, Decoded, FIRST_DELAY, Lineage, MAX_DELAY, PARALLEL_BYTES, decode_lines,
    deliver_decoded, response_lineage,
};
use crate::raw_follow::{HEAD_WAIT, IDLE_WAIT, network_error, refusal, timeout_error};
use crate::{Error, Signal, Transport};

/// Bytes of a stream one callback may gather from reads that were ready
/// together, so a replay arrives in blocks big enough to decode away from
/// the runtime's workers and one callback pays for many reads.
const GATHER: usize = 512 << 10;

/// A session cursor retained across separate follow calls. Keep it with the
/// consumer that accepted its batches, and do not reuse it for another session.
#[derive(Default)]
pub struct FollowCursor {
    after: u64,
    lineage: Lineage,
    reset_on_next: bool,
}

impl FollowCursor {
    /// An initial cursor has no lineage until its first connection.
    pub fn new(after: u64) -> Self {
        Self {
            after,
            ..Self::default()
        }
    }

    /// Call when the endpoint changes. Legacy streams cannot prove that the
    /// new endpoint has the same journal, so the next follow resets them.
    pub fn endpoint_changed(&mut self) {
        if !matches!(self.lineage, Lineage::Named(_)) {
            self.reset_on_next = true;
        }
    }
}

/// How a connection attempt ended without an error.
enum Step {
    /// The follow is over: the session closed or the handler broke.
    Done,
    /// The connection ended; connect again.
    Reconnect,
    Reset,
}

impl Transport {
    /// Delivers the frames of `session` after `after` to `handle`, a batch
    /// at a time, until `cancel` fires, the handler breaks, or the
    /// session's `close` event has been delivered. `handle` is awaited
    /// before the next read: that is the back-pressure.
    ///
    /// Connection changes arrive as [`Signal::Connected`],
    /// [`Signal::Lost`] and [`Signal::Reset`], each in a batch of its own.
    /// A session the server refuses ends the follow with the refusal (a
    /// `404` is `code() == Some("not_found")`). The first cursor is
    /// unpinned; subsequent streams check lineage when the cursor is nonzero.
    /// Two streams without lineage retain legacy cursor behavior. A complete
    /// malformed frame or invalid sequence ends the follow with a decode error.
    pub async fn follow_batches<F, Fut>(
        &self,
        session: &str,
        after: u64,
        cancel: CancellationToken,
        handle: F,
    ) -> Result<(), Error>
    where
        F: FnMut(Vec<Signal>) -> Fut,
        Fut: Future<Output = ControlFlow<()>>,
    {
        self.follow_batches_resuming(session, &mut FollowCursor::new(after), cancel, handle)
            .await
    }

    /// Follows with a cursor retained across calls, including terminal errors
    /// and dropped futures. Cursor advances only when the handler accepts a batch.
    pub async fn follow_batches_resuming<F, Fut>(
        &self,
        session: &str,
        cursor: &mut FollowCursor,
        cancel: CancellationToken,
        mut handle: F,
    ) -> Result<(), Error>
    where
        F: FnMut(Vec<Signal>) -> Fut,
        Fut: Future<Output = ControlFlow<()>>,
    {
        if session.is_empty() || !session.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(Error::Invalid(format!("invalid session id {session:?}")));
        }
        let mut backoff = Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::new());
        loop {
            if cursor.reset_on_next {
                let flow = tokio::select! {
                    () = cancel.cancelled() => return Ok(()),
                    flow = handle(vec![Signal::Reset]) => flow,
                };
                cursor.after = 0;
                cursor.lineage = Lineage::Unpinned;
                cursor.reset_on_next = false;
                if flow.is_break() {
                    return Ok(());
                }
            }
            let attempt = self.stream_once(
                session,
                &mut cursor.after,
                &mut cursor.lineage,
                &mut backoff,
                &mut handle,
            );
            let result = tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                result = attempt => result,
            };
            let lost = match result {
                Ok(Step::Done) => return Ok(()),
                Ok(Step::Reconnect) => "event stream ended; reconnecting".to_owned(),
                Ok(Step::Reset) => {
                    cursor.reset_on_next = true;
                    continue;
                }
                // a complete malformed frame cannot be repaired by retrying
                // the same cursor; a transport cut can.
                Err(error) if error.transient() => error.to_string(),
                Err(error) => return Err(error),
            };
            let flow = tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                flow = handle(vec![Signal::Lost(lost)]) => flow,
            };
            if flow.is_break() {
                return Ok(());
            }
            tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                () = tokio::time::sleep(backoff.wait()) => {}
            }
        }
    }

    /// One connection: until it ends, fails, or the follow is over.
    async fn stream_once<F, Fut>(
        &self,
        session: &str,
        after: &mut u64,
        lineage: &mut Lineage,
        backoff: &mut Backoff,
        handle: &mut F,
    ) -> Result<Step, Error>
    where
        F: FnMut(Vec<Signal>) -> Fut,
        Fut: Future<Output = ControlFlow<()>>,
    {
        let request = self
            .request(
                reqwest::Method::GET,
                &format!("/v1/sessions/{session}/events?after={after}"),
            )
            .header("Accept", "application/x-ndjson");
        let response = {
            // a permit while waiting for the head: see `CONNECTING`.
            let _permit = self.shared.connecting.acquire().await;
            tokio::time::timeout(HEAD_WAIT, request.send())
                .await
                .map_err(|_| timeout_error())?
                .map_err(network_error)?
        };
        if response.status() != reqwest::StatusCode::OK {
            let error = refusal(response).await?;
            return if error.code() == Some("cursor") {
                Ok(Step::Reset)
            } else {
                Err(error)
            };
        }
        if !lineage.accept(*after, response_lineage(response.headers())?) {
            return Ok(Step::Reset);
        }
        backoff.reset();
        let mut connected = vec![Signal::Connected];
        if let Some(id) = lineage.name() {
            connected.push(Signal::Lineage(id.to_owned()));
        }
        if handle(connected).await.is_break() {
            return Ok(Step::Done);
        }
        read_stream(response, after, handle).await
    }
}

/// Delivers one stream until it ends, fails, or the handler stops.
async fn read_stream<F, Fut>(
    mut response: reqwest::Response,
    after: &mut u64,
    handle: &mut F,
) -> Result<Step, Error>
where
    F: FnMut(Vec<Signal>) -> Fut,
    Fut: Future<Output = ControlFlow<()>>,
{
    // the replay may start at or before `after`, as a reconnect's
    // does: persisted events up to it are skipped.
    let mut boundary = true;
    let mut pending: Vec<u8> = Vec::new();
    let (mut closed, mut live) = (false, false);
    loop {
        let first = tokio::time::timeout(IDLE_WAIT, response.chunk())
            .await
            .map_err(|_| timeout_error())?
            .map_err(network_error)?;
        let Some(first) = first else {
            return Ok(Step::Reconnect);
        };
        pending.extend_from_slice(&first);
        let mut ended = false;
        while pending.len() < GATHER {
            match response.chunk().now_or_never() {
                Some(Ok(Some(chunk))) => pending.extend_from_slice(&chunk),
                Some(Ok(None)) => {
                    ended = true;
                    break;
                }
                Some(Err(error)) => return Err(network_error(error)),
                None => break,
            }
        }
        let Some(cut) = pending.iter().rposition(|&byte| byte == b'\n') else {
            if pending.len() > crate::MAX_EVENT_LINE {
                return Err(Error::Decode(
                    "remote event exceeds the maximum frame size".into(),
                ));
            }
            if ended {
                return Ok(Step::Reconnect);
            }
            continue;
        };
        let decoded = decode_prefix(&mut pending, cut + 1).await?;
        let mut signals = Vec::with_capacity(decoded.len());
        let mut next_after = *after;
        let outcome = deliver_block(
            decoded,
            &mut next_after,
            &mut boundary,
            &mut signals,
            &mut closed,
        );
        // what was read before a bad frame still counts: the cursor
        // moved past it.
        live |= signals
            .iter()
            .any(|signal| matches!(signal, Signal::Event(e) if e.kind == TYPE_LIVE));
        if !signals.is_empty() {
            let flow = handle(signals).await;
            *after = next_after;
            if flow.is_break() {
                return Ok(Step::Done);
            }
        }
        outcome?;
        // a replay that ends in `close` is over at its `live` frame.
        if closed && (live || ended) {
            return Ok(Step::Done);
        }
        if ended {
            return Ok(Step::Reconnect);
        }
        if pending.capacity() > 64 << 10 && pending.len() < 4 << 10 {
            pending = Vec::from(pending.as_slice());
        }
    }
}

/// Hands the lines of one block to `signals`, moving `after` past each
/// persisted one, and notes in `closed` that the journal's `close` was
/// among them. The `close` is the journal's last record: what follows it
/// in the block, the `live` frame that ends a replay, is delivered too.
/// An error leaves in `signals` what was delivered before it.
fn deliver_block(
    decoded: Vec<Decoded>,
    after: &mut u64,
    boundary: &mut bool,
    signals: &mut Vec<Signal>,
    closed: &mut bool,
) -> Result<(), Error> {
    for line in decoded {
        let mut keep = |signal| {
            signals.push(signal);
            ControlFlow::Continue(())
        };
        if deliver_decoded(line, after, boundary, &mut keep)? {
            *closed = true;
        }
    }
    Ok(())
}

/// Decodes one block of whole NDJSON lines, as a follow does, and answers
/// its signals: `after` is the cursor, moved past each persisted event,
/// and a persisted event up to it is skipped. For tools and benchmarks
/// that hold a stream's bytes already.
pub fn decode_chunk(block: &[u8], after: &mut u64) -> Result<Vec<Signal>, Error> {
    let mut decoded = Vec::new();
    decode_lines(block, &mut decoded);
    let mut signals = Vec::with_capacity(decoded.len());
    let mut closed = false;
    deliver_block(decoded, after, &mut true, &mut signals, &mut closed)?;
    Ok(signals)
}

/// Consumes the complete lines, retaining the buffer for small live reads.
/// Large replay blocks transfer ownership to the blocking pool.
async fn decode_prefix(pending: &mut Vec<u8>, end: usize) -> Result<Vec<Decoded>, Error> {
    if end < PARALLEL_BYTES {
        let mut out = Vec::new();
        decode_lines(&pending[..end], &mut out);
        drop(pending.drain(..end));
        return Ok(out);
    }
    let tail = pending.split_off(end);
    let block = std::mem::replace(pending, tail);
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        decode_lines(&block, &mut out);
        out
    })
    .await
    .map_err(|error| Error::Io(std::io::Error::other(format!("decoding failed: {error}"))))
}

#[cfg(test)]
mod tests;

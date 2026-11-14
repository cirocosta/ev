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

use ev_protocol::Jitter;
use futures_util::FutureExt as _;
use tokio_util::sync::CancellationToken;

use crate::follow::{
    Backoff, Decoded, FIRST_DELAY, MAX_DELAY, PARALLEL_BYTES, decode_lines, deliver_decoded,
};
use crate::raw_follow::{HEAD_WAIT, IDLE_WAIT, network_error, refusal, timeout_error};
use crate::{Error, Signal, Transport};

/// Bytes of a stream one callback may gather from reads that were ready
/// together, so a replay arrives in blocks big enough to decode away from
/// the runtime's workers and one callback pays for many reads.
const GATHER: usize = 512 << 10;

/// How a connection attempt ended without an error.
enum Step {
    /// The follow is over: the session closed or the handler broke.
    Done,
    /// The connection ended; connect again.
    Reconnect,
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
    /// `404` is `code() == Some("not_found")`).
    pub async fn follow_batches<F, Fut>(
        &self,
        session: &str,
        after: u64,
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
        let mut after = after;
        let mut backoff = Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::new());
        loop {
            let attempt = self.stream_once(session, &mut after, &mut backoff, &mut handle);
            let result = tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                result = attempt => result,
            };
            let lost = match result {
                Ok(Step::Done) => return Ok(()),
                Ok(Step::Reconnect) => "event stream ended; reconnecting".to_owned(),
                Err(error) if error.code() == Some("cursor") => {
                    after = 0;
                    let flow = tokio::select! {
                        () = cancel.cancelled() => return Ok(()),
                        flow = handle(vec![Signal::Reset]) => flow,
                    };
                    if flow.is_break() {
                        return Ok(());
                    }
                    continue;
                }
                // what a retry can mend: the connection, a proxy's cut, a
                // stream that does not decode (it resumes from the cursor).
                Err(error @ (Error::Io(_) | Error::Decode(_))) => error.to_string(),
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
        let mut response = {
            // a permit while waiting for the head: see `CONNECTING`.
            let _permit = self.shared.connecting.acquire().await;
            tokio::time::timeout(HEAD_WAIT, request.send())
                .await
                .map_err(|_| timeout_error())?
                .map_err(network_error)?
        };
        if response.status() != reqwest::StatusCode::OK {
            return Err(refusal(response).await?);
        }
        backoff.reset();
        if handle(vec![Signal::Connected]).await.is_break() {
            return Ok(Step::Done);
        }
        // the replay may start at or before `after`, as a reconnect's
        // does: persisted events up to it are skipped.
        let mut boundary = true;
        let mut pending: Vec<u8> = Vec::new();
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
            let tail = pending.split_off(cut + 1);
            let block = std::mem::replace(&mut pending, tail);
            let decoded = decode_block(block).await?;
            let mut signals = Vec::with_capacity(decoded.len());
            let mut stop = false;
            let mut outcome = Ok(());
            for line in decoded {
                let mut keep = |signal| {
                    signals.push(signal);
                    ControlFlow::Continue(())
                };
                match deliver_decoded(line, after, &mut boundary, &mut keep) {
                    Ok(true) => {
                        stop = true;
                        break;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        outcome = Err(error);
                        break;
                    }
                }
            }
            // what was read before a bad frame still counts: the cursor
            // moved past it.
            if !signals.is_empty() && handle(signals).await.is_break() {
                return Ok(Step::Done);
            }
            outcome?;
            if stop {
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
}

/// Decodes a block of whole lines: where it lies when it is small, on the
/// blocking pool when it is large.
async fn decode_block(block: Vec<u8>) -> Result<Vec<Decoded>, Error> {
    if block.len() < PARALLEL_BYTES {
        let mut out = Vec::new();
        decode_lines(&block, &mut out);
        return Ok(out);
    }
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

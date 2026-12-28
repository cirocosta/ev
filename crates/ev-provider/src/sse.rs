use crate::{Error, cancelled};
use futures_util::StreamExt;
use std::sync::atomic::AtomicBool;

const LIMIT: usize = 8 << 20;
/// The most events in the stream of one answer. Some endpoints send one for
/// each token, and ev asks for as many as 131,072 tokens.
pub(crate) const MAX_EVENTS: usize = 1 << 20;
const BOM: &[u8] = b"\xef\xbb\xbf";
/// The JSON of one stream event. One that cannot be read fails the attempt:
/// skipping it could truncate text or damage a tool's arguments.
pub(crate) fn event(data: &[u8]) -> Result<serde_json::Value, Error> {
    serde_json::from_slice(data)
        .map_err(|_| Error::Transport("provider sent an unreadable stream event".into()))
}
pub(crate) async fn read(
    response: reqwest::Response,
    cancel: &AtomicBool,
    mut consume: impl FnMut(&[u8]) -> Result<bool, Error>,
) -> Result<(), Error> {
    let mut stream = response.bytes_stream();
    let mut pending = Vec::new();
    let mut event = Vec::new();
    // a line may end in CRLF, LF, or a bare CR; after a CR at the end of a
    // chunk, an LF that starts the next one belongs to the same line end.
    let mut skip_lf = false;
    let mut start_of_stream = true;
    // the unfinished line's bytes already searched, so a long line that
    // arrives in many chunks is scanned once.
    let mut searched = 0;
    let cancelled = cancelled(cancel);
    tokio::pin!(cancelled);
    loop {
        // a flag that consuming the last chunk set has no signal.
        crate::check_cancel(cancel)?;
        let chunk = tokio::select! {
            () = &mut cancelled => return Err(Error::Cancelled),
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = chunk else {
            return Err(Error::Transport(
                "provider stream ended before completion".into(),
            ));
        };
        pending.extend_from_slice(&chunk?);
        // the stream may begin with a byte order mark, possibly split.
        if start_of_stream {
            if pending.len() < BOM.len() && BOM.starts_with(&pending) {
                continue;
            }
            if pending.starts_with(BOM) {
                pending.drain(..BOM.len());
            }
            start_of_stream = false;
        }
        let mut start = 0;
        if skip_lf && !pending.is_empty() {
            if pending[0] == b'\n' {
                start = 1;
            }
            skip_lf = false;
        }
        while let Some(relative) = pending[start.max(searched)..]
            .iter()
            .position(|b| matches!(b, b'\n' | b'\r'))
        {
            let end = start.max(searched) + relative;
            searched = 0;
            let line = &pending[start..end];
            // a complete line counts too, not only the unfinished rest.
            if line.len() > LIMIT {
                return Err(Error::Protocol("provider line exceeds byte limit".into()));
            }
            if line.is_empty() {
                if !event.is_empty() {
                    if consume(&event[..event.len() - 1])? {
                        return Ok(());
                    }
                    event.clear();
                }
            } else if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                event.extend_from_slice(data);
                event.push(b'\n');
            }
            if event.len() > LIMIT {
                return Err(Error::Protocol("provider event exceeds byte limit".into()));
            }
            start = end + 1;
            if pending[end] == b'\r' {
                if start == pending.len() {
                    skip_lf = true;
                } else if pending[start] == b'\n' {
                    start += 1;
                }
            }
        }
        pending.drain(..start);
        searched = pending.len();
        if pending.len() > LIMIT {
            return Err(Error::Protocol("provider line exceeds byte limit".into()));
        }
    }
}

#[cfg(test)]
mod tests;

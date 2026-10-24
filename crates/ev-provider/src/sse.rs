use crate::{Error, cancelled};
use futures_util::StreamExt;
use std::sync::atomic::AtomicBool;

const LIMIT: usize = 8 << 20;
pub(crate) async fn read(
    response: reqwest::Response,
    cancel: &AtomicBool,
    mut consume: impl FnMut(&[u8]) -> Result<bool, Error>,
) -> Result<(), Error> {
    let mut stream = response.bytes_stream();
    let mut pending = Vec::new();
    let mut event = Vec::new();
    loop {
        let chunk = tokio::select! {
            () = cancelled(cancel) => return Err(Error::Cancelled),
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = chunk else {
            return Err(Error::Transport(
                "provider stream ended before completion".into(),
            ));
        };
        pending.extend_from_slice(&chunk?);
        let mut start = 0;
        while let Some(relative) = pending[start..].iter().position(|b| *b == b'\n') {
            let end = start + relative;
            let line = pending[start..end]
                .strip_suffix(b"\r")
                .unwrap_or(&pending[start..end]);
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
        }
        pending.drain(..start);
        if pending.len() > LIMIT {
            return Err(Error::Protocol("provider line exceeds byte limit".into()));
        }
    }
}

#[cfg(test)]
mod tests;

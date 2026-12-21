//! Bounded progress/result streams for prepared operations.
use crate::{Client, Error, HEAD_TIMEOUT, answer, http};
use serde::Deserialize;
use std::io::{BufRead, Read};
use std::ops::ControlFlow;
use std::time::Duration;

/// One line of a prepared-work stream: progress, then one result or error.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Frame<T> {
    Progress {
        #[serde(default)]
        message: String,
        /// The session, from a start that asked for it before its result.
        #[serde(default = "Option::default")]
        session: Option<T>,
    },
    Ping,
    /// The refusal an HTTP response would have carried, had the stream
    /// not already opened.
    Error {
        #[serde(default)]
        message: String,
        #[serde(default)]
        code: String,
        #[serde(default)]
        status: u16,
    },
    Result {
        result: Option<T>,
    },
}

const MAX_FRAME: usize = 256 << 10;

impl Client {
    /// Posts `body` to a route that streams progress frames before its
    /// result, bounding the whole attempt by `attempt`.
    pub(crate) fn post_stream(
        &self,
        path: &str,
        body: &[u8],
        attempt: Duration,
    ) -> Result<Box<dyn BufRead + Send>, Error> {
        let response = http::request_with_deadline(
            &self.endpoint,
            "POST",
            path,
            &self.id,
            Some(http::Body {
                content_type: "application/json",
                source: http::Source::Bytes(body),
                progress: &mut |_| {},
            }),
            (HEAD_TIMEOUT, Duration::from_secs(20)),
            Some(attempt),
        )?;
        if response.status != 200 {
            answer(response, path)?;
            return Err(Error::Decode(format!("{path}: missing response")));
        }
        Ok(response.body)
    }
}

/// Reads frames until one has what `ready` accepts: the result, or the
/// session a start recorded before it. A caller that waits for the result
/// refuses that one, as when it joins another client's early start. `id`
/// names the attempt in errors so it can be retried.
pub(crate) fn read_stream<T: serde::de::DeserializeOwned, R>(
    mut body: impl BufRead,
    id: &str,
    progress: &mut impl FnMut(Option<&str>) -> ControlFlow<()>,
    ready: impl Fn(Option<T>, &str) -> Result<R, Error>,
) -> Result<R, Error> {
    let mut line = Vec::new();
    loop {
        line.clear();
        body.by_ref()
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if line.len() > MAX_FRAME || !line.ends_with(b"\n") {
            return Err(Error::Decode(format!(
                "ambiguous result for {id}; retry the same request"
            )));
        }
        let frame = serde_json::from_slice(&line).map_err(|e| Error::Decode(e.to_string()))?;
        let message = match frame {
            Frame::Progress {
                session: session @ Some(_),
                message,
            } => match ready(session, id) {
                Ok(session) => return Ok(session),
                Err(_) => Some(message),
            },
            Frame::Progress { message, .. } => Some(message),
            Frame::Ping => None,
            Frame::Error {
                message,
                code,
                status,
            } => {
                // a frame without a status carries no refusal to branch on.
                return Err(if status == 0 {
                    Error::Invalid(message)
                } else {
                    Error::Refused {
                        status,
                        code,
                        text: message,
                        reason: None,
                    }
                });
            }
            Frame::Result { result } => return ready(result, id),
        };
        if progress(message.as_deref()).is_break() {
            return Err(Error::Invalid(format!(
                "attempt cancelled; retry the same request for {id}"
            )));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ready(value: Option<bool>, _: &str) -> Result<bool, Error> {
        value.ok_or_else(|| Error::Decode("missing result".into()))
    }
    #[test]
    fn stream_requires_bounded_complete_terminal_binding() {
        for bytes in [
            b"".to_vec(),
            b"{\"type\":\"ping\"}".to_vec(),
            vec![b'x'; MAX_FRAME + 1],
            b"{\"type\":\"result\"}\n".to_vec(),
            b"{\"type\":\"unknown\"}\n".to_vec(),
        ] {
            assert!(
                read_stream(
                    bytes.as_slice(),
                    "id",
                    &mut |_| ControlFlow::Continue(()),
                    ready
                )
                .is_err()
            );
        }
    }
    #[test]
    fn stream_progress_cancel_and_ready() {
        let bytes = b"{\"type\":\"ping\"}\n{\"type\":\"result\",\"result\":true}\n";
        assert!(
            read_stream(
                bytes.as_slice(),
                "id",
                &mut |_| ControlFlow::Continue(()),
                ready
            )
            .unwrap()
        );
        assert!(
            read_stream(
                bytes.as_slice(),
                "id",
                &mut |_| ControlFlow::Break(()),
                ready
            )
            .is_err()
        );
    }
}

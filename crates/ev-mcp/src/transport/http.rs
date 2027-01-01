//! A server that answers over HTTP, in one reply or an event stream.
use super::{Failure, oversized, replies_to, timed_out};
use crate::{MAX_MESSAGE, Result, check_cancel, err};
use serde_json::Value;
use std::{
    sync::atomic::AtomicBool,
    thread::{self, JoinHandle},
    time::Duration,
};

pub(super) struct Http {
    pub(super) client: reqwest::Client,
    /// Taken by the thread that ends the session, with its pooled
    /// connections.
    pub(super) runtime: Option<tokio::runtime::Runtime>,
    pub(super) endpoint: String,
    pub(super) session: Option<String>,
    pub(super) protocol: String,
    pub(super) headers: reqwest::header::HeaderMap,
    pub(super) closing: Option<JoinHandle<()>>,
}

/// Quote a matching JSON-RPC error from a 4xx or 5xx in call diagnostics.
/// Without a reply, a 404 for a named session means the server forgot it;
/// other 4xx statuses are refusals, and anything else is unknown.
pub(super) async fn refused(
    status: reqwest::StatusCode,
    response: &mut reqwest::Response,
    id: Option<u64>,
    named: bool,
    oauth_server: Option<&str>,
) -> Failure {
    let oauth_rejection = oauth_server.is_some() && status == reqwest::StatusCode::UNAUTHORIZED;
    let error = err(format!("MCP HTTP status {}", status.as_u16()));
    if (status.is_client_error() || status.is_server_error())
        && let Some(id) = id
    {
        match read_http_error_body(status, response, id).await {
            Ok(Some(reply)) => {
                return Failure::HttpErrorReply {
                    status,
                    reason: error,
                    reply,
                };
            }
            Err(()) if status != reqwest::StatusCode::UNAUTHORIZED => {
                return Failure::Unknown(error);
            }
            Ok(None) | Err(()) => {}
        }
    }
    // the spec answers a request naming an unknown session with a bare
    // 404; one carrying a JSON-RPC reply was answered above.
    if named && status == reqwest::StatusCode::NOT_FOUND {
        return Failure::Expired(err("MCP HTTP status 404 for the session"));
    }
    if named && status == reqwest::StatusCode::BAD_REQUEST {
        return Failure::MaybeExpired(error);
    }
    if oauth_rejection {
        Failure::Unauthorized {
            reason: err(error.to_string()),
            recovery: error,
        }
    } else if status.is_client_error() {
        Failure::Refused(error)
    } else {
        Failure::Unknown(error)
    }
}

pub(super) async fn read_http_error_body(
    status: reqwest::StatusCode,
    response: &mut reqwest::Response,
    id: u64,
) -> std::result::Result<Option<Value>, ()> {
    if !status.is_server_error() {
        return rpc_error_body(response, id).await;
    }
    let is_json = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
        return Ok(None);
    }
    // A stalled proxy body must not consume the operation timeout.
    tokio::time::timeout(Duration::from_secs(1), rpc_error_body(response, id))
        .await
        .map_err(|_| ())?
}

/// Distinguish an unreadable body from a complete body with no matching reply.
pub(super) async fn rpc_error_body(
    response: &mut reqwest::Response,
    id: u64,
) -> std::result::Result<Option<Value>, ()> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if bytes.len() + chunk.len() > 64 << 10 {
            return Err(());
        }
        bytes.extend_from_slice(&chunk);
    }
    let value: Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) if error.is_eof() && bytes.iter().any(|byte| !byte.is_ascii_whitespace()) => {
            return Err(());
        }
        Err(_) => return Ok(None),
    };
    Ok((value.get("id").and_then(Value::as_u64) == Some(id)
        && value["jsonrpc"] == "2.0"
        && value["error"].is_object())
    .then_some(value))
}

/// Read the reply to request `id`, from an event stream or a whole body.
pub(super) async fn read_reply(
    response: &mut reqwest::Response,
    id: u64,
    timeout: Duration,
) -> std::result::Result<Value, Failure> {
    let sse = response
        .headers()
        .get("Content-Type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.starts_with("text/event-stream"));
    let mut bytes = Vec::new();
    let mut events = EventDecoder::default();
    let mut received = 0usize;
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        if error.is_timeout() {
            timed_out(timeout)
        } else {
            err("MCP HTTP response interrupted")
        }
    })? {
        received += chunk.len();
        if received > MAX_MESSAGE {
            return Err(oversized().into());
        }
        if sse {
            if let Some(value) = events.push(&chunk, id)? {
                return Ok(value);
            }
        } else {
            bytes.extend_from_slice(&chunk);
        }
    }
    if sse {
        return Err(err("MCP event stream ended without response").into());
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| err("invalid MCP HTTP response"))?;
    if !replies_to(&value, id) {
        return Err(err("MCP response ID mismatch").into());
    }
    Ok(value)
}

impl Http {
    pub(super) fn send(
        &mut self,
        body: &Value,
        id: Option<u64>,
        timeout: Duration,
        cancel: &AtomicBool,
        oauth: Option<&str>,
    ) -> std::result::Result<Option<Value>, Failure> {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        let named = session.is_some();
        let protocol = self.protocol.clone();
        let client = self.client.clone();
        let headers = self.headers.clone();
        let runtime = self
            .runtime
            .as_ref()
            .ok_or_else(|| Failure::NotSent(err("MCP connection closed")))?;
        let outcome = runtime.block_on(async {
            let operation = async {
                let mut request = client
                    .post(endpoint)
                    .headers(headers)
                    .header("Accept", "application/json, text/event-stream")
                    .header("MCP-Protocol-Version", protocol)
                    .json(body)
                    .timeout(timeout);
                if let Some(session) = session {
                    request = request.header("Mcp-Session-Id", session);
                }
                let mut response = request.send().await.map_err(|error| {
                    if error.is_connect() {
                        Failure::NotSent(err("MCP HTTP connection failed"))
                    } else if error.is_timeout() {
                        timed_out(timeout).into()
                    } else {
                        err("MCP HTTP request failed").into()
                    }
                })?;
                let status = response.status();
                if !status.is_success() {
                    return Err(refused(status, &mut response, id, named, oauth).await);
                }
                let session = response
                    .headers()
                    .get("Mcp-Session-Id")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                // a notification has no reply to wait for, whatever the server sends.
                let Some(id) = id else {
                    return Ok((None, session));
                };
                let value = read_reply(&mut response, id, timeout).await?;
                Ok((Some(value), session))
            };
            tokio::pin!(operation);
            loop {
                tokio::select! {
                    result = &mut operation => return result,
                    () = tokio::time::sleep(Duration::from_millis(20)) => check_cancel(cancel)?,
                }
            }
        })?;
        if let Some(session) = outcome.1 {
            self.session = Some(session);
        }
        Ok(outcome.0)
    }
    /// Start a best-effort DELETE of the server's session, bounded by a
    /// second, so a server need not keep it until it expires. Servers
    /// without session ends answer 405; errors are ignored too.
    pub(super) fn end_session(&mut self) {
        if self.closing.is_some() || self.session.is_none() {
            return;
        }
        let (Some(session), Some(runtime)) = (self.session.take(), self.runtime.take()) else {
            return;
        };
        let request = self
            .client
            .delete(&self.endpoint)
            .headers(self.headers.clone())
            .header("MCP-Protocol-Version", &self.protocol)
            .header("Mcp-Session-Id", session)
            .timeout(Duration::from_secs(1));
        self.closing = thread::Builder::new()
            .name("ev-mcp-close".into())
            .spawn(move || {
                // send inside the runtime, which its timer needs.
                let _ = runtime.block_on(async move { request.send().await });
            })
            .ok();
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        self.end_session();
        if let Some(closing) = self.closing.take() {
            let _ = closing.join();
        }
    }
}

#[derive(Default)]
pub(super) struct EventDecoder {
    pub(super) buffer: Vec<u8>,
    pub(super) scan: usize,
}

impl EventDecoder {
    pub(super) fn push(&mut self, bytes: &[u8], id: u64) -> Result<Option<Value>> {
        if self.buffer.len() + bytes.len() > MAX_MESSAGE {
            return Err(err(format!("MCP event exceeds {} MiB", MAX_MESSAGE >> 20)));
        }
        self.buffer.extend_from_slice(bytes);
        let mut cursor = self.scan;
        let mut start = 0;
        while cursor < self.buffer.len() {
            let remaining = &self.buffer[cursor..];
            let delimiter = if remaining.starts_with(b"\r\n\r\n") {
                4
            } else if remaining.starts_with(b"\n\n") {
                2
            } else {
                0
            };
            if delimiter == 0 {
                cursor += 1;
                continue;
            }
            let event = std::str::from_utf8(&self.buffer[start..cursor])
                .map_err(|_| err("MCP event stream is not UTF-8"))?;
            let data = event
                .lines()
                .filter_map(|line| {
                    line.strip_prefix("data:")
                        .map(|value| value.strip_prefix(' ').unwrap_or(value))
                })
                .collect::<Vec<_>>()
                .join("\n");
            if let Ok(value) = serde_json::from_str::<Value>(&data)
                && replies_to(&value, id)
            {
                return Ok(Some(value));
            }
            cursor += delimiter;
            start = cursor;
        }
        if start > 0 {
            self.buffer.drain(..start);
        }
        self.scan = self.buffer.len().saturating_sub(3);
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sse_accepts_a_message_larger_than_two_mib() {
        let message = format!(
            "data: {}\n\n",
            json!({"jsonrpc":"2.0","id":7,"result":"x".repeat(3 << 20)})
        );
        let mut decoder = EventDecoder::default();
        assert!(decoder.push(message.as_bytes(), 7).unwrap().is_some());
    }

    #[test]
    fn sse_accepts_utf8_and_crlf_split_at_every_byte() {
        let message = format!(
            "event: message\r\ndata: {}\r\n\r\n",
            json!({"jsonrpc":"2.0","id":7,"result":{"text":"é日本語"}})
        );
        let mut decoder = EventDecoder::default();
        let mut result = None;
        for byte in message.bytes() {
            if let Some(value) = decoder.push(&[byte], 7).unwrap() {
                result = Some(value);
            }
        }
        assert_eq!(result.unwrap()["result"]["text"], "é日本語");
    }
    #[test]
    fn sse_skips_junk_notifications_and_other_response_ids() {
        let mut decoder = EventDecoder::default();
        let bytes = format!(
            "data: not json\n\ndata: {}\n\ndata: {}\n\ndata: {}\n\n",
            json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"}),
            json!({"jsonrpc":"2.0","id":2,"result":{}}),
            json!({"jsonrpc":"2.0","id":3,"result":{"ok":true}})
        );
        assert_eq!(
            decoder.push(bytes.as_bytes(), 3).unwrap().unwrap()["result"]["ok"],
            true
        );
    }
    #[test]
    fn sse_does_not_take_a_server_request_for_the_reply() {
        let mut decoder = EventDecoder::default();
        // each side numbers its own requests, so the ids can be equal.
        let bytes = format!(
            "data: {}\n\ndata: {}\n\n",
            json!({"jsonrpc":"2.0","id":3,"method":"ping"}),
            json!({"jsonrpc":"2.0","id":3,"result":{"ok":true}})
        );
        assert_eq!(
            decoder.push(bytes.as_bytes(), 3).unwrap().unwrap()["result"]["ok"],
            true
        );
    }
}

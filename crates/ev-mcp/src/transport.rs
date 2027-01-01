use crate::{Config, Entry, Error, MAX_MESSAGE, Result, check_cancel, err, oauth::Auth};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{atomic::AtomicBool, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

mod http;
mod stdio;

use http::Http;
use stdio::{CANCEL_RECHECK, Process, STDIO_CLOSED};

/// How far a failed call got, which decides what its error may claim.
pub(crate) enum Failure {
    NotSent(Error),
    /// The server rejected the request without running the call.
    Refused(Error),
    /// A JSON-RPC reply may follow partial effects.
    Reported {
        reason: Error,
        retire: bool,
    },
    Unauthorized {
        reason: Error,
        recovery: Error,
    },
    /// Discovery uses the safe status error; calls may quote the reply.
    HttpErrorReply {
        status: reqwest::StatusCode,
        reason: Error,
        reply: Value,
    },
    Unknown(Error),
    /// An HTTP server no longer knows the session the request named, so it
    /// ran nothing; the connection can initialize again.
    Expired(Error),
    /// A 400 to a request that named a session, which some servers answer
    /// for one they don't know; it may as well be about the request.
    MaybeExpired(Error),
}
impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self::Unknown(error)
    }
}
impl From<Failure> for Error {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::NotSent(error)
            | Failure::Refused(error)
            | Failure::Unauthorized {
                recovery: error, ..
            }
            | Failure::HttpErrorReply { reason: error, .. }
            | Failure::Unknown(error)
            | Failure::Expired(error)
            | Failure::MaybeExpired(error)
            | Failure::Reported { reason: error, .. } => error,
        }
    }
}
pub(crate) struct Connection {
    transport: Transport,
    next: u64,
    pub dirty: bool,
    pub auth_rejected: bool,
    /// Whether the last listing of its tools failed.
    pub unlisted: bool,
    binding: Binding,
}
struct Binding {
    config: Config,
    entry: Entry,
    environment: BTreeMap<String, String>,
    login_id: Option<String>,
    refresh_token: String,
}
impl Binding {
    fn oauth_server(&self) -> Option<&str> {
        self.entry
            .server
            .oauth
            .as_ref()
            .map(|_| self.entry.name.as_str())
    }
}
enum Transport {
    Stdio(Process),
    Http(Http),
}

impl Connection {
    pub fn connect(
        config: &Config,
        entry: &Entry,
        workspace: &Path,
        environment: &BTreeMap<String, String>,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        check_cancel(cancel)?;
        config.revalidate(entry)?;
        let transport = if entry.transport == "stdio" {
            Transport::Stdio(Process::spawn(entry, workspace, environment)?)
        } else {
            let client = reqwest::Client::builder()
                .no_proxy()
                .retry(reqwest::retry::never())
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(entry.server.startup_timeout())
                .build()
                .map_err(|_| err("MCP HTTP transport unavailable"))?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            Transport::Http(Http {
                client,
                runtime: Some(runtime),
                endpoint: entry.server.url.clone(),
                session: None,
                protocol: "2025-03-26".into(),
                headers: reqwest::header::HeaderMap::new(),
                closing: None,
            })
        };
        let mut connection = Self {
            transport,
            next: 0,
            dirty: false,
            auth_rejected: false,
            unlisted: false,
            binding: Binding {
                config: config.clone(),
                entry: entry.clone(),
                environment: environment.clone(),
                login_id: None,
                refresh_token: String::new(),
            },
        };
        connection.initialize(cancel)?;
        Ok(connection)
    }
    /// Whether a stdio server's process has exited, or can answer nothing
    /// more: its output can end under a wrapper that lives on.
    pub fn exited(&mut self) -> bool {
        let Transport::Stdio(process) = &mut self.transport else {
            return false;
        };
        if process.reader.as_ref().is_some_and(JoinHandle::is_finished) {
            return true;
        }
        process
            .child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))))
    }
    /// Open the MCP session: initialize, then confirm it.
    fn initialize(&mut self, cancel: &AtomicBool) -> Result<()> {
        let timeout = self.binding.entry.server.startup_timeout();
        let result = self.request("initialize", json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"ev","version":"1"}}), timeout, cancel)?;
        let version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .ok_or_else(|| err("MCP initialize omitted protocol version"))?;
        if !matches!(
            version,
            "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
        ) {
            return Err(err("MCP server selected unsupported protocol version"));
        }
        if let Transport::Http(http) = &mut self.transport {
            http.protocol = version.into();
        }
        self.notify("notifications/initialized", json!({}), timeout, cancel)
    }
    /// Open a new session in place of one the server forgot, keeping the
    /// old one if that fails: a proxy's brief 404 must not end a session
    /// the server still has.
    fn initialize_again(&mut self, cancel: &AtomicBool) -> Result<()> {
        let Transport::Http(http) = &mut self.transport else {
            return Err(err("MCP session expired"));
        };
        let old = http.session.take();
        let opened = self.initialize(cancel);
        if opened.is_err()
            && let Transport::Http(http) = &mut self.transport
        {
            http.session = old;
        }
        opened
    }
    /// A request whose error may reach health, so it omits what the server
    /// wrote in a JSON-RPC error.
    pub fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let named = matches!(&self.transport, Transport::Http(http) if http.session.is_some());
        let reply = match self.exchange(method, params.clone(), timeout, cancel) {
            // a first listing is safe to repeat in a new session; a call is
            // not, and a later page's cursor belongs to the old session.
            Err(
                Failure::Expired(_)
                | Failure::MaybeExpired(_)
                | Failure::HttpErrorReply {
                    status: reqwest::StatusCode::BAD_REQUEST,
                    ..
                },
            ) if named && method == "tools/list" && params.get("cursor").is_none() => {
                self.initialize_again(cancel)?;
                self.exchange(method, params, timeout, cancel)?
            }
            reply => reply?,
        };
        rpc_result(reply)
    }
    pub fn call(
        &mut self,
        params: Value,
        checks_output: bool,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> std::result::Result<Value, Failure> {
        let sent_session = match &self.transport {
            Transport::Http(http) => http.session.clone(),
            Transport::Stdio(_) => None,
        };
        let (mut reply, status, status_reason) =
            match self.exchange("tools/call", params, timeout, cancel) {
                Ok(reply) => (reply, None, None),
                Err(Failure::HttpErrorReply {
                    status,
                    reason,
                    reply,
                }) => (reply, Some(status), Some(reason)),
                Err(Failure::Expired(_)) => {
                    return Err(Failure::NotSent(err("the MCP session expired")));
                }
                Err(failure) => return Err(failure),
            };
        let secrets = self.secrets(sent_session.as_deref());
        if let Some(error) = reply.get_mut("error").and_then(Value::as_object_mut) {
            for field in ["message", "data"] {
                if let Some(value) = error.get_mut(field) {
                    redact(value, &secrets);
                }
            }
        }
        let unauthorized = status == Some(reqwest::StatusCode::UNAUTHORIZED);
        let oauth_rejection = unauthorized && self.binding.oauth_server().is_some();
        let recovery = status_reason.as_ref().filter(|_| oauth_rejection);
        if let Some((code, reason)) = rpc_error(&reply, status, recovery) {
            let reason = err(reason);
            if oauth_rejection {
                return Err(Failure::Unauthorized {
                    reason,
                    recovery: status_reason.expect("HTTP status reason"),
                });
            }
            let server_error = status.is_some_and(|status| status.is_server_error());
            // Some servers report output validation as InvalidParams after running the tool.
            let refused =
                matches!(code, -32700 | -32601..=-32600) || (code == -32602 && !checks_output);
            // an unauthorized call never ran, whatever its code says.
            return Err(if unauthorized || (refused && !server_error) {
                Failure::Refused(reason)
            } else {
                Failure::Reported {
                    reason,
                    retire: server_error,
                }
            });
        }
        let mut result = rpc_result(reply)?;
        if result["isError"] == true {
            if let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) {
                for item in content {
                    redact_content(item, &secrets);
                    if let Some(resource) = item.get_mut("resource") {
                        redact_content(resource, &secrets);
                    }
                }
            }
            if let Some(data) = result.get_mut("structuredContent") {
                redact(data, &secrets);
            }
        }
        Ok(result)
    }
    /// What a reply must not show of this connection, the longest first so
    /// that none leaves a part of another.
    fn secrets<'a>(&'a self, sent_session: Option<&'a str>) -> Vec<&'a str> {
        let Transport::Http(http) = &self.transport else {
            return Vec::new();
        };
        let header = |name: &str| {
            http.headers
                .get(name)
                .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        };
        let mut secrets = Vec::new();
        if let Some(auth) = header("authorization") {
            secrets.push(auth);
            secrets.extend(
                auth.split_once(' ')
                    .map(|(_, credential)| credential.trim()),
            );
        }
        let configured = self.binding.entry.server.header_env.keys();
        secrets.extend(configured.filter_map(|name| header(name)));
        secrets.push(&self.binding.refresh_token);
        secrets.extend(sent_session);
        secrets.retain(|secret| secret.chars().count() >= 8);
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        secrets
    }
    /// Send a request and return the whole reply bearing its id.
    fn exchange(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> std::result::Result<Value, Failure> {
        self.authorize(cancel).map_err(Failure::NotSent)?;
        self.next += 1;
        let id = self.next;
        let mut request = json!({"jsonrpc":"2.0","id":id,"method":method});
        request["params"] = params;
        let deadline = Instant::now() + timeout;
        match &mut self.transport {
            Transport::Stdio(process) => {
                // the line ends with the last byte, so a failed write ends no line.
                process
                    .send(&request, deadline, cancel)
                    .map_err(Failure::NotSent)?;
                loop {
                    check_cancel(cancel)?;
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(timed_out(timeout).into());
                    }
                    let value = match process.receiver.recv_timeout(remaining.min(CANCEL_RECHECK)) {
                        Ok(value) => value?,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => return Err(err(STDIO_CLOSED).into()),
                    };
                    if value.get("method").and_then(Value::as_str)
                        == Some("notifications/tools/list_changed")
                    {
                        self.dirty = true;
                    }
                    if replies_to(&value, id) {
                        return Ok(value);
                    }
                    if value.get("method").is_some() && value.get("id").is_some() {
                        reply_to_server(process, &value, deadline, cancel)?;
                    }
                }
            }
            Transport::Http(http) => {
                let oauth = self.binding.oauth_server();
                let reply = http.send(&request, Some(id), timeout, cancel, oauth);
                match reply {
                    Err(
                        failure @ (Failure::Unauthorized { .. }
                        | Failure::HttpErrorReply {
                            status: reqwest::StatusCode::UNAUTHORIZED,
                            ..
                        }),
                    ) if oauth.is_some() => Err(self.oauth_rejection(failure, cancel)),
                    reply => Ok(reply?.ok_or_else(|| err("MCP request returned no response"))?),
                }
            }
        }
    }
    fn notify(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<()> {
        self.authorize(cancel)?;
        let mut message = json!({"jsonrpc":"2.0","method":method});
        message["params"] = params;
        match &mut self.transport {
            Transport::Stdio(process) => process.send(&message, Instant::now() + timeout, cancel),
            Transport::Http(http) => {
                match http.send(&message, None, timeout, cancel, self.binding.oauth_server()) {
                    Err(failure @ Failure::Unauthorized { .. }) => {
                        Err(self.oauth_rejection(failure, cancel).into())
                    }
                    result => {
                        result?;
                        Ok(())
                    }
                }
            }
        }
    }
    /// Ask the server to exit without waiting, so a caller closing several
    /// connections lets their grace periods overlap before dropping them.
    pub fn terminate(&mut self) {
        match &mut self.transport {
            Transport::Stdio(process) => process.terminate(),
            Transport::Http(http) => http.end_session(),
        }
    }
    pub fn pending_notifications(&mut self, cancel: &AtomicBool) -> Result<()> {
        if let Transport::Stdio(process) = &mut self.transport {
            for _ in 0..32 {
                let value = match process.receiver.try_recv() {
                    Ok(value) => value?,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        return Err(err(STDIO_CLOSED));
                    }
                };
                if value["method"].as_str() == Some("notifications/tools/list_changed") {
                    self.dirty = true;
                }
                if value.get("method").is_some() && value.get("id").is_some() {
                    reply_to_server(
                        process,
                        &value,
                        Instant::now() + Duration::from_secs(1),
                        cancel,
                    )?;
                }
            }
        }
        Ok(())
    }
    fn oauth_rejection(&mut self, failure: Failure, cancel: &AtomicBool) -> Failure {
        self.auth_rejected = true;
        let Transport::Http(http) = &self.transport else {
            return failure;
        };
        let sign_in = || format!("run ev mcp auth {}", self.binding.entry.name);
        let guidance = http
            .headers
            .get(reqwest::header::AUTHORIZATION)
            .and_then(|header| header.to_str().ok()?.strip_prefix("Bearer "))
            .map(|token| {
                Auth {
                    config: self.binding.config.clone(),
                    environment: self.binding.environment.clone(),
                }
                .rejection_guidance(
                    &self.binding.entry,
                    self.binding.login_id.as_deref(),
                    token,
                    cancel,
                )
            });
        let guidance = match guidance {
            Some(Ok("")) | None => sign_in(),
            Some(Ok(guidance)) => guidance.into(),
            Some(Err(cause)) => format!(
                "could not schedule MCP OAuth refresh: {cause}; {}",
                sign_in()
            ),
        };
        let recovery = err(format!("MCP HTTP status 401; {guidance}"));
        match failure {
            Failure::HttpErrorReply { status, reply, .. } => Failure::HttpErrorReply {
                status,
                reason: recovery,
                reply,
            },
            _ => Failure::Unauthorized {
                reason: err(recovery.to_string()),
                recovery,
            },
        }
    }
    fn authorize(&mut self, cancel: &AtomicBool) -> Result<()> {
        check_cancel(cancel)?;
        self.binding.config.revalidate(&self.binding.entry)?;
        let mut headers = self
            .binding
            .entry
            .server
            .headers(&self.binding.environment)?;
        if self.binding.entry.server.oauth.is_some() {
            let credential = Auth {
                config: self.binding.config.clone(),
                environment: self.binding.environment.clone(),
            }
            .credentials(
                &self.binding.entry,
                self.binding.login_id.as_deref(),
                cancel,
            )
            .inspect_err(|_| self.auth_rejected = true)?;
            self.binding.login_id = Some(credential.login_id);
            self.binding.refresh_token = credential.refresh_token;
            headers.insert(
                reqwest::header::AUTHORIZATION,
                format!("Bearer {}", credential.token)
                    .parse()
                    .map_err(|_| err("invalid MCP OAuth credential"))?,
            );
        }
        if headers
            .iter()
            .map(|(name, value)| name.as_str().len() + value.as_bytes().len())
            .sum::<usize>()
            > 64 << 10
        {
            return Err(err("MCP headers exceed 64 KiB"));
        }
        self.binding.config.revalidate(&self.binding.entry)?;
        if let Transport::Http(http) = &mut self.transport {
            http.headers = headers;
        }
        Ok(())
    }
}
/// Whether `value` is the reply to request `id`. The server numbers its own
/// requests, so one of them can carry the same id.
fn replies_to(value: &Value, id: u64) -> bool {
    value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
}
fn reply_to_server(
    process: &mut Process,
    request: &Value,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<()> {
    let reply = if request["method"].as_str() == Some("ping") {
        json!({"jsonrpc":"2.0","id":request["id"],"result":{}})
    } else {
        json!({"jsonrpc":"2.0","id":request["id"],"error":{"code":-32601,"message":"server-initiated requests are not supported"}})
    };
    process.send(&reply, deadline, cancel)
}
fn oversized() -> crate::Error {
    err(format!("MCP response exceeds {} MiB", MAX_MESSAGE >> 20))
}

fn timed_out(timeout: Duration) -> Error {
    err(format!(
        "MCP operation timed out after {} ms",
        timeout.as_millis()
    ))
}
// keep the content type and encoded data intact while filtering the
// fields displayed in error messages, including embedded resources.
fn redact_content(item: &mut Value, secrets: &[&str]) {
    for key in ["text", "uri", "name", "mimeType"] {
        if let Some(value) = item.get_mut(key) {
            redact(value, secrets);
        }
    }
}
fn redact(value: &mut Value, secrets: &[&str]) {
    if secrets.is_empty() {
        return;
    }
    match value {
        Value::String(text) => redact_text(text, secrets),
        Value::Array(items) => items.iter_mut().for_each(|item| redact(item, secrets)),
        Value::Object(fields) => {
            for (mut key, mut value) in std::mem::take(fields) {
                redact_text(&mut key, secrets);
                redact(&mut value, secrets);
                fields.insert(key, value);
            }
        }
        Value::Number(number) if secrets.contains(&number.to_string().as_str()) => {
            *value = Value::Null;
        }
        _ => {}
    }
}
fn redact_text(text: &mut String, secrets: &[&str]) {
    for secret in secrets {
        if text.contains(secret) {
            *text = text.replace(secret, "[redacted]");
        }
    }
    // replacements can introduce a match across substring boundaries.
    if secrets.iter().any(|secret| text.contains(secret)) {
        text.clear();
    }
}
fn bounded(text: &str, bytes: usize) -> String {
    if text.len() <= bytes {
        return text.into();
    }
    format!("{}… [truncated]", &text[..text.floor_char_boundary(bytes)])
}
fn rpc_error(
    value: &Value,
    status: Option<reqwest::StatusCode>,
    recovery: Option<&Error>,
) -> Option<(i64, String)> {
    use std::fmt::Write as _;

    if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return None;
    }
    let error = value.get("error").filter(|e| e.is_object())?;
    let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
    let reason = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("no reason given");
    let mut text = format!("JSON-RPC error {code}: ");
    // The server's message is already redacted. Keep local guidance outside its bound.
    if let Some(recovery) = recovery {
        let recovery = recovery.to_string();
        let _ = write!(
            text,
            "{}: ",
            recovery.strip_prefix("MCP ").unwrap_or(&recovery)
        );
    }
    text.push_str(&bounded(reason, 1024));
    if let Some(status) = status.filter(|_| recovery.is_none()) {
        let _ = write!(text, " (HTTP {})", status.as_u16());
    }
    if let Some(data) = error.get("data") {
        let _ = write!(text, "; data: {}", bounded(&data.to_string(), 4096));
    }
    Some((code, text))
}
fn rpc_result(mut value: Value) -> Result<Value> {
    if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return Err(err("invalid MCP JSON-RPC response"));
    }
    if value.get("error").is_some() {
        return Err(err("MCP server returned a protocol error"));
    }
    value
        .as_object_mut()
        .and_then(|value| value.remove("result"))
        .ok_or_else(|| err("MCP response omitted result"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_rpc_error_bounds_message_and_data_at_utf8_boundaries() {
        let reply = |error: Value| json!({"jsonrpc":"2.0","id":1,"error":error});
        let long = reply(json!({"code":-32603,"message":"é".repeat(2000),"data":"é".repeat(3000)}));
        assert_eq!(
            rpc_error(&long, None, None).unwrap().1,
            format!(
                "JSON-RPC error -32603: {}… [truncated]; data: \"{}… [truncated]",
                "é".repeat(512),
                "é".repeat(2047)
            )
        );
        assert_eq!(rpc_error(&reply(Value::Null), None, None), None);
    }
}

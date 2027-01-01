use crate::{Config, Entry, Error, MAX_MESSAGE, Result, check_cancel, err, oauth::Auth};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use serde_json::{Value, json};
use std::os::fd::AsFd;
#[cfg(unix)]
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::{
    collections::BTreeMap,
    io::{PipeReader, PipeWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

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
struct Process {
    child: Option<Child>,
    input: Option<ChildStdin>,
    receiver: mpsc::Receiver<Result<Value>>,
    reader: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    /// Wakes the reader for a stop; see [`stop_reader`].
    wake: PipeWriter,
    /// When the group was asked to exit; its grace period ends 50 ms later.
    terminated: Option<Instant>,
}
struct Http {
    client: reqwest::Client,
    /// Taken by the thread that ends the session, with its pooled
    /// connections.
    runtime: Option<tokio::runtime::Runtime>,
    endpoint: String,
    session: Option<String>,
    protocol: String,
    headers: reqwest::header::HeaderMap,
    closing: Option<JoinHandle<()>>,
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
        let mut secrets = Vec::new();
        if let Transport::Http(http) = &self.transport {
            let header = |name: &str| {
                http.headers
                    .get(name)
                    .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
            };
            if let Some(auth) = header("authorization") {
                secrets.push(auth);
                secrets.extend(
                    auth.split_once(' ')
                        .map(|(_, credential)| credential.trim()),
                );
            }
            secrets.extend(
                self.binding
                    .entry
                    .server
                    .header_env
                    .keys()
                    .filter_map(|name| header(name)),
            );
            secrets.push(&self.binding.refresh_token);
            secrets.extend(sent_session.as_deref());
            secrets.retain(|secret| secret.chars().count() >= 8);
            secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
            secrets.dedup();
        }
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
            let server_error = status.is_some_and(|status| status.is_server_error());
            // an unauthorized call never ran, whatever its code says.
            return Err(if unauthorized {
                if oauth_rejection {
                    Failure::Unauthorized {
                        reason,
                        recovery: status_reason.expect("HTTP status reason"),
                    }
                } else {
                    Failure::Refused(reason)
                }
            // Some servers report output validation as InvalidParams after running the tool.
            } else if !server_error
                && (matches!(code, -32700 | -32601..=-32600) || (code == -32602 && !checks_output))
            {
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
/// Quote a matching JSON-RPC error from a 4xx or 5xx in call diagnostics.
/// Without a reply, a 404 for a named session means the server forgot it;
/// other 4xx statuses are refusals, and anything else is unknown.
async fn refused(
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
async fn read_http_error_body(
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
async fn rpc_error_body(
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
/// How often a stdio wait checks again for a cancel flag, which has no
/// wake of its own.
const CANCEL_RECHECK: Duration = Duration::from_millis(25);
/// Where a stdio server's reason for exiting can be read.
const STDIO_CLOSED: &str = "MCP stdio connection closed or the server exited; its stderr goes to the ev server's stderr (server.log when ev started it)";
/// Held while a server starts. macOS cannot create a pipe that is already
/// closed on exec: a server started in between would hold this one's output
/// open, and ev would wait for a server that has exited.
static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());
impl Process {
    fn spawn(
        entry: &Entry,
        workspace: &Path,
        environment: &BTreeMap<String, String>,
    ) -> Result<Self> {
        let mut env = environment.clone();
        env.extend(entry.server.env.clone());
        let command = resolve_command(&entry.server.command, workspace, &env)?;
        let mut cmd = Command::new(command);
        cmd.args(&entry.server.args)
            .current_dir(workspace)
            .env_clear()
            .envs(&env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // the server's own account of a failure belongs in ev's log, not
            // in a reply the model reads, where it could carry a secret.
            .stderr(Stdio::inherit());
        #[cfg(unix)]
        cmd.process_group(0);
        let spawning = SPAWNING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (woken, wake) = std::io::pipe()?;
        let child = cmd
            .spawn()
            .map_err(|_| err("MCP command could not be started"))?;
        drop(spawning);
        let (sender, receiver) = mpsc::sync_channel(16);
        let mut process = Self {
            child: Some(child),
            input: None,
            receiver,
            reader: None,
            stop: Arc::new(AtomicBool::new(false)),
            wake,
            terminated: None,
        };
        process.input = Some(
            process
                .child
                .as_mut()
                .expect("owned MCP child")
                .stdin
                .take()
                .ok_or_else(|| err("MCP command stdin unavailable"))?,
        );
        let output = process
            .child
            .as_mut()
            .expect("owned MCP child")
            .stdout
            .take()
            .ok_or_else(|| err("MCP command stdout unavailable"))?;
        #[cfg(unix)]
        {
            use nix::fcntl::{FcntlArg, OFlag, fcntl};
            fcntl(
                process.input.as_ref().expect("owned MCP stdin"),
                FcntlArg::F_SETFL(OFlag::O_NONBLOCK),
            )
            .map_err(|_| err("MCP stdin setup failed"))?;
            fcntl(&output, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))
                .map_err(|_| err("MCP stdout setup failed"))?;
        }
        let stop_reader = Arc::clone(&process.stop);
        let reader = thread::Builder::new()
            .name("ev-mcp-read".into())
            .spawn(move || read_stdio(output, &woken, &sender, &stop_reader))?;
        process.reader = Some(reader);
        Ok(process)
    }

    fn send(&mut self, value: &Value, deadline: Instant, cancel: &AtomicBool) -> Result<()> {
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_MESSAGE {
            return Err(err(format!(
                "MCP request exceeds {} MiB",
                MAX_MESSAGE >> 20
            )));
        }
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| err("MCP connection closed"))?;
        let mut remaining = bytes.as_slice();
        while !remaining.is_empty() {
            check_cancel(cancel)?;
            if Instant::now() >= deadline {
                return Err(err("MCP write timed out"));
            }
            match input.write(remaining) {
                Ok(0) => return Err(err("MCP short write")),
                Ok(n) => remaining = &remaining[n..],
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    // the server reading or exiting wakes the wait.
                    let wait = deadline
                        .saturating_duration_since(Instant::now())
                        .min(CANCEL_RECHECK);
                    let mut ready = [PollFd::new(input.as_fd(), PollFlags::POLLOUT)];
                    let millis =
                        u8::try_from(wait.as_nanos().div_ceil(1_000_000)).unwrap_or(u8::MAX);
                    let _ = poll(&mut ready, millis);
                }
                // a server that exited closes its stdin: say where it said why.
                Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {
                    return Err(err(STDIO_CLOSED));
                }
                Err(_) => return Err(err("MCP stdio write failed")),
            }
        }
        Ok(())
    }
}
/// Tell a stdio reader to stop.
fn stop_reader(stop: &AtomicBool, wake: &PipeWriter) {
    stop.store(true, Ordering::Release);
    // the flag is the truth; the byte wakes a reader asleep on a quiet
    // server. the write can fail only once the reader is gone.
    let _ = (&*wake).write(&[0]);
}
/// The frame memory a quiet server keeps for its next message.
const KEPT_FRAME: usize = 1 << 20;
/// Read a stdio server's messages until its output ends, the receiver
/// goes or [`stop_reader`] is called. Output and the wake end the reader's
/// sleep, so a quiet server costs no wakeups.
fn read_stdio(
    mut output: std::process::ChildStdout,
    woken: &PipeReader,
    sender: &mpsc::SyncSender<Result<Value>>,
    stop_reader: &AtomicBool,
) {
    let mut frame = Vec::new();
    let mut chunk = [0u8; 8192];
    while !stop_reader.load(Ordering::Acquire) {
        match output.read(&mut chunk) {
            Ok(0) => {
                let _ = sender.try_send(Err(err(STDIO_CLOSED)));
                break;
            }
            Ok(n) => {
                for byte in &chunk[..n] {
                    if *byte == b'\n' {
                        let parsed = serde_json::from_slice::<Value>(&frame);
                        frame.clear();
                        // one large reply does not hold its memory for good.
                        frame.shrink_to(KEPT_FRAME);
                        // a stray line does not disturb the framing around it.
                        let Ok(value) = parsed else { continue };
                        // a full queue drains as calls read it; the
                        // process drops the receiver before it joins.
                        if sender.send(Ok(value)).is_err() {
                            return;
                        }
                    } else {
                        frame.push(*byte);
                        if frame.len() > MAX_MESSAGE {
                            let _ = sender.try_send(Err(err(format!(
                                "MCP response exceeds {} MiB",
                                MAX_MESSAGE >> 20
                            ))));
                            return;
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // the wake stays readable, so the stop check follows at once.
                let mut ready = [
                    PollFd::new(output.as_fd(), PollFlags::POLLIN),
                    PollFd::new(woken.as_fd(), PollFlags::POLLIN),
                ];
                let _ = poll(&mut ready, PollTimeout::NONE);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => {
                let _ = sender.try_send(Err(err("MCP stdio read failed")));
                break;
            }
        }
    }
}
impl Process {
    fn group(child: &Child) -> Option<nix::unistd::Pid> {
        i32::try_from(child.id())
            .ok()
            .map(nix::unistd::Pid::from_raw)
    }
    fn terminate(&mut self) {
        if self.terminated.is_some() {
            return;
        }
        self.terminated = Some(Instant::now());
        stop_reader(&self.stop, &self.wake);
        self.input.take();
        if let Some(group) = self.child.as_ref().and_then(Self::group) {
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGTERM);
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
        let Some(mut child) = self.child.take() else {
            return;
        };
        let group = Self::group(&child);
        let grace = self.terminated.expect("terminated above") + Duration::from_millis(50);
        thread::sleep(grace.saturating_duration_since(Instant::now()));
        // signal while the unreaped leader still anchors group ownership.
        if let Some(group) = group {
            let _ = nix::sys::signal::killpg(group, nix::sys::signal::Signal::SIGKILL);
        }
        let _ = child.kill();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut reaped = false;
        while Instant::now() < deadline {
            match child.try_wait() {
                Ok(Some(_)) => {
                    reaped = true;
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                Err(_) => break,
            }
        }
        if !reaped {
            // a kernel-stuck child remains owned until it can be reaped.
            let _ = thread::Builder::new()
                .name("ev-mcp-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                });
        }
        // a reader blocked on a full queue ends with the receiver.
        drop(std::mem::replace(
            &mut self.receiver,
            mpsc::sync_channel(0).1,
        ));
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}
pub(crate) fn resolve_command(
    command: &str,
    workspace: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<PathBuf> {
    if command.contains(std::path::MAIN_SEPARATOR) {
        return Ok(PathBuf::from(command));
    }
    for entry in std::env::split_paths(environment.get("PATH").map_or("", String::as_str)) {
        if entry.as_os_str().is_empty() || entry == Path::new(".") {
            continue;
        }
        let base = if entry.is_absolute() {
            entry
        } else {
            workspace.join(entry)
        };
        let candidate = base.join(command);
        if let Ok(meta) = candidate.metadata() {
            #[cfg(unix)]
            let executable = meta.permissions().mode() & 0o111 != 0;
            #[cfg(not(unix))]
            let executable = true;
            if meta.is_file() && executable {
                return Ok(candidate);
            }
        }
    }
    Err(err("MCP command not found on the session PATH"))
}
impl Http {
    fn send(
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
                        return Err(
                            err(format!("MCP response exceeds {} MiB", MAX_MESSAGE >> 20)).into(),
                        );
                    }
                    if sse {
                        if let Some(value) = events.push(&chunk, id)? {
                            return Ok((Some(value), session));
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
    fn end_session(&mut self) {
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
struct EventDecoder {
    buffer: Vec<u8>,
    scan: usize,
}
impl EventDecoder {
    fn push(&mut self, bytes: &[u8], id: u64) -> Result<Option<Value>> {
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
mod stream_tests {
    use super::*;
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
    /// A stdio reader of `script`'s output on a thread of its own, with
    /// room for `queue` messages, and the thread's `/proc` status file.
    struct TracedReader {
        child: Child,
        receiver: mpsc::Receiver<Result<Value>>,
        // the stop and its wake are read by the linux-only tests; elsewhere
        // holding the writer still keeps the reader's wake pipe open.
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        stop: Arc<AtomicBool>,
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        wake: PipeWriter,
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        status: PathBuf,
        thread: JoinHandle<()>,
    }
    fn traced_reader(script: &str, queue: usize) -> TracedReader {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        let mut child = Command::new("/bin/sh")
            .args(["-c", script])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = child.stdout.take().unwrap();
        fcntl(&output, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).unwrap();
        let (sender, receiver) = mpsc::sync_channel(queue);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let (woken, wake) = std::io::pipe().unwrap();
        let (task, named) = mpsc::channel();
        let thread = thread::spawn(move || {
            // only linux has the link; elsewhere no test reads the status.
            task.send(std::fs::read_link("/proc/thread-self").unwrap_or_default())
                .unwrap();
            read_stdio(output, &woken, &sender, &stopped);
        });
        let status = Path::new("/proc")
            .join(named.recv().unwrap())
            .join("status");
        TracedReader {
            child,
            receiver,
            stop,
            wake,
            status,
            thread,
        }
    }
    #[cfg(target_os = "linux")]
    fn voluntary_switches(status: &Path) -> u64 {
        std::fs::read_to_string(status)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
    /// How often the reader woke in a window that spans several of its
    /// old polls; a measurement, not a wait for an event.
    #[cfg(target_os = "linux")]
    fn wakeups(reader: &TracedReader) -> u64 {
        let before = voluntary_switches(&reader.status);
        thread::sleep(Duration::from_millis(350));
        voluntary_switches(&reader.status) - before
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn idle_stdio_reader_sleeps_until_output_or_stop() {
        let mut reader = traced_reader("sleep 10", 16);
        let woke = wakeups(&reader);
        let stopping = Instant::now();
        stop_reader(&reader.stop, &reader.wake);
        reader.thread.join().unwrap();
        // without the wake the reader would sleep until `sleep` ends.
        let stopped = stopping.elapsed();
        reader.child.kill().unwrap();
        reader.child.wait().unwrap();
        // one switch is the reader blocking for the first time.
        assert!(woke <= 1, "idle reader woke {woke} times");
        assert!(stopped < Duration::from_secs(5), "stop took {stopped:?}");
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_reader_with_a_full_queue_sleeps_until_it_drains() {
        // one write, so the reader wakes once for both lines.
        let mut reader = traced_reader(r#"printf '{"id":1}\n{"id":2}\n'; sleep 10"#, 1);
        let woke = wakeups(&reader);
        for id in [1, 2] {
            assert_eq!(reader.receiver.recv().unwrap().unwrap()["id"], id);
        }
        stop_reader(&reader.stop, &reader.wake);
        reader.thread.join().unwrap();
        reader.child.kill().unwrap();
        reader.child.wait().unwrap();
        assert!(woke <= 2, "a reader with a full queue woke {woke} times");
    }
    #[test]
    fn messages_arrive_in_order_and_a_closed_server_ends_the_reader() {
        let mut reader = traced_reader("echo '{\"id\":1}'; echo junk; echo '{\"id\":2}'", 16);
        for id in [1, 2] {
            assert_eq!(reader.receiver.recv().unwrap().unwrap()["id"], id);
        }
        let closed = reader.receiver.recv().unwrap().unwrap_err();
        assert_eq!(closed.to_string(), STDIO_CLOSED);
        reader.thread.join().unwrap();
        reader.child.wait().unwrap();
    }
    #[test]
    fn a_dropped_receiver_ends_a_reader_blocked_on_a_full_queue() {
        let mut reader = traced_reader(r#"printf '{"id":1}\n{"id":2}\n{"id":3}\n'; sleep 10"#, 1);
        // one read took all three lines, so the reader holds the rest and
        // can only be in `send` from here: blocked on the full queue, or
        // about to be.
        assert_eq!(reader.receiver.recv().unwrap().unwrap()["id"], 1);
        let TracedReader {
            receiver, thread, ..
        } = reader;
        drop(receiver);
        let stopping = Instant::now();
        thread.join().unwrap();
        assert!(stopping.elapsed() < Duration::from_secs(5));
        reader.child.kill().unwrap();
        reader.child.wait().unwrap();
    }
    /// A process whose server runs `script`, with no reader.
    fn writer_to(script: &str) -> Process {
        use nix::fcntl::{FcntlArg, OFlag, fcntl};
        let mut child = Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        fcntl(&input, FcntlArg::F_SETFL(OFlag::O_NONBLOCK)).unwrap();
        Process {
            child: Some(child),
            input: Some(input),
            receiver: mpsc::sync_channel(0).1,
            reader: None,
            stop: Arc::default(),
            wake: std::io::pipe().unwrap().1,
            terminated: None,
        }
    }
    /// A request of about `bytes`, which a pipe cannot take at once.
    fn large_request(bytes: usize) -> Value {
        json!({"jsonrpc":"2.0","id":1,"method":"fill","params":"x".repeat(bytes)})
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_write_to_a_full_pipe_sleeps_until_the_server_reads() {
        let mut process = writer_to("sleep 10");
        let status = Path::new("/proc")
            .join(std::fs::read_link("/proc/thread-self").unwrap())
            .join("status");
        let before = voluntary_switches(&status);
        // the deadline is a measurement window: it spans many of the old
        // 5 ms retries and a few cancel rechecks.
        let deadline = Instant::now() + Duration::from_millis(350);
        let sent = process.send(&large_request(1 << 20), deadline, &AtomicBool::new(false));
        let woke = voluntary_switches(&status) - before;
        assert_eq!(sent.unwrap_err().to_string(), "MCP write timed out");
        assert!(woke <= 20, "a write to a full pipe woke {woke} times");
    }
    #[test]
    fn a_large_write_arrives_whole_as_the_server_reads() {
        let mut process = writer_to("wc -c");
        let request = large_request(256 << 10);
        let deadline = Instant::now() + Duration::from_secs(10);
        process
            .send(&request, deadline, &AtomicBool::new(false))
            .unwrap();
        process.input.take();
        let mut counted = String::new();
        let child = process.child.as_mut().unwrap();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut counted)
            .unwrap();
        let line = serde_json::to_vec(&request).unwrap().len() + 1;
        assert_eq!(counted.trim().parse::<usize>().unwrap(), line);
    }
    #[test]
    fn a_server_that_closes_its_input_ends_a_blocked_write() {
        let mut process = writer_to("exec 0<&-; sleep 10");
        let started = Instant::now();
        let deadline = started + Duration::from_secs(10);
        let sent = process.send(&large_request(1 << 20), deadline, &AtomicBool::new(false));
        assert_eq!(sent.unwrap_err().to_string(), STDIO_CLOSED);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}

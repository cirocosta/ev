use crate::{Entry, MAX_MESSAGE, Result, check_cancel, err};
use serde_json::{Value, json};
#[cfg(unix)]
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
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

pub(crate) struct Connection {
    transport: Transport,
    next: u64,
    pub dirty: bool,
}
enum Transport {
    Stdio(Process),
    Http(Http),
}
struct Process {
    child: Child,
    input: Option<ChildStdin>,
    receiver: mpsc::Receiver<Result<Value>>,
    reader: Option<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
}
struct Http {
    client: reqwest::Client,
    runtime: tokio::runtime::Runtime,
    endpoint: String,
    session: Option<String>,
    protocol: String,
}

impl Connection {
    pub fn connect(
        entry: &Entry,
        workspace: &Path,
        environment: &BTreeMap<String, String>,
        headers: reqwest::header::HeaderMap,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        check_cancel(cancel)?;
        let transport = if entry.transport == "stdio" {
            Transport::Stdio(Process::spawn(entry, workspace, environment)?)
        } else {
            let client = reqwest::Client::builder()
                .no_proxy()
                .retry(reqwest::retry::never())
                .redirect(reqwest::redirect::Policy::none())
                .default_headers(headers)
                .connect_timeout(entry.server.startup_timeout())
                .build()
                .map_err(|_| err("MCP HTTP transport unavailable"))?;
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            Transport::Http(Http {
                client,
                runtime,
                endpoint: entry.server.url.clone(),
                session: None,
                protocol: "2025-03-26".into(),
            })
        };
        let mut connection = Self {
            transport,
            next: 0,
            dirty: false,
        };
        let result = connection.request("initialize", json!({"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"ev","version":"1"}}), entry.server.startup_timeout(), cancel)?;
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
        if let Transport::Http(http) = &mut connection.transport {
            http.protocol = version.into();
        }
        connection.notify(
            "notifications/initialized",
            json!({}),
            entry.server.startup_timeout(),
            cancel,
        )?;
        Ok(connection)
    }
    pub fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        check_cancel(cancel)?;
        self.next += 1;
        let id = self.next;
        let mut request = json!({"jsonrpc":"2.0","id":id,"method":method});
        request["params"] = params;
        let deadline = Instant::now() + timeout;
        match &mut self.transport {
            Transport::Stdio(process) => {
                process.send(&request, deadline, cancel)?;
                loop {
                    check_cancel(cancel)?;
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(err("MCP operation timed out"));
                    }
                    let value = match process
                        .receiver
                        .recv_timeout(remaining.min(Duration::from_millis(25)))
                    {
                        Ok(value) => value?,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => return Err(err("MCP stdio connection closed")),
                    };
                    if value.get("method").and_then(Value::as_str)
                        == Some("notifications/tools/list_changed")
                    {
                        self.dirty = true;
                    }
                    if value.get("id") == Some(&json!(id)) {
                        return rpc_result(value);
                    }
                    if value.get("method").is_some() && value.get("id").is_some() {
                        process.send(&json!({"jsonrpc":"2.0","id":value["id"],"error":{"code":-32601,"message":"server-initiated requests are not supported"}}), deadline, cancel)?;
                    }
                }
            }
            Transport::Http(http) => {
                let value = http
                    .send(&request, Some(id), timeout, cancel)?
                    .ok_or_else(|| err("MCP request returned no response"))?;
                rpc_result(value)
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
        let mut message = json!({"jsonrpc":"2.0","method":method});
        message["params"] = params;
        match &mut self.transport {
            Transport::Stdio(process) => process.send(&message, Instant::now() + timeout, cancel),
            Transport::Http(http) => http.send(&message, None, timeout, cancel).map(|_| ()),
        }
    }
    pub fn set_headers(&mut self, headers: reqwest::header::HeaderMap) -> Result<()> {
        if let Transport::Http(http) = &mut self.transport {
            http.client = reqwest::Client::builder()
                .no_proxy()
                .retry(reqwest::retry::never())
                .redirect(reqwest::redirect::Policy::none())
                .default_headers(headers)
                .connect_timeout(Duration::from_secs(10))
                .build()
                .map_err(|_| err("MCP HTTP transport unavailable"))?;
        }
        Ok(())
    }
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
            .stderr(Stdio::null());
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd
            .spawn()
            .map_err(|_| err("MCP command could not be started"))?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| err("MCP command stdin unavailable"))?;
        let mut output = child
            .stdout
            .take()
            .ok_or_else(|| err("MCP command stdout unavailable"))?;
        #[cfg(unix)]
        {
            use nix::fcntl::{FcntlArg, OFlag, fcntl};
            fcntl(&input, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))
                .map_err(|_| err("MCP stdin setup failed"))?;
            fcntl(&output, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))
                .map_err(|_| err("MCP stdout setup failed"))?;
        }
        let (sender, receiver) = mpsc::sync_channel(16);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_reader = Arc::clone(&stop);
        let reader = thread::spawn(move || {
            let mut frame = Vec::new();
            let mut chunk = [0u8; 8192];
            while !stop_reader.load(Ordering::Acquire) {
                match output.read(&mut chunk) {
                    Ok(0) => {
                        let _ = sender.try_send(Err(err("MCP stdio connection closed")));
                        break;
                    }
                    Ok(n) => {
                        for byte in &chunk[..n] {
                            if *byte == b'\n' {
                                let result = serde_json::from_slice::<Value>(&frame)
                                    .map_err(|_| err("invalid MCP stdio message"));
                                frame.clear();
                                let mut message = result;
                                loop {
                                    match sender.try_send(message) {
                                        Ok(()) => break,
                                        Err(mpsc::TrySendError::Full(value)) => {
                                            message = value;
                                            if stop_reader.load(Ordering::Acquire) {
                                                return;
                                            }
                                            thread::sleep(Duration::from_millis(5));
                                        }
                                        Err(_) => return,
                                    }
                                }
                            } else {
                                frame.push(*byte);
                                if frame.len() > MAX_MESSAGE {
                                    let _ = sender.try_send(Err(err("MCP response exceeds 2 MiB")));
                                    return;
                                }
                            }
                        }
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) =>
                    {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => {
                        let _ = sender.try_send(Err(err("MCP stdio read failed")));
                        break;
                    }
                }
            }
        });
        Ok(Self {
            child,
            input: Some(input),
            receiver,
            reader: Some(reader),
            stop,
        })
    }
    fn send(&mut self, value: &Value, deadline: Instant, cancel: &AtomicBool) -> Result<()> {
        let mut bytes = serde_json::to_vec(value)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_MESSAGE {
            return Err(err("MCP request exceeds 2 MiB"));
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
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(_) => return Err(err("MCP stdio write failed")),
            }
        }
        Ok(())
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.input.take();
        #[cfg(unix)]
        if let Ok(id) = i32::try_from(self.child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if self.child.try_wait().ok().flatten().is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        #[cfg(unix)]
        if let Ok(id) = i32::try_from(self.child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(id),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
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
    ) -> Result<Option<Value>> {
        let endpoint = self.endpoint.clone();
        let session = self.session.clone();
        let protocol = self.protocol.clone();
        let client = self.client.clone();
        let outcome = self.runtime.block_on(async {
            let operation = async {
                let mut request = client
                    .post(endpoint)
                    .header("Accept", "application/json, text/event-stream")
                    .header("MCP-Protocol-Version", protocol)
                    .json(body)
                    .timeout(timeout);
                if let Some(session) = session {
                    request = request.header("Mcp-Session-Id", session);
                }
                let mut response = request
                    .send()
                    .await
                    .map_err(|_| err("MCP HTTP request failed"))?;
                if !response.status().is_success() {
                    return Err(err(format!(
                        "MCP HTTP status {}",
                        response.status().as_u16()
                    )));
                }
                let session = response
                    .headers()
                    .get("Mcp-Session-Id")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                if id.is_none() && response.status() == reqwest::StatusCode::ACCEPTED {
                    return Ok((None, session));
                }
                let sse = response
                    .headers()
                    .get("Content-Type")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|s| s.starts_with("text/event-stream"));
                let mut bytes = Vec::new();
                let mut events = EventDecoder::default();
                let mut received = 0usize;
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| err("MCP HTTP response interrupted"))?
                {
                    received += chunk.len();
                    if received > MAX_MESSAGE {
                        return Err(err("MCP response exceeds 2 MiB"));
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
                    return Err(err("MCP event stream ended without response"));
                }
                if bytes.is_empty() && id.is_none() {
                    return Ok((None, session));
                }
                let value: Value =
                    serde_json::from_slice(&bytes).map_err(|_| err("invalid MCP HTTP response"))?;
                if id.is_some() && value.get("id").and_then(Value::as_u64) != id {
                    return Err(err("MCP response ID mismatch"));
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
}
#[derive(Default)]
struct EventDecoder {
    buffer: Vec<u8>,
    scan: usize,
}
impl EventDecoder {
    fn push(&mut self, bytes: &[u8], id: Option<u64>) -> Result<Option<Value>> {
        if self.buffer.len() + bytes.len() > MAX_MESSAGE {
            return Err(err("MCP event exceeds 2 MiB"));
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
            if !data.is_empty() {
                let value: Value =
                    serde_json::from_str(&data).map_err(|_| err("invalid MCP event response"))?;
                if id.is_some() && value.get("id").and_then(Value::as_u64) == id {
                    return Ok(Some(value));
                }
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
    fn sse_accepts_utf8_and_crlf_split_at_every_byte() {
        let message = format!(
            "event: message\r\ndata: {}\r\n\r\n",
            json!({"jsonrpc":"2.0","id":7,"result":{"text":"é日本語"}})
        );
        let mut decoder = EventDecoder::default();
        let mut result = None;
        for byte in message.bytes() {
            if let Some(value) = decoder.push(&[byte], Some(7)).unwrap() {
                result = Some(value);
            }
        }
        assert_eq!(result.unwrap()["result"]["text"], "é日本語");
    }
    #[test]
    fn sse_skips_notifications_and_other_response_ids() {
        let mut decoder = EventDecoder::default();
        let bytes = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\n",
            json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"}),
            json!({"jsonrpc":"2.0","id":2,"result":{}}),
            json!({"jsonrpc":"2.0","id":3,"result":{"ok":true}})
        );
        assert_eq!(
            decoder.push(bytes.as_bytes(), Some(3)).unwrap().unwrap()["result"]["ok"],
            true
        );
    }
}

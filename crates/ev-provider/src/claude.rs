//! Claude Code owns its tool loop; ev mediates permissions and durable records.
mod protocol;
use crate::{Attachment, Error, Message, Progress, Request, ToolCall, Usage, json_len};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::mpsc::error::TrySendError;

/// What Claude is told of a denied call when the host has no reason of its
/// own.
pub const DENIED: &str = "ev denied this tool call; do not retry it unchanged";
pub(crate) const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

pub trait Host {
    fn progress(&mut self, progress: Progress);
    fn activity(&mut self, _text: &str) {}
    fn record(&mut self, message: Message, failed: bool) -> Result<(), Error>;
    /// Whether `call` may run. The inner error is the reason Claude reads
    /// for a denial.
    fn approve(
        &mut self,
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> Result<Result<(), &'static str>, Error>;
}
#[derive(Clone)]
pub struct Claude {
    pub executable: String,
    pub model: String,
    pub effort: String,
}
impl Default for Claude {
    fn default() -> Self {
        Self {
            executable: "claude".into(),
            model: "claude-sonnet-5-5".into(),
            effort: "low".into(),
        }
    }
}
#[derive(Clone, Default)]
struct Signals {
    pending: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    canceled: Arc<Mutex<HashSet<String>>>,
    /// Ends the cancel watch when the run ends.
    stop: Arc<tokio::sync::Notify>,
    read_closed: Arc<AtomicBool>,
}
impl Signals {
    fn cancel_approvals(&self) {
        for flag in self.pending.lock().unwrap().values() {
            flag.store(true, Ordering::Release);
        }
    }
    fn cancel_one(&self, id: &str) {
        self.canceled.lock().unwrap().insert(id.into());
        if let Some(flag) = self.pending.lock().unwrap().get(id) {
            flag.store(true, Ordering::Release);
        }
    }
}
/// `name` as the child's `PATH` finds it, as `execvp` would, or `name`
/// itself, as `ev_tools::shell::program` does: std forks the whole server to
/// look a program up in a child's own `PATH`, but spawns one named by path
/// with `posix_spawn`.
fn program(name: &str, directory: &Path, environment: &BTreeMap<String, String>) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    if name.contains('/') {
        return name.into();
    }
    let Some(path) = environment.get("PATH") else {
        return name.into();
    };
    path.split(':')
        .map(|entry| directory.join(entry).join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| name.into())
}
pub(crate) fn is_alias(model: &str) -> bool {
    ["default", "opus", "sonnet", "haiku", "fable"].contains(&model)
}
pub(crate) fn is_exact_model(model: &str) -> bool {
    // versioned IDs end in a numeric version or date, never a rolling alias.
    let version = model.rsplit('-').next().unwrap_or_default();
    model.starts_with("claude-")
        && !version.is_empty()
        && version.bytes().all(|c| c.is_ascii_digit())
        && !model
            .split('-')
            .any(|part| ["default", "latest"].contains(&part))
}
impl Claude {
    fn start(
        &self,
        request: &Request,
        cwd: &Path,
        environment: &BTreeMap<String, String>,
        tools: bool,
    ) -> Result<Process, Error> {
        if !is_exact_model(&self.model) {
            return Err(Error::Protocol(
                "select an exact Claude model ID, such as claude-sonnet-5-5".into(),
            ));
        }
        if !EFFORTS.contains(&self.effort.as_str()) {
            return Err(Error::Protocol(
                "select explicit Claude effort: low, medium, high, xhigh, or max".into(),
            ));
        }
        let mut command = Command::new(program(&self.executable, cwd, environment));
        command.args([
            "--print",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
            "manual",
            "--safe-mode",
            "--disallowedTools",
            "Agent",
            "Task",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
            "--no-session-persistence",
        ]);
        command.args(["--model", &self.model, "--effort", &self.effort]);
        if !tools {
            command.args(["--tools", "", "--system-prompt", &request.instructions]);
        } else if !request.instructions.is_empty() {
            command.args(["--append-system-prompt", &request.instructions]);
        }
        command
            .current_dir(cwd)
            .env_clear()
            .envs(environment)
            .env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1")
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // its reason for an early exit belongs in ev's log, not in a
            // turn error stored with the session.
            .stderr(Stdio::inherit());
        if !tools && let Some(limit) = request.output_limit()? {
            command.env("CLAUDE_CODE_MAX_OUTPUT_TOKENS", limit.to_string());
        }
        let child = command.spawn().map_err(|error| {
            Error::Protocol(
                if error.kind() == std::io::ErrorKind::ArgumentListTooLong {
                    "start Claude Code: session instructions or environment are too long for one command; shorten the instruction files"
                } else {
                    "start Claude Code: install claude, run claude auth login, and check the session directory"
                }
                .into(),
            )
        })?;
        Ok(Process { child })
    }
    pub fn run(
        &self,
        request: &Request,
        cwd: &Path,
        environment: &BTreeMap<String, String>,
        cancel: &AtomicBool,
        host: &mut dyn Host,
    ) -> Result<Usage, Error> {
        crate::check_cancel(cancel)?;
        let content = history(request)?;
        let process = self.start(request, cwd, environment, true)?;
        Self::converse(process, content, cancel, host)
    }
    fn converse(
        mut process: Process,
        content: Value,
        cancel: &AtomicBool,
        host: &mut dyn Host,
    ) -> Result<Usage, Error> {
        let shared = crate::shared()?;
        let mut stdin = process
            .child
            .stdin
            .take()
            .ok_or_else(|| Error::Protocol("missing Claude input pipe".into()))?;
        let stdout = process
            .child
            .stdout
            .take()
            .ok_or_else(|| Error::Protocol("missing Claude output pipe".into()))?;
        let signals = Signals::default();
        let reader_signals = signals.clone();
        let (send, mut receive) = tokio::sync::mpsc::channel(256);
        let reader =
            std::thread::spawn(move || read_frames(shared, stdout, &send, &reader_signals));
        let result = std::thread::scope(|scope| {
            let signals = &signals;
            let _completion = RunCompletion(signals);
            let pid = process.child.id();
            scope.spawn(move || watch(shared, cancel, signals, pid));
            (|| {
                write(
                    &mut stdin,
                    &json!({"type":"control_request","request_id":"ev-initialize","request":{"subtype":"initialize","hooks":{"PreToolUse":[{"hookCallbackIds":["ev-before-tool"]}]}}}),
                )?;
                let mut protocol = protocol::Protocol {
                    writer: &mut stdin,
                    host,
                    signals,
                    cancel,
                    content,
                    initialized: false,
                    seen: HashSet::new(),
                    approved: HashMap::new(),
                    proposed: HashMap::new(),
                    denied: HashMap::new(),
                    saw_thinking: false,
                    streamed: HashMap::new(),
                    message_id: "".into(),
                    blocks: HashMap::new(),
                    failure: String::new(),
                };
                // one registration for the run, so no signal is lost
                // between frames.
                let mut cancelled = std::pin::pin!(crate::cancelled(cancel));
                loop {
                    crate::check_cancel(cancel)?;
                    let frame = shared.runtime.block_on(async {
                        tokio::select! {
                            biased;
                            () = cancelled.as_mut() => Err(Error::Cancelled),
                            frame = receive.recv() => Ok(frame),
                        }
                    })?;
                    // stopping Claude Code on a cancel ends its stream too.
                    crate::check_cancel(cancel)?;
                    let Some(frame) = frame else {
                        return Err(Error::Transport(
                            "Claude stream reader stopped before result".into(),
                        ));
                    };
                    let frame = frame?;
                    match protocol.consume(&frame) {
                        Ok(Some(usage)) => return Ok(usage),
                        Ok(None) => {}
                        // stopping Claude Code on a cancel breaks its input
                        // pipe too, as an answer to it is being written.
                        Err(error) => {
                            crate::check_cancel(cancel)?;
                            if frame["type"] == "result"
                                && frame["terminal_reason"] == "prompt_too_long"
                            {
                                // one Claude process can make several calls. replaying
                                // a later refusal could repeat a tool's effects.
                                if !protocol.blocks.is_empty()
                                    || protocol.saw_thinking
                                    || !protocol.streamed.is_empty()
                                    || !protocol.proposed.is_empty()
                                    || !protocol.approved.is_empty()
                                {
                                    return Err(Error::Protocol(
                                        "Claude ran out of context after starting work. Review the turn and compact before continuing.".into(),
                                    ).with_usage(error.usage()));
                                }
                                return Err(Error::ContextLimit(
                                    "the conversation no longer fits this Claude model".into(),
                                )
                                .with_usage(error.usage()));
                            }
                            return Err(error);
                        }
                    }
                }
            })()
        });
        // a reader waiting for room in the channel stops at once.
        drop(receive);
        drop(stdin);
        drop(process);
        let _ = reader.join();
        result
    }
}
/// Claude Code without tools or a transcript, for one written answer: the
/// summary of a conversation. Its login is Claude Code's, so ev has no other
/// way to ask the session's model.
pub struct Writer<'a> {
    pub claude: &'a Claude,
    pub cwd: &'a Path,
    pub environment: &'a BTreeMap<String, String>,
}
struct Answer<'a> {
    text: String,
    started: Option<std::time::Instant>,
    stats: crate::Stats,
    progress: &'a mut dyn FnMut(Progress),
}
impl Host for Answer<'_> {
    fn progress(&mut self, progress: Progress) {
        if let Progress::Retry { delay, .. } = progress {
            // Claude Code owns the wait and reports its duration before each retry.
            self.stats.retries += 1;
            self.stats.retry_wait += delay;
        } else if let Some(started) = self.started.take() {
            self.stats.first_output = started.elapsed();
        }
        (self.progress)(progress);
    }
    fn record(&mut self, message: Message, _failed: bool) -> Result<(), Error> {
        if message.role == "assistant" {
            self.text.push_str(&message.text);
        }
        Ok(())
    }
    fn approve(
        &mut self,
        _call: &ToolCall,
        _cancel: &AtomicBool,
    ) -> Result<Result<(), &'static str>, Error> {
        Ok(Err(DENIED))
    }
}
impl crate::Provider for Writer<'_> {
    fn model(&self) -> &str {
        &self.claude.model
    }
    fn complete(
        &self,
        request: &Request,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<crate::Response, Error> {
        crate::check_cancel(cancel)?;
        let content = request
            .messages
            .iter()
            .map(|message| json!({"type":"text","text":message.text}))
            .collect();
        let mut answer = Answer {
            text: String::new(),
            started: Some(std::time::Instant::now()),
            stats: crate::Stats::default(),
            progress,
        };
        let process = self
            .claude
            .start(request, self.cwd, self.environment, false)?;
        let usage = Claude::converse(process, content, cancel, &mut answer)?;
        Ok(crate::Response {
            message: Message {
                role: "assistant".into(),
                text: answer.text,
                ..Message::default()
            },
            usage,
            stats: answer.stats,
        })
    }
}
struct RunCompletion<'a>(&'a Signals);
impl Drop for RunCompletion<'_> {
    fn drop(&mut self) {
        // a permit, if the watch is not waiting yet.
        self.0.stop.notify_one();
        self.0.cancel_approvals();
    }
}
struct ReaderCompletion<'a>(&'a Signals);
impl Drop for ReaderCompletion<'_> {
    fn drop(&mut self) {
        self.0.read_closed.store(true, Ordering::Release);
        self.0.cancel_approvals();
    }
}
/// Wait for the run's cancel, signalled or seen on a recheck, while the
/// run lasts; then deny pending approvals and stop Claude Code, even if
/// the run waits on its host.
fn watch(shared: &crate::Shared, cancel: &AtomicBool, signals: &Signals, pid: u32) {
    let cancelled = shared.runtime.block_on(async {
        tokio::select! {
            () = crate::cancelled(cancel) => true,
            () = signals.stop.notified() => false,
        }
    });
    if cancelled {
        signals.cancel_approvals();
        let _ = nix::sys::signal::killpg(
            nix::unistd::Pid::from_raw(i32::try_from(pid).expect("OS process IDs fit i32")),
            nix::sys::signal::Signal::SIGTERM,
        );
    }
}
fn read_frames(
    shared: &crate::Shared,
    stdout: ChildStdout,
    send: &tokio::sync::mpsc::Sender<Result<Value, Error>>,
    signals: &Signals,
) {
    let _completion = ReaderCompletion(signals);
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        let result = reader
            .by_ref()
            .take((64 << 20) + 1)
            .read_until(b'\n', &mut line);
        let frame = match result {
            Ok(0) => Err(Error::Transport("Claude stream ended before result; Claude Code's stderr goes to the ev server's stderr (server.log when ev started it)".into())),
            Ok(_) if line.len() > 64 << 20 => {
                Err(Error::Protocol("Claude frame exceeds byte limit".into()))
            }
            Ok(_) => serde_json::from_slice::<Value>(&line)
                .map_err(|_| Error::Protocol("Claude returned malformed stream JSON".into())),
            Err(e) => Err(Error::Io(e)),
        };
        if let Ok(frame) = &frame
            && frame["type"] == "control_cancel_request"
        {
            if let Some(id) = frame["request_id"].as_str() {
                signals.cancel_one(id);
            }
            continue;
        }
        let terminal = frame.is_err();
        if !queue_frame(shared, send, frame, signals) || terminal {
            return;
        }
    }
}
/// Queue `frame` for the run, waiting while the channel is full until the
/// run takes one or ends, for at most 5 seconds.
fn queue_frame(
    shared: &crate::Shared,
    send: &tokio::sync::mpsc::Sender<Result<Value, Error>>,
    frame: Result<Value, Error>,
    signals: &Signals,
) -> bool {
    let frame = match send.try_send(frame) {
        Ok(()) => return true,
        Err(TrySendError::Closed(_)) => return false,
        Err(TrySendError::Full(frame)) => frame,
    };
    let Some(queued) = shared.runtime.block_on(queue_when_room(send, frame)) else {
        signals.cancel_approvals();
        return false;
    };
    queued
}
/// Queue `frame` when a full channel has room: whether it was queued, which
/// it is not once the run ended, or `None` after 5 seconds without room.
/// The wait is a place in the channel's queue, not a sleep, so the room a
/// take makes is this frame's at once; the run drops its receiver when it
/// ends, which ends the wait.
pub(crate) async fn queue_when_room(
    send: &tokio::sync::mpsc::Sender<Result<Value, Error>>,
    frame: Result<Value, Error>,
) -> Option<bool> {
    tokio::time::timeout(Duration::from_secs(5), send.send(frame))
        .await
        .ok()
        .map(|queued| queued.is_ok())
}
struct Process {
    child: Child,
}
impl Drop for Process {
    fn drop(&mut self) {
        let pid = nix::unistd::Pid::from_raw(
            i32::try_from(self.child.id()).expect("OS process IDs fit i32"),
        );
        let _ = nix::sys::signal::killpg(pid, nix::sys::signal::Signal::SIGTERM);
        let child = &mut self.child;
        std::thread::scope(|scope| {
            // a waiter reports the exit, so the group is killed after it
            // at once, or after a 3 second grace period.
            let (exited, exit) = std::sync::mpsc::channel();
            let waiter = std::thread::Builder::new().spawn_scoped(scope, move || {
                let _ = child.wait();
                let _ = exited.send(());
            });
            if waiter.is_ok() {
                let _ = exit.recv_timeout(Duration::from_secs(3));
            }
            let _ = nix::sys::signal::killpg(pid, nix::sys::signal::Signal::SIGKILL);
        });
        let _ = self.child.wait();
    }
}
fn write(writer: &mut (impl Write + ?Sized), value: &Value) -> Result<(), Error> {
    serde_json::to_writer(&mut *writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}
/// The conversation as the content of the first user message of a turn.
/// The Claude CLI caches a prompt where its last block ends, and reads it
/// back at a block boundary of a later prompt. So the transcript comes in
/// blocks that a later turn repeats: one for the messages up to each user
/// message, then that block's images. The next turn adds blocks after
/// them, and reads the earlier ones from the cache when image budgeting has
/// not displaced older images.
pub fn history(request: &Request) -> Result<Value, Error> {
    let mut blocks =
        vec![json!({"type":"text","text":include_str!("../prompts/claude-transcript.md")})];
    let mut slots = Vec::new();
    for group in request
        .messages
        .split_inclusive(|message| message.role == "user")
    {
        let mut lines = String::new();
        let mut images = Vec::new();
        for message in group {
            let quoted = Message {
                role: message.role.clone(),
                phase: message.phase.clone(),
                text: message.text.clone(),
                tool_calls: message.tool_calls.clone(),
                tool_call_id: message.tool_call_id.clone(),
                attachments: message.attachments.clone(),
                ..Message::default()
            };
            lines.push_str(&serde_json::to_string(&quoted)?);
            lines.push('\n');
            images.extend(&message.attachments);
        }
        blocks.push(json!({"type":"text","text":lines}));
        for attachment in images {
            validate_image(attachment)?;
            slots.push((blocks.len(), attachment));
            blocks.push(json!({"type":"text","text":format!("[image {} omitted; retained in session]", &attachment.r#ref[..attachment.r#ref.len().min(12)])}));
        }
    }
    let mut used = json_len(&blocks)?;
    if used > 8 << 20 {
        return Err(Error::Protocol(
            "Claude history exceeds 8 MiB; compact the conversation".into(),
        ));
    }
    // prefer recent visual context without encoding every historical screenshot.
    for (index, attachment) in slots.into_iter().rev() {
        let size = usize::try_from(attachment.size).unwrap_or(usize::MAX);
        let room = (8 << 20) - used + json_len(&blocks[index])?;
        if size > 8 << 20 || size.div_ceil(3).saturating_mul(4) > room {
            continue;
        }
        let candidate = image(attachment, request)?;
        let candidate_size = json_len(&candidate)?;
        if candidate_size <= room {
            used = (8 << 20) - room + candidate_size;
            blocks[index] = candidate;
        }
    }
    Ok(json!(blocks))
}
fn validate_image(attachment: &Attachment) -> Result<(), Error> {
    if attachment.r#ref.len() != 64
        || !attachment.r#ref.bytes().all(|b| b.is_ascii_hexdigit())
        || !["image/png", "image/jpeg", "image/gif", "image/webp"]
            .contains(&attachment.mime.as_str())
        || attachment.size <= 0
    {
        return Err(Error::Protocol("invalid Claude image attachment".into()));
    }
    Ok(())
}
fn image(attachment: &Attachment, request: &Request) -> Result<Value, Error> {
    let reader = request
        .blobs
        .as_ref()
        .ok_or_else(|| Error::Protocol("Claude image blob store is unavailable".into()))?;
    let bytes = reader.read(&attachment.r#ref)?;
    if bytes.len() > 8 << 20 {
        return Err(Error::Protocol("Claude image exceeds size limit".into()));
    }
    Ok(
        json!({"type":"image","source":{"type":"base64","media_type":attachment.mime,"data":STANDARD.encode(bytes)}}),
    )
}

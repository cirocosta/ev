//! A server that runs as a child process and answers on its stdout.
use super::oversized;
use crate::{Entry, MAX_MESSAGE, Result, check_cancel, err};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use serde_json::Value;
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

pub(super) struct Process {
    pub(super) child: Option<Child>,
    pub(super) input: Option<ChildStdin>,
    pub(super) receiver: mpsc::Receiver<Result<Value>>,
    pub(super) reader: Option<JoinHandle<()>>,
    pub(super) stop: Arc<AtomicBool>,
    /// Wakes the reader for a stop; see [`stop_reader`].
    pub(super) wake: PipeWriter,
    /// When the group was asked to exit; its grace period ends 50 ms later.
    pub(super) terminated: Option<Instant>,
}

/// How often a stdio wait checks again for a cancel flag, which has no
/// wake of its own.
pub(super) const CANCEL_RECHECK: Duration = Duration::from_millis(25);

/// Where a stdio server's reason for exiting can be read.
pub(super) const STDIO_CLOSED: &str = "MCP stdio connection closed or the server exited; its stderr goes to the ev server's stderr (server.log when ev started it)";

/// Held while a server starts. macOS cannot create a pipe that is already
/// closed on exec: a server started in between would hold this one's output
/// open, and ev would wait for a server that has exited.
pub(super) static SPAWNING: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Process {
    pub(super) fn spawn(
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

    pub(super) fn send(
        &mut self,
        value: &Value,
        deadline: Instant,
        cancel: &AtomicBool,
    ) -> Result<()> {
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
pub(super) fn stop_reader(stop: &AtomicBool, wake: &PipeWriter) {
    stop.store(true, Ordering::Release);
    // the flag is the truth; the byte wakes a reader asleep on a quiet
    // server. the write can fail only once the reader is gone.
    let _ = (&*wake).write(&[0]);
}

/// The frame memory a quiet server keeps for its next message.
pub(super) const KEPT_FRAME: usize = 1 << 20;

/// Read a stdio server's messages until its output ends, the receiver
/// goes or [`stop_reader`] is called. Output and the wake end the reader's
/// sleep, so a quiet server costs no wakeups.
pub(super) fn read_stdio(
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
                for piece in chunk[..n].split_inclusive(|byte| *byte == b'\n') {
                    let end = piece.strip_suffix(b"\n");
                    frame.extend_from_slice(end.unwrap_or(piece));
                    if frame.len() > MAX_MESSAGE {
                        let _ = sender.try_send(Err(oversized()));
                        return;
                    }
                    if end.is_none() {
                        break;
                    }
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
    pub(super) fn group(child: &Child) -> Option<nix::unistd::Pid> {
        i32::try_from(child.id())
            .ok()
            .map(nix::unistd::Pid::from_raw)
    }
    pub(super) fn terminate(&mut self) {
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

fn resolve_command(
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

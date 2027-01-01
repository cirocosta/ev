//! Session-owned process groups. Observations consume buffered output.
use crate::{Result, ToolError, lock};
use ev_protocol::{ShellFacts, ShellLifecycle, ShellPhase};

use nix::poll::{PollFd, PollFlags, poll};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::io::{PipeReader, PipeWriter, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Synchronous durable admission; invoked without shell locks.
pub type LifecycleSink = Arc<dyn Fn(ShellLifecycle) -> Result<()> + Send + Sync>;

#[derive(Default)]
struct Publication {
    decision: Mutex<Option<bool>>,
    changed: Condvar,
}
impl Publication {
    fn release(&self, publish: bool) {
        let mut decision = lock(&self.decision);
        if decision.is_none() {
            *decision = Some(publish);
        }
        self.changed.notify_all();
    }
    fn wait(&self) -> bool {
        let mut decision = lock(&self.decision);
        while decision.is_none() {
            decision = self
                .changed
                .wait(decision)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        decision.unwrap()
    }
}

const MAX_ACTIVE: usize = 8;
const MAX_RETAINED: usize = 32;
pub(crate) const MAX_BUFFERED: usize = 1 << 20;
/// The first output an observation keeps once its buffer overflows. It
/// covers the head a capped result shows, so that head is the command's.
pub(crate) const HEAD: usize = crate::MAX_OUTPUT / 2;

/// Whether the output pipe can still deliver bytes. Process exit alone
/// does not prove that all output has been read.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputEnd {
    #[default]
    Pending,
    Eof,
    Aborted,
}

/// Whether decoding the observed chunk preserved the original bytes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputEncoding {
    #[default]
    Utf8,
    Lossy,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Observation {
    pub id: String,
    pub running: bool,
    pub exit_code: Option<i64>,
    pub output: String,
    /// Reader completion, independent of the command's exit status.
    #[serde(skip)]
    pub output_end: OutputEnd,
    /// The chunk required lossy UTF-8 conversion. Machine consumers reject
    /// it instead of accepting silently changed data.
    #[serde(skip)]
    pub output_encoding: OutputEncoding,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip)]
    pub elapsed: Duration,
    #[serde(skip)]
    pub(crate) failure_like_output: bool,
    /// The bytes written since the last observation; a character split
    /// across observations counts where it was written.
    #[serde(skip)]
    output_bytes: u64,
    #[serde(skip)]
    output_lines: u64,
    /// Processes the command left running in its group after it exited.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub background: String,
}
// serde predicates receive a reference to the serialized field.
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_false(v: &bool) -> bool {
    !v
}
impl Observation {
    pub fn facts(&self) -> ShellFacts {
        ShellFacts {
            id: self.id.clone(),
            exit_code: self.exit_code,
            duration_ms: i64::try_from(self.elapsed.as_millis()).unwrap_or(i64::MAX),
            background: self.running,
            output_bytes: self.output_bytes,
            output_lines: self.output_lines,
            truncated: self.truncated,
        }
    }
}
#[derive(Debug, Clone, Serialize, serde::Deserialize)]
pub struct Info {
    pub id: String,
    pub command: String,
    pub dir: String,
    pub running: bool,
    pub pid: u32,
    pub started: Option<ev_protocol::Time>,
    pub exit_code: Option<i32>,
}

#[derive(Default)]
struct State {
    /// The first [`HEAD`] bytes since the last observation.
    head: Vec<u8>,
    // a deque so trimming the front of a full buffer does not move it.
    output: VecDeque<u8>,
    /// The bytes and newlines written since the last observation,
    /// including those the buffer dropped.
    written: u64,
    newlines: u64,
    ends_line: bool,
    truncated: bool,
    /// The start of a UTF-8 sequence the last observation cut off, which
    /// the next one delivers whole.
    carry: Vec<u8>,
    exit_code: Option<i64>,
    ended: Option<Instant>,
    output_end: OutputEnd,
    stop_reader: Option<Instant>,
    /// Wakes the output reader for a stop; see [`stop_reader`]. The
    /// reader closes it when it ends, so a finished shell keeps no pipe.
    reader_wake: Option<PipeWriter>,
    // diagnostic recognition outlives each consumable presentation buffer.
    failure_output: FailureOutput,
}

/// a bounded recognizer, not proof of failure: fixtures and expected panics can
/// match too. keep only a candidate line prefix and progress through one token,
/// so reads and observations can split a diagnostic without retaining output.
#[derive(Default)]
struct FailureOutput {
    seen: bool,
    prefix: Vec<u8>,
    past_prefix: bool,
    panic_at: usize,
}
impl FailureOutput {
    fn read(&mut self, chunk: &[u8]) {
        const PREFIXES: &[&[u8]] = &[
            b"error[E",
            b"error: could not compile",
            b"test result: FAILED",
            b"--- FAIL:",
            b"Traceback (most recent call last)",
        ];
        // std prints `thread '<name>' panicked at <loc>`; quoted words elsewhere
        // on a line, such as a search over sources, are not a panic.
        const THREAD: &[u8] = b"thread '";
        const PANIC: &[u8] = b"panicked at";
        let mut rest = chunk;
        while let Some((&byte, after)) = rest.split_first()
            && !self.seen
        {
            rest = after;
            if byte == b'\n' {
                self.prefix.clear();
                self.past_prefix = false;
                self.panic_at = 0;
            } else if self.past_prefix {
                if self.prefix == THREAD {
                    self.panic_at = if byte == PANIC[self.panic_at] {
                        self.panic_at + 1
                    } else {
                        usize::from(byte == PANIC[0])
                    };
                    self.seen = self.panic_at == PANIC.len();
                } else {
                    // nothing later on this line can match.
                    let end = memchr::memchr(b'\n', rest).unwrap_or(rest.len());
                    rest = &rest[end..];
                }
            } else {
                let at = self.prefix.len();
                if at == 0 && byte.is_ascii_whitespace() {
                    continue;
                }
                // most lines differ from every prefix in their first byte.
                let extends =
                    |known: &[u8]| known.get(at) == Some(&byte) && known.starts_with(&self.prefix);
                if !extends(THREAD) && !PREFIXES.iter().any(|prefix| extends(prefix)) {
                    self.past_prefix = true;
                    continue;
                }
                self.prefix.push(byte);
                self.seen = PREFIXES.contains(&self.prefix.as_slice());
                self.past_prefix = self.prefix == THREAD;
            }
        }
    }
}
/// How often an observation checks again for a cancel flag set without
/// [`Manager::wake`].
const OBSERVATION_RECHECK: Duration = Duration::from_millis(250);
/// Whether `command` puts a job in the background: a `&` that is not part
/// of `&&`, `>&`, `&>` or `|&`.
fn backgrounds(command: &str) -> bool {
    let bytes = command.as_bytes();
    (0..bytes.len()).any(|at| {
        bytes[at] == b'&'
            && bytes
                .get(at + 1)
                .is_none_or(|next| !matches!(next, b'&' | b'>'))
            && at
                .checked_sub(1)
                .is_none_or(|before| !matches!(bytes[before], b'&' | b'>' | b'|'))
    })
}

/// How many live processes other than the leader are in `group`. The
/// leader stays unreaped until stop and Linux finds its zombie with a
/// signal probe, so Linux lists members in `/proc`; elsewhere the count is
/// unknown.
#[cfg(target_os = "linux")]
fn live_members(group: Pid) -> Option<usize> {
    use rustix::fs::{Mode, OFlags, RawDir};
    use std::mem::MaybeUninit;
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let directory = rustix::fs::open("/proc", flags, Mode::empty()).ok()?;
    // an eviction scans every process: names land in a stack buffer and
    // getpgid builds no stat line, so only members cost a read.
    let mut buffer = [MaybeUninit::uninit(); 8192];
    let mut entries = RawDir::new(&directory, &mut buffer);
    let mut count = 0;
    while let Some(entry) = entries.next() {
        let Ok(entry) = entry else {
            break;
        };
        let Some(pid) = std::str::from_utf8(entry.file_name().to_bytes())
            .ok()
            .and_then(|n| n.parse::<i32>().ok())
        else {
            continue;
        };
        let pid = Pid::from_raw(pid);
        if pid == group || nix::unistd::getpgid(Some(pid)) != Ok(group) {
            continue;
        }
        // a zombie keeps its group until it is reaped.
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        // the name may hold spaces and parentheses; fields follow the last.
        let state = stat
            .rsplit_once(") ")
            .and_then(|(_, rest)| rest.split(' ').next());
        if state != Some("Z") {
            count += 1;
        }
    }
    Some(count)
}
#[cfg(not(target_os = "linux"))]
fn live_members(_: Pid) -> Option<usize> {
    None
}

/// Whether a process other than the exited, unreaped leader is still live
/// in `group`.
#[cfg(target_os = "linux")]
fn members_remain(group: Pid) -> bool {
    live_members(group).is_some_and(|n| n > 0)
}
/// xnu's killpg skips zombies, so a probe with no signal succeeds only
/// while a live member remains; with just the zombie leader it fails with
/// EPERM.
#[cfg(target_os = "macos")]
fn members_remain(group: Pid) -> bool {
    killpg(group, None).is_ok()
}
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn members_remain(_: Pid) -> bool {
    false
}

/// Where a UTF-8 sequence that `bytes` ends before completing starts.
fn cut_character(bytes: &[u8]) -> Option<usize> {
    let start = (bytes.len().saturating_sub(3)..bytes.len())
        .rev()
        .find(|&at| bytes[at] & 0xc0 != 0x80)?;
    match std::str::from_utf8(&bytes[start..]) {
        Err(error) if error.valid_up_to() == 0 && error.error_len().is_none() => Some(start),
        _ => None,
    }
}
struct Process {
    id: String,
    command: String,
    dir: String,
    pid: Pid,
    started: Instant,
    started_wall: ev_protocol::Time,
    state: Arc<(Mutex<State>, Condvar)>,
    // the observation gate prevents concurrent observations of one consumable buffer.
    observation: Mutex<()>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// The exited leader stays unreaped until `stop` sends its final group
    /// signal; the waiter only observes its exit.
    child: Arc<Mutex<Option<Child>>>,
    stopped: Mutex<bool>,
    publication: Arc<Publication>,
}
struct Registry {
    next: u64,
    closed: bool,
    processes: VecDeque<Arc<Process>>,
    /// The most recent shells evicted with unread output, so a poll can
    /// say the output was dropped rather than that the shell never was.
    dropped: VecDeque<String>,
}
impl Registry {
    /// Remove ended shells until one more fits, for the caller to drop once
    /// it lets go of the registry. One whose output was read loses nothing;
    /// one holding unread output goes only when no other ended shell can.
    fn make_room(&mut self) -> Vec<Arc<Process>> {
        let mut evicted = Vec::new();
        while self.processes.len() >= MAX_RETAINED {
            let read = self.processes.iter().position(|p| p.settled());
            let Some(index) = read.or_else(|| self.processes.iter().position(|p| !p.running()))
            else {
                break;
            };
            let old = self.processes.remove(index).expect("existing process");
            if read.is_none() {
                if self.dropped.len() == MAX_RETAINED {
                    self.dropped.pop_front();
                }
                self.dropped.push_back(old.id.clone());
            }
            evicted.push(old);
        }
        evicted
    }
}

#[derive(Clone, Default)]
struct Counts {
    // Kept separate from registry and output state. A reader can't see a
    // new count before its listing-generation bump has been published.
    running: Arc<Mutex<usize>>,
    /// Starts and exits invalidate the manager-wide listing generation.
    changes: Arc<AtomicU64>,
}
impl Counts {
    fn update(&self, delta: isize) {
        let mut running = lock(&self.running);
        *running = running
            .checked_add_signed(delta)
            .expect("admitted shell count");
        self.changes.fetch_add(1, Ordering::Release);
    }
}

pub struct Manager {
    registry: Mutex<Registry>,
    earlier: Vec<Earlier>,
    environment: BTreeMap<String, String>,
    sink: Option<LifecycleSink>,
    counts: Counts,
    complete_output: bool,
}

/// a shell keeps its original lifecycle sink and process group owner.
/// later chapters borrow only the handles still running at handoff.
struct Earlier {
    id: String,
    process: std::sync::Weak<Process>,
    sink: Option<LifecycleSink>,
}

impl Manager {
    pub fn new(environment: BTreeMap<String, String>) -> Self {
        Self {
            registry: Mutex::new(Registry {
                next: 0,
                closed: false,
                processes: VecDeque::new(),
                dropped: VecDeque::new(),
            }),
            environment,
            earlier: Vec::new(),
            sink: None,
            counts: Counts::default(),
            complete_output: false,
        }
    }
    /// Keep split characters across process exit and report real output
    /// completion for machine consumers that poll through EOF. Interactive
    /// observations retain their ordinary exit-flush behavior.
    pub fn for_machine_output(environment: BTreeMap<String, String>) -> Self {
        let mut manager = Self::new(environment);
        manager.complete_output = true;
        manager
    }
    pub fn set_lifecycle_sink(&mut self, sink: LifecycleSink) {
        self.sink = Some(sink);
    }
    /// Count starts and exits in `changes` instead.
    pub fn count_changes(&mut self, changes: Arc<AtomicU64>) {
        self.counts.changes = changes;
    }
    pub(crate) fn inherit(&mut self, chapter: u64, previous: &Self) {
        for process in &lock(&previous.registry).processes {
            if process.running() {
                self.earlier.push(Earlier {
                    id: format!("{chapter}:{}", process.id),
                    process: Arc::downgrade(process),
                    sink: previous.sink.clone(),
                });
            }
        }
    }
    pub fn reserve_id(&self, id: &str) {
        if let Some(id) = id.strip_prefix("sh").and_then(|s| s.parse::<u64>().ok()) {
            let mut registry = lock(&self.registry);
            registry.next = registry.next.max(id);
        }
    }
    pub fn run(
        &self,
        command: &str,
        directory: &Path,
        wait: Duration,
        cancelled: &AtomicBool,
    ) -> Result<Observation> {
        self.run_with_call(command, directory, wait, cancelled, "unattributed", false)
    }
    /// A `step` is one of a program's: a command that outlives `wait` stops the
    /// program, which never reads its output, so a poll still can.
    pub fn run_with_call(
        &self,
        command: &str,
        directory: &Path,
        wait: Duration,
        cancelled: &AtomicBool,
        call_id: &str,
        step: bool,
    ) -> Result<Observation> {
        // eviction cleanup can join a waiter appending through the sink.
        let evicted;
        let process = {
            let mut registry = self
                .registry
                .lock()
                .map_err(|_| ToolError("shell registry failed".into()))?;
            if registry.closed {
                return Err(ToolError("shell manager is closed".into()));
            }
            if cancelled.load(Ordering::Acquire) {
                return Err(ToolError("shell start interrupted".into()));
            }
            let active = registry.processes.iter().filter(|p| p.running()).count()
                + self
                    .earlier
                    .iter()
                    .filter(|p| p.process.upgrade().is_some_and(|p| p.running()))
                    .count();
            if active >= MAX_ACTIVE {
                return Err(ToolError(format!(
                    "{active} shell processes are running; stop one first"
                )));
            }
            registry.next = registry
                .next
                .checked_add(1)
                .ok_or_else(|| ToolError("shell handles exhausted".into()))?;
            let process = Arc::new(Process::spawn_tracked(
                format!("sh{}", registry.next),
                command,
                directory,
                &self.environment,
                self.counts.clone(),
                self.sink.clone(),
            )?);
            evicted = registry.make_room();
            registry.processes.push_back(process.clone());
            // The waiter cannot settle until publication is released below.
            self.counts.update(1);
            process
        };
        drop(evicted);
        let start = ShellLifecycle {
            id: process.id.clone(),
            time: process.started_wall,
            phase: ShellPhase::Started {
                call_id: call_id.into(),
                command: command.into(),
                cwd: directory.display().to_string(),
                pid: u32::try_from(process.pid.as_raw()).expect("positive pid"),
            },
        };
        let published = self.sink.as_ref().map_or(Ok(()), |sink| sink(start));
        process.publication.release(published.is_ok());
        if let Err(error) = published {
            process.stop(true);
            return Err(ToolError(format!(
                "shell spawned but start recording failed; effects may have occurred: {error}"
            )));
        }
        if step && process.await_exit(wait, cancelled).ended.is_none() {
            return Ok(Observation {
                id: process.id.clone(),
                running: true,
                elapsed: process.started.elapsed(),
                ..Observation::default()
            });
        }
        Ok(process.observe(wait, cancelled, self.complete_output))
    }
    pub fn poll(&self, id: &str, wait: Duration, cancelled: &AtomicBool) -> Result<Observation> {
        let (process, _) = self.resolve(id)?;
        let mut result = process.observe(wait, cancelled, self.complete_output);
        id.clone_into(&mut result.id);
        Ok(result)
    }
    pub(crate) fn wait(
        &self,
        ids: &[String],
        wait: Duration,
        cancelled: &AtomicBool,
    ) -> Result<Vec<Observation>> {
        let deadline = Instant::now() + wait;
        let mut processes = Vec::with_capacity(ids.len());
        for id in ids {
            let (process, _) = self.resolve(id)?;
            if processes.iter().any(|prior| Arc::ptr_eq(prior, &process)) {
                return Err(ToolError(format!(
                    "shell {id:?} names a process already in ids"
                )));
            }
            processes.push(process);
        }
        for process in &processes {
            drop(process.await_state(deadline, cancelled, true));
        }
        // Inherited handles may have another observer. Do not block on it or
        // consume any output if we cannot collect all rows together.
        let _observers = processes
            .iter()
            .zip(ids)
            .map(|(process, id)| {
                process.observation.try_lock().map_err(|_| {
                    ToolError(format!(
                        "shell {id:?} is being observed; no wait output was consumed"
                    ))
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if cancelled.load(Ordering::Acquire) {
            return Err(ToolError(
                "shell wait interrupted before collecting output".into(),
            ));
        }
        // After the cancellation check, finish the bounded collection even
        // if cancellation arrives, so no consumed row is dropped.
        Ok(processes
            .iter()
            .zip(ids)
            .map(|(process, id)| {
                let mut row = process.drain(lock(&process.state.0), true);
                id.clone_into(&mut row.id);
                row
            })
            .collect())
    }
    pub fn stop(&self, id: &str, force: bool, cancelled: &AtomicBool) -> Result<Observation> {
        let (process, sink) = self.resolve(id)?;
        if let Some(sink) = sink {
            sink(ShellLifecycle {
                id: process.id.clone(),
                time: chrono::Utc::now().into(),
                phase: ShellPhase::StopRequested { force },
            })?;
        }
        process.stop_on_cancel(force, Some(cancelled));
        let mut result = process.observe(Duration::ZERO, cancelled, self.complete_output);
        id.clone_into(&mut result.id);
        Ok(result)
    }
    pub(crate) fn list_for_tool(&self) -> Vec<Info> {
        let mut shells = self.list();
        shells.extend(
            self.earlier
                .iter()
                .filter_map(|p| Some(p.process.upgrade()?.info(p.id.clone()))),
        );
        shells
    }
    /// Cleanup only: stop this owned process even when the journal cannot
    /// record another request, as `close` does for its whole registry.
    pub(crate) fn abort(&self, id: &str) {
        if let Ok(process) = self.get(id) {
            process.stop(true);
        }
    }
    pub fn list(&self) -> Vec<Info> {
        lock(&self.registry)
            .processes
            .iter()
            .map(|p| p.info(p.id.clone()))
            .collect()
    }
    /// How many shells still run, without describing them.
    pub fn running_count(&self) -> usize {
        *lock(&self.counts.running)
    }
    /// Whether no shell runs and every shell's output was read: dropping
    /// the shells then loses nothing a later poll would show.
    pub fn settled(&self) -> bool {
        lock(&self.registry)
            .processes
            .iter()
            .all(|process| process.settled())
    }
    /// Wake every observation so it sees a cancel flag set since it began
    /// waiting; set the flag first.
    pub fn wake(&self) {
        let processes: Vec<_> = lock(&self.registry).processes.iter().cloned().collect();
        for process in processes
            .into_iter()
            .chain(self.earlier.iter().filter_map(|p| p.process.upgrade()))
        {
            // an observation between its flag check and its wait holds the
            // state lock, so taking it first loses no wakeup.
            drop(lock(&process.state.0));
            process.state.1.notify_all();
        }
    }
    pub fn close(&self) {
        self.close_on_cancel(None);
    }
    pub(crate) fn close_on_cancel(&self, cancelled: Option<&AtomicBool>) {
        let processes = {
            let mut registry = lock(&self.registry);
            if registry.closed {
                return;
            }
            registry.closed = true;
            registry.processes.iter().cloned().collect::<Vec<_>>()
        };
        thread::scope(|scope| {
            for process in processes {
                let sink = self.sink.clone();
                scope.spawn(move || {
                    if process.running()
                        && let Some(sink) = sink
                    {
                        let _ = sink(ShellLifecycle {
                            id: process.id.clone(),
                            time: chrono::Utc::now().into(),
                            phase: ShellPhase::StopRequested { force: false },
                        });
                    }
                    // mandatory cleanup must proceed even when durable recording failed.
                    process.stop_on_cancel(false, cancelled);
                });
            }
        });
    }
    fn resolve(&self, id: &str) -> Result<(Arc<Process>, Option<&LifecycleSink>)> {
        if let Some(previous) = self.earlier.iter().find(|p| p.id == id)
            && let Some(process) = previous.process.upgrade()
        {
            return Ok((process, previous.sink.as_ref()));
        }
        Ok((self.get(id)?, self.sink.as_ref()))
    }
    fn get(&self, id: &str) -> Result<Arc<Process>> {
        let registry = self
            .registry
            .lock()
            .map_err(|_| ToolError("shell registry failed".into()))?;
        if let Some(process) = registry.processes.iter().find(|p| p.id == id) {
            return Ok(process.clone());
        }
        Err(ToolError(if registry.dropped.iter().any(|d| d == id) {
            format!(
                "shell {id:?} ended and its unread output was dropped to make room \
                 for {MAX_RETAINED} newer shells"
            )
        } else {
            format!("no shell process {id:?}; list shows the current ones")
        }))
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.close();
    }
}
struct SpawnGuard {
    pid: Pid,
    child: Arc<Mutex<Option<Child>>>,
    state: Arc<(Mutex<State>, Condvar)>,
    reader: Option<JoinHandle<()>>,
    armed: bool,
}
impl Drop for SpawnGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // keep the unreaped child until the final group signal, including
        // failure to create the waiter that normally owns that responsibility.
        let _ = killpg(self.pid, Signal::SIGKILL);
        stop_reader(&self.state);
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.wait();
        }
    }
}
/// Start `command` in a process group of its own, with both of its outputs
/// going to `output`.
fn start_bash(
    command: &str,
    directory: &Path,
    environment: &BTreeMap<String, String>,
    output: std::io::PipeWriter,
) -> Result<Child> {
    Command::new(program("bash", directory, environment))
        .args(["-c", command])
        .current_dir(directory)
        .env_clear()
        .envs(environment)
        .stdin(std::process::Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .process_group(0)
        .spawn()
        // a bad directory reads like a missing bash otherwise. The reason
        // comes first because a ledger line keeps only the start.
        .map_err(|mut error| {
            // macOS posix_spawn reports a cwd that is a file as ENOENT,
            // which would name an existing file missing.
            if error.kind() == std::io::ErrorKind::NotFound
                && std::fs::metadata(directory).is_ok_and(|m| !m.is_dir())
            {
                error = nix::errno::Errno::ENOTDIR.into();
            }
            ToolError(format!(
                "cannot start bash: {error}, cwd {}",
                directory.display()
            ))
        })
}
/// How a shell ended, as its session records it.
fn end_phase(exit: &std::result::Result<i64, String>, ran: Duration) -> ShellPhase {
    match exit {
        Ok(code) => ShellPhase::Exited {
            duration_ms: u64::try_from(ran.as_millis()).unwrap_or(u64::MAX),
            exit_code: *code,
        },
        Err(reason) => ShellPhase::TrackingLost {
            reason: reason.clone(),
        },
    }
}
impl Process {
    #[cfg(test)]
    fn spawn(
        id: String,
        command: &str,
        directory: &Path,
        environment: &BTreeMap<String, String>,
    ) -> Result<Self> {
        let counts = Counts::default();
        let process =
            Self::spawn_tracked(id, command, directory, environment, counts.clone(), None)?;
        counts.update(1);
        process.publication.release(true);
        Ok(process)
    }
    fn spawn_tracked(
        id: String,
        command: &str,
        directory: &Path,
        environment: &BTreeMap<String, String>,
        counts: Counts,
        sink: Option<LifecycleSink>,
    ) -> Result<Self> {
        Self::spawn_with_sink(id, command, directory, environment, counts, sink, |job| {
            thread::Builder::new()
                .name("ev-shell-wait".into())
                .spawn(job)
        })
    }
    #[cfg(test)]
    fn spawn_with(
        id: String,
        command: &str,
        directory: &Path,
        environment: &BTreeMap<String, String>,
        start_waiter: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>,
    ) -> Result<Self> {
        let counts = Counts::default();
        let process = Self::spawn_with_sink(
            id,
            command,
            directory,
            environment,
            counts.clone(),
            None,
            start_waiter,
        )?;
        counts.update(1);
        process.publication.release(true);
        Ok(process)
    }
    fn spawn_with_sink(
        id: String,
        command: &str,
        directory: &Path,
        environment: &BTreeMap<String, String>,
        counts: Counts,
        sink: Option<LifecycleSink>,
        start_waiter: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>,
    ) -> Result<Self> {
        let started = Instant::now();
        let started_wall = chrono::Utc::now().into();
        let publication = Arc::new(Publication::default());
        let (reader, writer) = std::io::pipe()?;
        let (woken, wake) = std::io::pipe()?;
        let child = start_bash(command, directory, environment, writer)?;
        let pid = Pid::from_raw(i32::try_from(child.id()).expect("Unix PID fits in pid_t"));
        let state = Arc::new((
            Mutex::new(State {
                ends_line: true,
                reader_wake: Some(wake),
                ..State::default()
            }),
            Condvar::new(),
        ));
        let child = Arc::new(Mutex::new(Some(child)));
        let mut provisional = SpawnGuard {
            pid,
            child: child.clone(),
            state: state.clone(),
            reader: None,
            armed: true,
        };
        let output_state = state.clone();
        provisional.reader = Some(
            thread::Builder::new()
                .name("ev-shell-output".into())
                .spawn(move || read_output(reader, &woken, &output_state))?,
        );
        let exit_state = state.clone();
        let gate = publication.clone();
        let exit_id = id.clone();
        let waiter = start_waiter(Box::new(move || {
            // observe exit without reaping: the leader anchors ownership of the
            // process-group id until `stop` sends its final group signal, and
            // a finished shell then keeps no thread.
            let exit = wait_exit(pid);
            let ended = Instant::now();
            let time = chrono::Utc::now().into();
            if gate.wait()
                && let Some(sink) = sink
            {
                // failure fences the session through its normal append path.
                let _ = sink(ShellLifecycle {
                    id: exit_id,
                    time,
                    phase: end_phase(&exit, ended.saturating_duration_since(started)),
                });
            }
            let mut state = lock(&exit_state.0);
            state.exit_code = exit.ok();
            state.ended = Some(ended);
            // Keep the count until the exit receipt has been attempted and
            // observations see the terminal state, including failed starts.
            counts.update(-1);
            exit_state.1.notify_all();
        }))?;
        let output_reader = provisional.reader.take().expect("spawned output reader");
        provisional.armed = false;
        Ok(Self {
            id,
            command: command.into(),
            dir: directory.display().to_string(),
            pid,
            started,
            started_wall,
            publication,
            state,
            observation: Mutex::new(()),
            threads: Mutex::new(vec![output_reader, waiter]),
            child,
            stopped: Mutex::new(false),
        })
    }
    fn running(&self) -> bool {
        lock(&self.state.0).ended.is_none()
    }
    fn info(&self, id: String) -> Info {
        let state = lock(&self.state.0);
        Info {
            id,
            command: self.command.clone(),
            dir: self.dir.clone(),
            running: state.ended.is_none(),
            pid: u32::try_from(self.pid.as_raw()).expect("positive Unix pid"),
            started: Some(self.started_wall),
            exit_code: state.exit_code.and_then(|code| i32::try_from(code).ok()),
        }
    }
    /// Whether it ended and its output was read, so dropping it loses
    /// nothing a later poll would show.
    fn settled(&self) -> bool {
        let state = lock(&self.state.0);
        state.ended.is_some() && state.written == 0 && state.carry.is_empty()
    }
    fn await_exit(
        &self,
        wait: Duration,
        cancelled: &AtomicBool,
    ) -> std::sync::MutexGuard<'_, State> {
        self.await_state(Instant::now() + wait, cancelled, false)
    }
    fn await_state(
        &self,
        deadline: Instant,
        cancelled: &AtomicBool,
        complete_output: bool,
    ) -> std::sync::MutexGuard<'_, State> {
        let mut state = lock(&self.state.0);
        while (state.ended.is_none() || (complete_output && state.output_end == OutputEnd::Pending))
            && Instant::now() < deadline
            && !cancelled.load(Ordering::Acquire)
        {
            // exits and `wake` signal; a cancel flag set without a wake is
            // seen within the recheck.
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .min(OBSERVATION_RECHECK);
            state = self
                .state
                .1
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        state
    }
    fn observe(
        &self,
        wait: Duration,
        cancelled: &AtomicBool,
        complete_output: bool,
    ) -> Observation {
        let _observation = lock(&self.observation);
        let deadline = complete_output.then(|| Instant::now() + wait);
        let mut state = self.await_exit(wait, cancelled);
        if state.ended.is_some() && state.output_end == OutputEnd::Pending {
            let remaining = deadline.map_or(Duration::from_millis(100), |deadline| {
                deadline.saturating_duration_since(Instant::now())
            });
            state = self
                .state
                .1
                .wait_timeout_while(state, remaining, |s| {
                    s.output_end == OutputEnd::Pending
                        && (!complete_output || !cancelled.load(Ordering::Acquire))
                })
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        self.drain(state, complete_output)
    }
    /// Collect a snapshot with the observation gate held. This does not wait
    /// on the process or pipe; complete-output callers also skip group scans.
    fn drain(
        &self,
        mut state: std::sync::MutexGuard<'_, State>,
        complete_output: bool,
    ) -> Observation {
        let mut bytes = std::mem::take(&mut state.carry);
        // the last observation counted the carried bytes as written.
        let carried = bytes.len();
        bytes.append(&mut state.head);
        let tail = std::mem::take(&mut state.output);
        // Interactive observations flush on exit, even if a descendant
        // keeps the pipe open. Machine consumers keep the UTF-8 carry until
        // the reader actually ends.
        let exited = state.ended.is_some();
        let last = if complete_output {
            state.output_end != OutputEnd::Pending
        } else {
            exited
        };
        let output_bytes = std::mem::take(&mut state.written);
        let output_lines = std::mem::take(&mut state.newlines)
            + u64::from(!std::mem::replace(&mut state.ends_line, true));
        // a job can outlive the command only when it was put in the
        // background, or when something still holds the output; only then
        // is the group scanned.
        // a stop has signalled the group already, or is doing so now.
        let left = !complete_output
            && exited
            && !self.stopped.try_lock().map_or(true, |stopped| *stopped)
            && (state.output_end == OutputEnd::Pending || backgrounds(&self.command));
        let mut observation = Observation {
            id: self.id.clone(),
            running: state.ended.is_none(),
            exit_code: state.exit_code,
            output: String::new(),
            output_end: state.output_end,
            output_encoding: OutputEncoding::Utf8,
            failure_like_output: state.failure_output.seen,
            output_bytes,
            output_lines,
            truncated: std::mem::take(&mut state.truncated),
            elapsed: state
                .ended
                .unwrap_or_else(Instant::now)
                .saturating_duration_since(self.started),
            background: String::new(),
        };
        // joining and validating a full buffer need not hold up the reader.
        drop(state);
        if left && let Some(count) = live_members(self.pid).filter(|&n| n > 0) {
            let noun = if count == 1 { "process" } else { "processes" };
            observation.background = format!(
                "{count} {noun} it started still running; they end when {} is stopped or evicted, or the session unloads. Run a long command without & to keep its handle",
                self.id
            );
        }
        if observation.truncated {
            let omitted = output_bytes - (bytes.len() - carried + tail.len()) as u64;
            bytes.extend_from_slice(format!("\n[{omitted} bytes omitted]\n").as_bytes());
        }
        bytes.extend(tail);
        if !last && let Some(at) = cut_character(&bytes) {
            lock(&self.state.0).carry = bytes.split_off(at);
        }
        observation.output = String::from_utf8(bytes).unwrap_or_else(|error| {
            observation.output_encoding = OutputEncoding::Lossy;
            String::from_utf8_lossy(error.as_bytes()).into_owned()
        });
        observation
    }
    fn stop(&self, force: bool) {
        self.stop_on_cancel(force, None);
    }
    fn stop_on_cancel(&self, force: bool, cancelled: Option<&AtomicBool>) {
        let mut stopped = lock(&self.stopped);
        if *stopped {
            return;
        }
        let cancelled_now = || cancelled.is_some_and(|flag| flag.load(Ordering::Acquire));
        if !force && !cancelled_now() {
            let _ = killpg(self.pid, Signal::SIGTERM);
            let grace = Duration::from_secs(2);
            let deadline = Instant::now() + grace;
            let mut state = lock(&self.state.0);
            while state.ended.is_none() && !cancelled_now() {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let wait = if cancelled.is_some() {
                    remaining.min(Duration::from_millis(20))
                } else {
                    remaining
                };
                state = self
                    .state
                    .1
                    .wait_timeout(state, wait)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            drop(state);
            // the rest of the group gets the same grace as the leader, whose
            // unreaped exit still anchors the group id.
            while !cancelled_now() && Instant::now() < deadline && members_remain(self.pid) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // descendants can survive the group leader; always signal the entire group.
        let _ = killpg(self.pid, Signal::SIGKILL);
        // an escaped descendant can retain the pipe; shutdown closes our reader.
        stop_reader(&self.state);
        let threads = std::mem::take(&mut *lock(&self.threads));
        for thread in threads {
            let _ = thread.join();
        }
        if let Some(mut child) = lock(&self.child).take() {
            let _ = child.wait();
        }
        *stopped = true;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.publication.release(false);
        self.stop(false);
    }
}

/// How long the output reader keeps reading after a stop: the group's
/// last output arrives within it, and an escaped descendant that keeps the
/// pipe open cannot hold the reader past it.
const READER_GRACE: Duration = Duration::from_millis(100);

/// Tell the output reader to stop within [`READER_GRACE`].
fn stop_reader(state: &(Mutex<State>, Condvar)) {
    let mut stopping = lock(&state.0);
    stopping.stop_reader = Some(Instant::now());
    // the state is the truth; the byte wakes a reader asleep on a quiet
    // pipe. without the pipe the reader has ended.
    if let Some(wake) = &stopping.reader_wake {
        let _ = (&*wake).write(&[0]);
    }
    drop(stopping);
    state.1.notify_all();
}

/// Read the group's output until the pipe ends or [`stop_reader`] is
/// called. Output and the wake end the reader's sleep, so a quiet pipe
/// costs no wakeups.
fn read_output(mut reader: PipeReader, woken: &PipeReader, output_state: &(Mutex<State>, Condvar)) {
    let mut buffer = vec![0; 32 << 10];
    let end = loop {
        let stopped = lock(&output_state.0).stop_reader;
        let timeout = match stopped {
            None => None,
            Some(at) => {
                let left = READER_GRACE.saturating_sub(at.elapsed());
                if left.is_zero() {
                    break OutputEnd::Aborted;
                }
                // rounded up, so the grace ends in the wait and not in a spin.
                Some(u16::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(u16::MAX))
            }
        };
        let mut descriptors = [
            PollFd::new(reader.as_fd(), PollFlags::POLLIN | PollFlags::POLLHUP),
            PollFd::new(woken.as_fd(), PollFlags::POLLIN),
        ];
        // a stopping reader leaves out the wake, which stays readable.
        let watched = if stopped.is_some() { 1 } else { 2 };
        match poll(&mut descriptors[..watched], timeout) {
            Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => break OutputEnd::Aborted,
            Ok(_) => {}
        }
        if descriptors[0]
            .revents()
            .is_none_or(|events| events.is_empty())
        {
            continue;
        }
        match reader.read(&mut buffer) {
            Ok(0) => break OutputEnd::Eof,
            Ok(n) => {
                let mut state = lock(&output_state.0);
                let chunk = &buffer[..n];
                state.failure_output.read(chunk);
                state.written += n as u64;
                state.newlines += memchr::memchr_iter(b'\n', chunk).count() as u64;
                state.ends_line = chunk.last() == Some(&b'\n');
                let (head, rest) = chunk.split_at(HEAD.saturating_sub(state.head.len()).min(n));
                state.head.extend_from_slice(head);
                state.output.extend(rest);
                if state.output.len() > MAX_BUFFERED - HEAD {
                    let excess = state.output.len() - (MAX_BUFFERED - HEAD);
                    state.output.drain(..excess);
                    state.truncated = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break OutputEnd::Aborted,
        }
    };
    let mut state = lock(&output_state.0);
    state.output_end = if state.stop_reader.is_some() {
        OutputEnd::Aborted
    } else {
        end
    };
    state.reader_wake = None;
    drop(state);
    output_state.1.notify_all();
}

fn wait_exit(pid: Pid) -> std::result::Result<i64, String> {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    let pid = rustix::process::Pid::from_raw(pid.as_raw()).expect("spawned child PID is positive");
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(status)) => {
                return status
                    .exit_status()
                    .map(i64::from)
                    .or_else(|| status.terminating_signal().map(|signal| -i64::from(signal)))
                    .ok_or_else(|| "waitid returned an unknown exit status".into());
            }
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(format!("waitid failed: {error}")),
            Ok(None) => return Err("waitid returned no exit status".into()),
        }
    }
}

/// `name` as the child's `PATH` finds it, as `execvp` would, or `name`
/// itself. Given the child's own `PATH`, std spawns a program named by path
/// with `posix_spawn`, but forks the whole server to look one up.
pub fn program(name: &str, directory: &Path, environment: &BTreeMap<String, String>) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    if name.contains('/') {
        return name.into();
    }
    let Some(path) = environment.get("PATH") else {
        return name.into();
    };
    path.split(':')
        // an empty entry is the working directory, as are relative ones.
        .map(|entry| directory.join(entry).join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
        .unwrap_or_else(|| name.into())
}

#[cfg(test)]
mod construction_tests;

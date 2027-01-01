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
mod construction_tests {
    use super::*;

    #[test]
    fn only_a_lone_ampersand_backgrounds() {
        for (command, background) in [
            ("sleep 30 &", true),
            ("a & b", true),
            ("sleep 1&", true),
            ("a && b", false),
            ("make 2>&1", false),
            ("make &> log", false),
            ("make |& tee log", false),
            ("true", false),
        ] {
            assert_eq!(backgrounds(command), background, "{command}");
        }
    }
    #[test]
    fn failure_output_recognition_is_bounded_and_survives_chunk_boundaries() {
        for text in [
            "error[E0308]: mismatch\n",
            "  test result: FAILED\n",
            "\t--- FAIL: TestExample\n",
            "Traceback (most recent call last):\n",
            "thread 'expected' panicked at fixture.rs:1\n",
            "error: could not compile `x` (lib) due to 1 previous error\n",
            "noise: error[E0308]\nerr\nerrors\nerror[E0308]: mismatch\n",
            // a line that starts like a failure and is none, then one that
            // is, on a last line with no end.
            "test result: ok\ntest result: FAILED",
            "thread 'main' slept\n\"thread 'a' panicked at x.rs\"\nthread 'b' panicked at",
            "Traceback (most\r\n\n  \n--- FAIL: TestExample",
        ] {
            let mut bytes = FailureOutput::default();
            text.bytes().for_each(|byte| bytes.read(&[byte]));
            assert!(bytes.seen, "{text:?}");
            for split in 0..=text.len() {
                let mut diagnostic = FailureOutput::default();
                diagnostic.read(&text.as_bytes()[..split]);
                diagnostic.read(&text.as_bytes()[split..]);
                assert!(diagnostic.seen, "{text:?} split at {split}");
            }
        }
        // a search over sources quotes the words without a panic having happened.
        for text in [
            "src/x.rs:3:    panic!(\"panicked at\");\n",
            "grep: panicked at\n",
            "\"thread 'main' panicked at x.rs:1\"\n> thread 'main' panicked at x.rs:1",
            "thread 'main' slept\npanicked at\nerror: could not\ntest result: FAIL\nED",
        ] {
            let mut bytes = FailureOutput::default();
            text.bytes().for_each(|byte| bytes.read(&[byte]));
            assert!(!bytes.seen, "{text:?}");
            for split in 0..=text.len() {
                let mut diagnostic = FailureOutput::default();
                diagnostic.read(&text.as_bytes()[..split]);
                diagnostic.read(&text.as_bytes()[split..]);
                assert!(!diagnostic.seen, "{text:?} split at {split}");
            }
        }
        let mut diagnostic = FailureOutput::default();
        for _ in 0..1000 {
            diagnostic.read(b" ");
        }
        diagnostic.read(b"test result: FAI");
        assert!(!diagnostic.seen);
        diagnostic.read(b"LED");
        assert!(diagnostic.seen);
        let mut clean = FailureOutput::default();
        for _ in 0..1000 {
            clean.read(b"arbitrary text error[E0308]: a quoted example ");
            assert!(clean.prefix.len() <= 32);
        }
        assert!(!clean.seen);
        clean.read(b"\n--- FAIL: real line prefix");
        assert!(clean.seen);
    }

    #[test]
    fn only_an_unfinished_character_is_cut() {
        let crab = "🦀".as_bytes();
        for (bytes, cut) in [
            (&b"ascii"[..], None),
            (crab, None),
            (&crab[..1], Some(0)),
            (&crab[..3], Some(0)),
            (&[b'a', crab[0], crab[1]][..], Some(1)),
            (&[0xff][..], None),
            (&[0x80, 0x80, 0x80][..], None),
            (&[0xe0, 0x41][..], None),
            (&[][..], None),
        ] {
            assert_eq!(cut_character(bytes), cut, "{bytes:?}");
        }
    }
    #[test]
    fn lifecycle_waitid_error_is_unknown_not_a_signal_exit() {
        assert!(wait_exit(Pid::this()).is_err());
    }

    fn tracked(sink: impl Fn(ShellLifecycle) -> Result<()> + Send + Sync + 'static) -> Manager {
        let mut manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        manager.set_lifecycle_sink(Arc::new(sink));
        manager
    }
    #[test]
    fn lifecycle_exit_is_autonomous_ordered_and_duration_is_frozen() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = events.clone();
        let manager = tracked(move |event| {
            recorded.lock().unwrap().push(event);
            Ok(())
        });
        let cancel = AtomicBool::new(false);
        for _ in 0..20 {
            manager
                .run_with_call(
                    "exit 7",
                    Path::new("/"),
                    Duration::ZERO,
                    &cancel,
                    "origin",
                    false,
                )
                .unwrap();
            // no poll causes publication: wait solely on the recording sink.
            let until = Instant::now() + Duration::from_secs(3);
            loop {
                let events = events.lock().unwrap();
                if events.len() % 2 == 0 {
                    break;
                }
                assert!(Instant::now() < until);
                drop(events);
                thread::sleep(Duration::from_millis(2));
            }
        }
        let records = events.lock().unwrap().clone();
        assert_eq!(records.len(), 40);
        for [start, exit] in records.as_chunks::<2>().0 {
            assert_eq!(start.id, exit.id);
            assert!(
                matches!(&start.phase, ShellPhase::Started { call_id, .. } if call_id == "origin")
            );
            assert!(matches!(
                exit.phase,
                ShellPhase::Exited { exit_code: 7, .. }
            ));
        }
        let id = &records[0].id;
        let first = manager.poll(id, Duration::ZERO, &cancel).unwrap();
        thread::sleep(Duration::from_millis(100));
        let later = manager.poll(id, Duration::ZERO, &cancel).unwrap();
        assert_eq!(first.elapsed, later.elapsed);
        let ShellPhase::Exited { duration_ms, .. } = records[1].phase else {
            panic!()
        };
        assert_eq!(u128::from(duration_ms), first.elapsed.as_millis());
    }
    #[test]
    fn lifecycle_failed_explicit_stop_rejects_signal_but_cleanup_still_runs() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let recorded = events.clone();
        let manager = tracked(move |event| {
            recorded.lock().unwrap().push(event.clone());
            if matches!(event.phase, ShellPhase::StopRequested { .. }) {
                return Err(ToolError("disk failed".into()));
            }
            Ok(())
        });
        let cancel = AtomicBool::new(false);
        let id = manager
            .run("sleep 30", Path::new("/"), Duration::ZERO, &cancel)
            .unwrap()
            .id;
        assert!(manager.stop(&id, true, &cancel).is_err());
        assert!(manager.get(&id).unwrap().running());
        manager.close();
        assert!(!manager.get(&id).unwrap().running());
        let events = events.lock().unwrap();
        assert!(
            events
                .iter()
                .any(|e| matches!(e.phase, ShellPhase::Exited { exit_code, .. } if exit_code < 0))
        );
    }
    #[test]
    fn explicit_stop_honors_cancellation_during_term_grace() {
        fn wait_for(path: &Path) {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !path.exists() {
                assert!(Instant::now() < deadline, "waiting for {path:?}");
                thread::sleep(Duration::from_millis(5));
            }
        }

        for should_cancel in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let manager = tracked(|_| Ok(()));
            let cancel = AtomicBool::new(false);
            let id = manager
                .run(
                    "trap 'touch stopping; sleep 1; touch late; exit 0' TERM; \
                     touch ready; while :; do sleep 0.01; done",
                    dir.path(),
                    Duration::ZERO,
                    &cancel,
                )
                .unwrap()
                .id;
            wait_for(&dir.path().join("ready"));
            thread::scope(|scope| {
                if should_cancel {
                    scope.spawn(|| {
                        wait_for(&dir.path().join("stopping"));
                        cancel.store(true, Ordering::Release);
                        manager.wake();
                    });
                }
                manager.stop(&id, false, &cancel).unwrap();
            });
            assert_eq!(dir.path().join("late").exists(), !should_cancel);
        }
    }

    #[test]
    fn lifecycle_sink_failure_can_reenter_wake_without_deadlocking_cleanup() {
        let manager: Arc<Manager> = Arc::new_cyclic(|weak: &std::sync::Weak<Manager>| {
            let weak = weak.clone();
            tracked(move |_event| {
                weak.upgrade().unwrap().wake();
                Err(ToolError("journal failed".into()))
            })
        });
        let result = manager.run(
            "sleep 30",
            Path::new("/"),
            Duration::ZERO,
            &AtomicBool::new(false),
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("effects may have occurred")
        );
        assert!(!manager.list()[0].running);
        assert_eq!(manager.running_count(), 0);
        manager.close();
    }

    #[test]
    fn running_count_does_not_wait_for_registry_or_output_state() {
        let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let observed = manager
            .run(
                "sleep 30",
                Path::new("/"),
                Duration::ZERO,
                &AtomicBool::new(false),
            )
            .unwrap();
        let process = manager.get(&observed.id).unwrap();
        let state = lock(&process.state.0);
        let registry = lock(&manager.registry);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (count_tx, count_rx) = std::sync::mpsc::channel();
        let count = thread::scope(|scope| {
            scope.spawn(|| {
                started_tx.send(()).unwrap();
                count_tx.send(manager.running_count()).unwrap();
            });
            started_rx.recv().unwrap();
            let count = count_rx.recv_timeout(Duration::from_secs(2));
            // always release both locks before the worker is joined, even on failure.
            drop(registry);
            drop(state);
            count
        });
        manager.close();
        assert_eq!(count, Ok(1));
        assert_eq!(manager.running_count(), 0);
    }

    #[test]
    fn running_count_tracks_admission_and_lifecycle_settlement() {
        let observations = Arc::new(Mutex::new(Vec::new()));
        let manager: Arc<Manager> = Arc::new_cyclic(|weak: &std::sync::Weak<Manager>| {
            let weak = weak.clone();
            let observations = observations.clone();
            tracked(move |_| {
                lock(&observations).push(weak.upgrade().unwrap().running_count());
                Ok(())
            })
        });
        let cancel = AtomicBool::new(false);
        let root = tempfile::tempdir().unwrap();
        assert!(
            manager
                .run(
                    "true",
                    &root.path().join("missing"),
                    Duration::ZERO,
                    &cancel
                )
                .is_err()
        );
        assert_eq!(manager.running_count(), 0);
        for _ in 0..MAX_RETAINED + 2 {
            let result = manager
                .run("exit 7", Path::new("/"), Duration::from_secs(5), &cancel)
                .unwrap();
            assert!(!result.running);
            assert_eq!(manager.running_count(), 0);
        }
        assert_eq!(manager.list().len(), MAX_RETAINED);
        assert_eq!(*lock(&observations), vec![1; 2 * (MAX_RETAINED + 2)]);
    }

    #[test]
    fn running_count_skips_shells_that_ended() {
        let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let cancel = AtomicBool::new(false);
        // only the command that ends is waited for.
        for (command, wait) in [("sleep 30", 0), ("true", 5), ("sleep 30", 0)] {
            manager
                .run(command, Path::new("/"), Duration::from_secs(wait), &cancel)
                .unwrap();
        }
        let running = |list: Vec<Info>| list.iter().filter(|shell| shell.running).count();
        assert_eq!(manager.list().len(), 3);
        assert_eq!(manager.running_count(), 2);
        assert_eq!(manager.running_count(), running(manager.list()));
        manager.close();
        assert_eq!(manager.running_count(), 0);
    }

    #[test]
    fn shell_wait_preserves_output_on_a_busy_sibling_and_mid_wait_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let cancelled = AtomicBool::new(false);
        let start = |body: &str| {
            manager
                .run(
                    &format!("while [ ! -f start ]; do sleep .01; done; {body}"),
                    dir.path(),
                    Duration::ZERO,
                    &cancelled,
                )
                .unwrap()
                .id
        };
        let ids = [
            start("printf first"),
            start("printf second; while [ ! -f done ]; do sleep .01; done"),
        ];
        std::fs::write(dir.path().join("start"), "").unwrap();
        let first = manager.get(&ids[0]).unwrap();
        let second = manager.get(&ids[1]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        assert!(
            first
                .await_state(deadline, &cancelled, true)
                .ended
                .is_some()
        );
        let held = lock(&second.observation);
        assert!(
            manager
                .wait(&ids, Duration::ZERO, &cancelled)
                .unwrap_err()
                .0
                .contains("being observed")
        );
        drop(held);
        std::thread::scope(|scope| {
            let refs = Arc::strong_count(&second);
            let waiting = scope.spawn(|| manager.wait(&ids, Duration::from_secs(10), &cancelled));
            while Arc::strong_count(&second) <= refs {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            cancelled.store(true, Ordering::Release);
            manager.wake();
            assert!(
                waiting
                    .join()
                    .unwrap()
                    .unwrap_err()
                    .0
                    .contains("interrupted")
            );
        });
        assert_eq!(manager.running_count(), 1);
        std::fs::write(dir.path().join("done"), "").unwrap();
        let rows = manager
            .wait(&ids, Duration::from_secs(5), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(rows[0].output, "first");
        assert_eq!(rows[1].output, "second");
        assert!(rows.iter().all(|r| r.exit_code == Some(0)));
        manager.close();
    }

    #[test]
    fn shell_wait_counts_the_gap_in_a_flooded_buffer_only_once() {
        let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let observed = manager
            .run(
                r"head -c 2097152 /dev/zero | tr '\0' x",
                Path::new("/"),
                Duration::from_secs(10),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(observed.truncated);
        let rows = vec![observed; 4];
        let data = crate::cap::shell_wait(&rows, 0, false, crate::Returns::Data)
            .unwrap()
            .data
            .unwrap();
        for row in data["results"].as_array().unwrap() {
            let text = row["output"].as_str().unwrap();
            let (head, gap) = text.split_once("\n[").unwrap();
            let (count, tail) = gap.split_once(" bytes omitted]\n").unwrap();
            assert_eq!(text.matches("bytes omitted").count(), 1);
            assert_eq!(
                head.len() + count.parse::<usize>().unwrap() + tail.len(),
                2 << 20
            );
        }
        manager.close();
    }

    #[test]
    fn flooded_buffer_keeps_the_latest_output() {
        let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let observed = manager
            .run(
                "head -c 3200000 /dev/zero | tr '\\0' x; printf END",
                Path::new("/"),
                Duration::from_secs(10),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(!observed.running);
        assert!(observed.truncated);
        let marker = format!("\n[{} bytes omitted]\n", 3_200_003 - MAX_BUFFERED);
        assert_eq!(observed.output.len(), MAX_BUFFERED + marker.len());
        assert!(observed.output.contains(&marker));
        assert!(observed.output.ends_with("xxxEND"));
        assert_eq!(observed.facts().output_bytes, 3_200_003);
        manager.close();
    }

    #[test]
    fn unread_output_of_an_exited_shell_keeps_it_unsettled() {
        let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let cancel = AtomicBool::new(false);
        let id = manager
            .run(
                "sleep 0.2; printf unread",
                Path::new("/"),
                Duration::ZERO,
                &cancel,
            )
            .unwrap()
            .id;
        let process = manager.get(&id).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while process.running() || process.state.0.lock().unwrap().output_end == OutputEnd::Pending
        {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(!manager.settled());
        let observed = manager.poll(&id, Duration::ZERO, &cancel).unwrap();
        assert_eq!(observed.output, "unread");
        assert!(manager.settled());
        manager.close();
    }

    #[test]
    fn flooded_buffer_keeps_the_first_output_and_counts_all_of_it() {
        let manager = Manager::new(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let observed = manager
            .run(
                "seq 1 300000",
                Path::new("/"),
                Duration::from_secs(30),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(!observed.running);
        assert!(observed.truncated);
        assert!(observed.output.starts_with("1\n2\n3\n"));
        assert!(observed.output.ends_with("299999\n300000\n"));
        assert!(observed.output.len() <= MAX_BUFFERED + 64);
        let facts = observed.facts();
        assert_eq!(facts.output_bytes, 1_988_895);
        assert_eq!(facts.output_lines, 300_000);
        let omitted = 1_988_895 - (MAX_BUFFERED as u64);
        assert!(
            observed
                .output
                .contains(&format!("\n[{omitted} bytes omitted]\n"))
        );
        manager.close();
    }

    fn completed_process(command: &str) -> Process {
        let environment = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let process =
            Process::spawn("fixture".into(), command, Path::new("/"), &environment).unwrap();
        let observed = process.observe(Duration::from_secs(2), &AtomicBool::new(false), false);
        assert_eq!(observed.exit_code, Some(7));
        assert!(observed.output.contains("done"));
        process
    }

    fn await_waiter(process: &Process) {
        let until = Instant::now() + Duration::from_secs(2);
        while !process.threads.lock().unwrap()[1].is_finished() {
            assert!(
                Instant::now() < until,
                "completed shell retained its waiter thread"
            );
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn completed_waiter_exits_before_cleanup_and_leader_is_reaped_after_stop() {
        use rustix::process::{WaitId, WaitIdOptions, waitid};
        let process = completed_process("printf done; exit 7");
        await_waiter(&process);
        let pid = rustix::process::Pid::from_raw(process.pid.as_raw()).unwrap();
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
        assert!(waitid(WaitId::Pid(pid), options).unwrap().is_some());
        process.stop(false);
        process.stop(true);
        assert!(matches!(
            waitid(WaitId::Pid(pid), options),
            Err(rustix::io::Errno::CHILD)
        ));
    }

    #[test]
    fn completed_waiter_exits_even_when_descendant_holds_output() {
        let process = completed_process("sleep 30 & printf done; exit 7");
        await_waiter(&process);
        assert!(!process.threads.lock().unwrap()[0].is_finished());
        let start = Instant::now();
        process.stop(true);
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(process.threads.lock().unwrap().is_empty());
    }

    #[test]
    #[ignore = "manual completed-shell resource comparison"]
    fn bench_retained_completed_shell_threads() {
        for count in [1, 8, 32] {
            let mut times = Vec::new();
            let processes: Vec<_> = (0..count)
                .map(|_| {
                    let start = Instant::now();
                    let process = completed_process("printf done; exit 7");
                    times.push(start.elapsed());
                    process
                })
                .collect();
            // observe has seen EOF; allow the reader to return before counting.
            let until = Instant::now() + Duration::from_secs(2);
            while processes
                .iter()
                .any(|p| !p.threads.lock().unwrap()[0].is_finished())
            {
                assert!(Instant::now() < until);
                thread::sleep(Duration::from_millis(1));
            }
            thread::sleep(Duration::from_millis(20));
            let waiters = processes
                .iter()
                .filter(|p| !p.threads.lock().unwrap()[1].is_finished())
                .count();
            times.sort();
            let cleanup = Instant::now();
            drop(processes);
            println!(
                "retained_shells={count} live_waiters={waiters} run_p50_us={} run_p95_us={} cleanup_us={}",
                times[times.len() / 2].as_micros(),
                times[times.len() * 95 / 100].as_micros(),
                cleanup.elapsed().as_micros()
            );
        }
    }

    #[test]
    fn a_wake_ends_an_observation_cancelled_while_it_waits() {
        let environment: BTreeMap<String, String> =
            [("PATH".to_owned(), "/usr/bin:/bin".to_owned())].into();
        let manager = Manager::new(environment);
        let cancelled = AtomicBool::new(false);
        let id = manager
            .run("sleep 5", Path::new("/"), Duration::ZERO, &cancelled)
            .unwrap()
            .id;
        let took = thread::scope(|scope| {
            let observer = scope.spawn(|| {
                let begun = Instant::now();
                manager
                    .poll(&id, Duration::from_secs(5), &cancelled)
                    .unwrap();
                begun.elapsed()
            });
            thread::sleep(Duration::from_millis(50));
            cancelled.store(true, Ordering::Release);
            manager.wake();
            observer.join().unwrap()
        });
        // without the wake it would wait for its recheck.
        assert!(took < OBSERVATION_RECHECK, "{took:?}");
        manager.close();
    }
    #[test]
    fn programs_resolve_through_the_child_path_as_execvp_does() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        for dir in ["plain", "tools", "work/bin"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        std::fs::write(root.path().join("plain/bash"), "not executable").unwrap();
        for exe in ["tools/bash", "work/bin/bash", "work/bash"] {
            let path = root.path().join(exe);
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let work = root.path().join("work");
        let env = |path: String| BTreeMap::from([("PATH".to_string(), path)]);
        let plain = root.path().join("plain").display().to_string();
        let tools = root.path().join("tools").display().to_string();
        // a file that is not executable is passed over, as a missing directory is.
        assert_eq!(
            program("bash", &work, &env(format!("/missing:{plain}:{tools}"))),
            root.path().join("tools/bash")
        );
        // relative and empty entries name the child's working directory.
        assert_eq!(
            program("bash", &work, &env("bin".into())),
            work.join("bin/bash")
        );
        assert_eq!(
            program("bash", &work, &env(format!(":{tools}"))),
            work.join("bash")
        );
        assert_eq!(
            program("bash", &work, &env("/missing".into())),
            PathBuf::from("bash")
        );
        assert_eq!(
            program("bash", &work, &BTreeMap::new()),
            PathBuf::from("bash")
        );
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn group_members_count_live_processes_but_not_zombies() {
        let environment = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        // the subshell never reaps its child, which stays a zombie member.
        let process = Process::spawn(
            "members".into(),
            "(sleep 0 & echo $!; exec sleep 30) &",
            Path::new("/"),
            &environment,
        )
        .unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        while !output.ends_with('\n') {
            assert!(Instant::now() < until, "no zombie pid in {output:?}");
            let observed =
                process.observe(Duration::from_millis(50), &AtomicBool::new(false), false);
            output.push_str(&observed.output);
        }
        let zombie = format!("/proc/{}/stat", output.trim());
        let state = || {
            let stat = std::fs::read_to_string(&zombie).unwrap_or_default();
            stat.rsplit_once(") ")
                .and_then(|(_, rest)| rest.split(' ').next())
                .map(str::to_owned)
        };
        while state().as_deref() != Some("Z") || process.running() {
            assert!(Instant::now() < until, "member did not become a zombie");
            thread::sleep(Duration::from_millis(1));
        }
        // the zombie leader and the zombie member are not counted.
        assert_eq!(live_members(process.pid), Some(1));
        assert!(members_remain(process.pid));
        process.stop(true);
        let alone = completed_process("printf done; exit 7");
        assert_eq!(live_members(alone.pid), Some(0));
        assert!(!members_remain(alone.pid));
    }
    #[test]
    fn waiter_start_failure_kills_and_reaps_provisional_group_and_joins_reader() {
        let root = tempfile::tempdir().unwrap();
        let pid_file = root.path().join("pid");
        let before = Instant::now();
        let result = Process::spawn_with(
            "fixture".into(),
            "echo $$ > pid; sleep 30 & wait",
            root.path(),
            &std::env::vars().collect(),
            |_job| {
                let until = Instant::now() + Duration::from_secs(2);
                // the redirection creates the file before echo writes it.
                while !std::fs::read_to_string(&pid_file).is_ok_and(|pid| pid.ends_with('\n')) {
                    assert!(Instant::now() < until);
                    thread::sleep(Duration::from_millis(2));
                }
                Err(std::io::Error::other("injected waiter creation failure"))
            },
        );
        assert!(result.is_err());
        assert!(before.elapsed() < Duration::from_secs(3));
        let pid: i32 = std::fs::read_to_string(pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(
            nix::sys::signal::kill(Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        );
    }

    struct TracedReader {
        state: Arc<(Mutex<State>, Condvar)>,
        /// The reader thread's `/proc` status file.
        #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
        status: PathBuf,
        thread: JoinHandle<()>,
    }
    /// The output reader of `pipe` on a thread of its own.
    fn traced_reader(pipe: PipeReader) -> TracedReader {
        let (woken, wake) = std::io::pipe().unwrap();
        let state = Arc::new((
            Mutex::new(State {
                reader_wake: Some(wake),
                ..State::default()
            }),
            Condvar::new(),
        ));
        let output_state = state.clone();
        let (task, named) = std::sync::mpsc::channel();
        let thread = thread::spawn(move || {
            // only linux has the link; elsewhere no test reads the status.
            task.send(std::fs::read_link("/proc/thread-self").unwrap_or_default())
                .unwrap();
            read_output(pipe, &woken, &output_state);
        });
        let status = Path::new("/proc")
            .join(named.recv().unwrap())
            .join("status");
        TracedReader {
            state,
            status,
            thread,
        }
    }
    /// The state once the reader has drained; a reader that never does
    /// fails the test instead of hanging it.
    fn drained(state: &(Mutex<State>, Condvar)) -> std::sync::MutexGuard<'_, State> {
        let (state, timeout) = state
            .1
            .wait_timeout_while(lock(&state.0), Duration::from_secs(10), |s| {
                s.output_end == OutputEnd::Pending
            })
            .unwrap();
        assert!(!timeout.timed_out(), "the output reader did not end");
        state
    }
    #[cfg(target_os = "linux")]
    fn voluntary_switches(status: &Path) -> u64 {
        let status = std::fs::read_to_string(status).unwrap();
        status
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_quiet_output_reader_does_not_wake() {
        let (pipe, writer) = std::io::pipe().unwrap();
        let reader = traced_reader(pipe);
        let before = voluntary_switches(&reader.status);
        // a measurement window, not a wait for an event: it spans several
        // of the reader's old 100 ms polls. one switch is the reader
        // blocking for the first time.
        thread::sleep(Duration::from_millis(350));
        let woke = voluntary_switches(&reader.status) - before;
        assert!(woke <= 1, "a reader of a quiet pipe woke {woke} times");
        drop(writer);
        drop(drained(&reader.state));
        reader.thread.join().unwrap();
    }
    #[test]
    fn output_arrives_in_order_and_a_closed_pipe_ends_the_reader() {
        let (pipe, mut writer) = std::io::pipe().unwrap();
        let reader = traced_reader(pipe);
        writer.write_all(b"first\n").unwrap();
        writer.write_all(b"second\n").unwrap();
        drop(writer);
        let state = drained(&reader.state);
        assert_eq!(state.output_end, OutputEnd::Eof);
        assert_eq!(state.head, b"first\nsecond\n");
        assert_eq!(state.newlines, 2);
        drop(state);
        reader.thread.join().unwrap();
    }
    #[test]
    fn a_stop_ends_a_reader_whose_pipe_stays_open_and_keeps_its_output() {
        let (pipe, mut writer) = std::io::pipe().unwrap();
        let reader = traced_reader(pipe);
        // an escaped descendant keeps `writer` open past the stop.
        writer.write_all(b"last words").unwrap();
        stop_reader(&reader.state);
        let state = drained(&reader.state);
        assert_eq!(state.output_end, OutputEnd::Aborted);
        assert_eq!(state.head, b"last words");
        assert!(
            state.reader_wake.is_none(),
            "an ended reader keeps its wake"
        );
        drop(state);
        reader.thread.join().unwrap();
        drop(writer);
    }

    #[test]
    fn exited_process_does_not_end_its_utf8_output_stream() {
        assert_eq!(split_output_after_exit(true), r#"{"text":"café"}"#);
        // Interactive output deliberately flushes on exit. This remains
        // byte-for-byte compatible; only machine consumers opt into EOF.
        assert_eq!(split_output_after_exit(false), r#"{"text":"caf��"}"#);
    }

    fn split_output_after_exit(complete_output: bool) -> String {
        let root = tempfile::tempdir().unwrap();
        // The descendant belongs to this synthetic process group and its
        // gate has an independent finite upper limit if the test fails.
        let command = r#"printf '{"text":"caf\303'
        (
            i=0
            while [ ! -f release ] && [ "$i" -lt 500 ]; do i=$((i+1)); sleep .01; done
            [ -f release ] && printf '\251"}'
        ) &
        exit 0"#;
        let process = Process::spawn(
            "sh-test".into(),
            command,
            root.path(),
            &BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let ended = process.await_exit(Duration::from_secs(3), &cancel);
        assert!(ended.ended.is_some());
        assert_eq!(ended.exit_code, Some(0));
        drop(ended);
        let deadline = Instant::now() + Duration::from_secs(3);
        while lock(&process.state.0).written == 0 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(lock(&process.state.0).output_end, OutputEnd::Pending);
        let first = process.observe(Duration::ZERO, &cancel, complete_output);
        assert!(!first.running);
        assert_eq!(first.exit_code, Some(0));
        assert_eq!(first.output_end, OutputEnd::Pending);
        let encoding = if complete_output {
            OutputEncoding::Utf8
        } else {
            OutputEncoding::Lossy
        };
        assert_eq!(first.output_encoding, encoding);
        assert_eq!(lock(&process.state.0).output_end, OutputEnd::Pending);
        std::fs::write(root.path().join("release"), b"").unwrap();
        let state = drained(&process.state);
        assert_eq!(state.output_end, OutputEnd::Eof);
        drop(state);
        let second = process.observe(Duration::ZERO, &cancel, complete_output);
        assert_eq!(second.output_end, OutputEnd::Eof);
        assert_eq!(second.output_encoding, encoding);
        let output = first.output + &second.output;
        eprintln!("exited before EOF, exact combined output={output:?}");
        process.stop(true);
        output
    }

    #[test]
    fn output_completion_is_independent_of_process_exit_and_wire_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let manager =
            Manager::for_machine_output(BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]));
        let cancel = AtomicBool::new(false);
        let first = manager
            .run(
                r#"printf valid; exec >/dev/null 2>&1
            i=0
            while [ ! -f release ] && [ "$i" -lt 500 ]; do i=$((i+1)); sleep .01; done
            [ -f release ]"#,
                root.path(),
                Duration::ZERO,
                &cancel,
            )
            .unwrap();
        let process = manager.get(&first.id).unwrap();
        drop(drained(&process.state));
        let second = manager.poll(&first.id, Duration::ZERO, &cancel).unwrap();
        assert!(second.running);
        assert_eq!(second.output_end, OutputEnd::Eof);
        let mut output = first.output;
        output.push_str(&second.output);
        assert_eq!(output, "valid");
        let mut ordinary = second.clone();
        ordinary.output_end = OutputEnd::Pending;
        ordinary.output_encoding = OutputEncoding::Lossy;
        assert_eq!(
            serde_json::to_value(ordinary).unwrap(),
            serde_json::to_value(&second).unwrap()
        );
        std::fs::write(root.path().join("release"), b"").unwrap();
        let final_observation = manager
            .poll(&first.id, Duration::from_secs(3), &cancel)
            .unwrap();
        assert_eq!(final_observation.exit_code, Some(0));
        assert!(!final_observation.running);
        assert_eq!(final_observation.output_end, OutputEnd::Eof);
        assert_eq!(final_observation.output_encoding, OutputEncoding::Utf8);
        assert!(manager.settled());
    }
}

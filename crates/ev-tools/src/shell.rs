//! Session-owned process groups. Observations consume buffered output.
use crate::{Result, ToolError};
use ev_protocol::ShellFacts;
use nix::poll::{PollFd, PollFlags, poll};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::os::fd::AsFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_ACTIVE: usize = 8;
const MAX_RETAINED: usize = 32;
const MAX_BUFFERED: usize = 1 << 20;

#[derive(Debug, Clone, Serialize)]
pub struct Observation {
    pub id: String,
    pub running: bool,
    pub exit_code: Option<i64>,
    pub output: String,
    #[serde(skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip)]
    pub elapsed: Duration,
    #[serde(skip)]
    output_bytes: u64,
    #[serde(skip)]
    output_lines: u64,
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

struct State {
    output: Vec<u8>,
    truncated: bool,
    exit_code: Option<i64>,
    ended: Option<Instant>,
    drained: bool,
    stop_reader: Option<Instant>,
}
/// How often an observation checks again for a cancel flag set without
/// [`Manager::wake`].
const OBSERVATION_RECHECK: Duration = Duration::from_millis(250);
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
}
struct Registry {
    next: u64,
    closed: bool,
    processes: VecDeque<Arc<Process>>,
}

pub struct Manager {
    registry: Mutex<Registry>,
    environment: BTreeMap<String, String>,
    /// Counts shells starting and exiting, for summaries that show how
    /// many run.
    changes: Arc<AtomicU64>,
}
impl Manager {
    pub fn new(environment: BTreeMap<String, String>) -> Self {
        Self {
            registry: Mutex::new(Registry {
                next: 0,
                closed: false,
                processes: VecDeque::new(),
            }),
            environment,
            changes: Arc::default(),
        }
    }
    /// Count starts and exits in `changes` instead.
    pub fn count_changes(&mut self, changes: Arc<AtomicU64>) {
        self.changes = changes;
    }
    pub fn reserve_id(&self, id: &str) {
        if let Some(id) = id.strip_prefix("sh").and_then(|s| s.parse::<u64>().ok()) {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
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
            let active = registry.processes.iter().filter(|p| p.running()).count();
            if active >= MAX_ACTIVE {
                return Err(ToolError(format!(
                    "{active} shell processes are running; stop one first"
                )));
            }
            while registry.processes.len() >= MAX_RETAINED {
                let Some(index) = registry.processes.iter().position(|p| !p.running()) else {
                    break;
                };
                registry.processes.remove(index);
            }
            registry.next = registry
                .next
                .checked_add(1)
                .ok_or_else(|| ToolError("shell handles exhausted".into()))?;
            let process = Arc::new(Process::spawn(
                format!("sh{}", registry.next),
                command,
                directory,
                &self.environment,
                self.changes.clone(),
            )?);
            registry.processes.push_back(process.clone());
            self.changes.fetch_add(1, Ordering::Release);
            process
        };
        Ok(process.observe(wait, cancelled))
    }
    pub fn poll(&self, id: &str, wait: Duration, cancelled: &AtomicBool) -> Result<Observation> {
        Ok(self.get(id)?.observe(wait, cancelled))
    }
    pub fn stop(&self, id: &str, force: bool, cancelled: &AtomicBool) -> Result<Observation> {
        let process = self.get(id)?;
        process.stop(force);
        Ok(process.observe(Duration::ZERO, cancelled))
    }
    pub fn list(&self) -> Vec<Info> {
        self.registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .processes
            .iter()
            .map(|p| Info {
                id: p.id.clone(),
                command: p.command.clone(),
                dir: p.dir.clone(),
                running: p.running(),
                pid: u32::try_from(p.pid.as_raw()).expect("positive Unix pid"),
                started: Some(p.started_wall),
                exit_code: p
                    .state
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .exit_code
                    .and_then(|code| i32::try_from(code).ok()),
            })
            .collect()
    }
    /// Whether no shell runs and every shell's output was read: dropping
    /// the shells then loses nothing a later poll would show.
    pub fn settled(&self) -> bool {
        self.registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .processes
            .iter()
            .all(|process| {
                let state = process
                    .state
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.exit_code.is_some() && state.output.is_empty() && !state.truncated
            })
    }
    /// Wake every observation so it sees a cancel flag set since it began
    /// waiting; set the flag first.
    pub fn wake(&self) {
        let processes: Vec<_> = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .processes
            .iter()
            .cloned()
            .collect();
        for process in processes {
            // an observation between its flag check and its wait holds the
            // state lock, so taking it first loses no wakeup.
            drop(
                process
                    .state
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
            process.state.1.notify_all();
        }
    }
    pub fn close(&self) {
        let processes = {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if registry.closed {
                return;
            }
            registry.closed = true;
            registry.processes.iter().cloned().collect::<Vec<_>>()
        };
        thread::scope(|scope| {
            for process in processes {
                scope.spawn(move || process.stop(false));
            }
        });
    }
    fn get(&self, id: &str) -> Result<Arc<Process>> {
        self.registry
            .lock()
            .map_err(|_| ToolError("shell registry failed".into()))?
            .processes
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| {
                ToolError(format!(
                    "no shell process {id:?}; list shows the current ones"
                ))
            })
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
        self.state
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop_reader = Some(Instant::now());
        self.state.1.notify_all();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        if let Some(mut child) = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = child.wait();
        }
    }
}
impl Process {
    fn spawn(
        id: String,
        command: &str,
        directory: &Path,
        environment: &BTreeMap<String, String>,
        changes: Arc<AtomicU64>,
    ) -> Result<Self> {
        Self::spawn_with(id, command, directory, environment, changes, |job| {
            thread::Builder::new()
                .name("ev-shell-wait".into())
                .spawn(job)
        })
    }
    fn spawn_with(
        id: String,
        command: &str,
        directory: &Path,
        environment: &BTreeMap<String, String>,
        changes: Arc<AtomicU64>,
        start_waiter: impl FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<JoinHandle<()>>,
    ) -> Result<Self> {
        let (reader, writer) = std::io::pipe()?;
        let child = Command::new(program("bash", directory, environment))
            .args(["-c", command])
            .current_dir(directory)
            .env_clear()
            .envs(environment)
            .stdin(std::process::Stdio::null())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .process_group(0)
            .spawn()?;
        let pid = Pid::from_raw(i32::try_from(child.id()).expect("Unix PID fits in pid_t"));
        let state = Arc::new((
            Mutex::new(State {
                output: Vec::new(),
                truncated: false,
                exit_code: None,
                ended: None,
                drained: false,
                stop_reader: None,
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
                .spawn(move || read_output(reader, &output_state))?,
        );
        let exit_state = state.clone();
        let waiter = start_waiter(Box::new(move || {
            // observe exit without reaping: the leader anchors ownership of the
            // process-group id until `stop` sends its final group signal, and
            // a finished shell then keeps no thread.
            let exit = wait_exit(pid);
            let mut state = exit_state
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.exit_code = Some(exit);
            state.ended = Some(Instant::now());
            changes.fetch_add(1, Ordering::Release);
            exit_state.1.notify_all();
        }))?;
        let output_reader = provisional.reader.take().expect("spawned output reader");
        provisional.armed = false;
        Ok(Self {
            id,
            command: command.into(),
            dir: directory.display().to_string(),
            pid,
            started: Instant::now(),
            started_wall: chrono::Utc::now().into(),
            state,
            observation: Mutex::new(()),
            threads: Mutex::new(vec![output_reader, waiter]),
            child,
            stopped: Mutex::new(false),
        })
    }
    fn running(&self) -> bool {
        self.state
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .exit_code
            .is_none()
    }
    fn observe(&self, wait: Duration, cancelled: &AtomicBool) -> Observation {
        let _observation = self
            .observation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let deadline = Instant::now() + wait;
        let mut state = self
            .state
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while state.exit_code.is_none()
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
        if state.exit_code.is_some() && !state.drained {
            state = self
                .state
                .1
                .wait_timeout_while(state, Duration::from_millis(100), |s| !s.drained)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        let bytes = std::mem::take(&mut state.output);
        let output_bytes = bytes.len() as u64;
        let output_lines = bytes
            .iter()
            .fold(0u64, |lines, byte| lines + u64::from(*byte == b'\n'))
            + u64::from(!bytes.is_empty() && bytes.last() != Some(&b'\n'));
        let output = String::from_utf8_lossy(&bytes).into_owned();
        Observation {
            id: self.id.clone(),
            running: state.exit_code.is_none(),
            exit_code: state.exit_code,
            output,
            output_bytes,
            output_lines,
            truncated: std::mem::take(&mut state.truncated),
            elapsed: state
                .ended
                .unwrap_or_else(Instant::now)
                .saturating_duration_since(self.started),
        }
    }
    fn stop(&self, force: bool) {
        let mut stopped = self
            .stopped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *stopped {
            return;
        }
        if !force {
            let _ = killpg(self.pid, Signal::SIGTERM);
            let state = self
                .state
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            drop(
                self.state
                    .1
                    .wait_timeout_while(state, Duration::from_secs(2), |s| s.exit_code.is_none())
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
        // descendants can survive the group leader; always signal the entire group.
        let _ = killpg(self.pid, Signal::SIGKILL);
        // an escaped descendant can retain the pipe; shutdown closes our reader.
        self.state
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop_reader = Some(Instant::now());
        self.state.1.notify_all();
        for thread in self
            .threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            let _ = thread.join();
        }
        if let Some(mut child) = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = child.wait();
        }
        *stopped = true;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop(false);
    }
}

fn read_output(mut reader: std::io::PipeReader, output_state: &(Mutex<State>, Condvar)) {
    let mut buffer = vec![0; 32 << 10];
    loop {
        if output_state
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop_reader
            .is_some_and(|stopped| stopped.elapsed() >= Duration::from_millis(100))
        {
            break;
        }
        let mut descriptors = [PollFd::new(
            reader.as_fd(),
            PollFlags::POLLIN | PollFlags::POLLHUP,
        )];
        match poll(&mut descriptors, 100u16) {
            Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
            Err(_) => break,
            Ok(_) => {}
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                let mut state = output_state
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.output.extend_from_slice(&buffer[..n]);
                if state.output.len() > MAX_BUFFERED {
                    let excess = state.output.len() - MAX_BUFFERED;
                    state.output.drain(..excess);
                    state.truncated = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    output_state
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .drained = true;
    output_state.1.notify_all();
}

fn wait_exit(pid: Pid) -> i64 {
    use rustix::process::{WaitId, WaitIdOptions, waitid};
    let pid = rustix::process::Pid::from_raw(pid.as_raw()).expect("spawned child PID is positive");
    loop {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOWAIT,
        ) {
            Ok(Some(status)) => {
                return i64::from(
                    status
                        .exit_status()
                        .unwrap_or_else(|| -status.terminating_signal().unwrap_or(1)),
                );
            }
            Err(rustix::io::Errno::INTR) => {}
            _ => return -1,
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

    fn completed_process(command: &str) -> Process {
        let environment = BTreeMap::from([("PATH".into(), "/usr/bin:/bin".into())]);
        let process = Process::spawn(
            "fixture".into(),
            command,
            Path::new("/"),
            &environment,
            Arc::default(),
        )
        .unwrap();
        let observed = process.observe(Duration::from_secs(2), &AtomicBool::new(false));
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
            Arc::default(),
            |_job| {
                let until = Instant::now() + Duration::from_secs(2);
                while !pid_file.exists() {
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
}

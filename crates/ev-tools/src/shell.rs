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
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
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
#[derive(Debug, Clone, Serialize)]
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
        }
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
            )?);
            registry.processes.push_back(process.clone());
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
impl Process {
    fn spawn(
        id: String,
        command: &str,
        directory: &Path,
        environment: &BTreeMap<String, String>,
    ) -> Result<Self> {
        let (reader, writer) = std::io::pipe()?;
        let mut child = Command::new("bash")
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
        let output_state = state.clone();
        let output_reader = thread::spawn(move || read_output(reader, &output_state));
        let exit_state = state.clone();
        let waiter = thread::spawn(move || {
            use std::os::unix::process::ExitStatusExt;
            let exit = match child.wait() {
                Ok(status) => i64::from(
                    status
                        .code()
                        .unwrap_or_else(|| -status.signal().unwrap_or(1)),
                ),
                Err(_) => -1,
            };
            let mut state = exit_state
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.exit_code = Some(exit);
            state.ended = Some(Instant::now());
            exit_state.1.notify_all();
        });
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
            let remaining = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(10));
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
        for thread in self
            .threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            let _ = thread.join();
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

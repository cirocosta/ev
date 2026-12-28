use super::process;
use super::tunnel::ConnectError;
use super::tunnel::{Worker, master_args};
use super::{Tunnel, literal_alias, shell_quote, validate_path};
use crate::{Error, bundle};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const DISCOVER: &str = include_str!("scripts/discover.sh");
const START: &str = include_str!("scripts/start.sh");
const INSTALL: &str = include_str!("scripts/install.sh");
const CLEANUP: &str = include_str!("scripts/cleanup.sh");

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Request {
    pub id: String,
    pub host: String,
    pub config: String,
    pub socket: String,
    pub action: String,
    pub previous: String,
}

impl Request {
    pub fn validate(&self) -> Result<(), Error> {
        if !literal_alias(&self.id) || !literal_alias(&self.host) {
            return Err(Error(
                "use a literal SSH alias or user@host and a valid operation id".into(),
            ));
        }
        if !matches!(self.action.as_str(), "check" | "start" | "install") {
            return Err(Error("action must be check, start or install".into()));
        }
        self.worker(if self.socket.is_empty() {
            "/placeholder"
        } else {
            &self.socket
        })
        .validate_endpoint()
    }

    fn worker(&self, socket: &str) -> Worker {
        Worker {
            name: "onboarding".into(),
            host: self.host.clone(),
            config: self.config.clone(),
            socket: socket.into(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Operation {
    pub id: String,
    pub state: String,
    pub phase: String,
    pub message: String,
    pub socket: String,
    pub host: String,
    pub config: String,
    pub os: String,
    pub arch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Discovery {
    socket: String,
    binary: String,
    os: String,
    arch: String,
    endpoint: String,
}

struct Record {
    request: Request,
    operation: Operation,
    discovery: Option<Discovery>,
    consumed: bool,
    active: bool,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
struct State {
    records: HashMap<String, Record>,
    order: VecDeque<String>,
    closed: bool,
}

struct Inner {
    state: Mutex<State>,
    bundle_id: String,
    bin_dir: PathBuf,
}

/// One host-local onboarding controller. Setup requires a matching completed
/// check, and rechecks the target immediately before making remote changes.
pub struct Onboarding {
    inner: Arc<Inner>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Default for Onboarding {
    fn default() -> Self {
        let bin = std::env::current_exe()
            .ok()
            .and_then(|path| path.canonicalize().ok())
            .and_then(|path| path.parent().map(Path::to_owned))
            .unwrap_or_default();
        Self::new(option_env!("EV_WORKER_BUNDLE_ID").unwrap_or("").into(), bin)
    }
}

/// Why an operation did not begin.
#[derive(Debug)]
pub enum Refusal {
    /// The id names an operation that ran a different request.
    Conflict,
    Invalid(Error),
}
impl From<Error> for Refusal {
    fn from(error: Error) -> Self {
        Self::Invalid(error)
    }
}

impl Onboarding {
    pub fn new(bundle_id: String, bin_dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                bundle_id,
                bin_dir,
            }),
            threads: Mutex::new(Vec::new()),
        }
    }

    /// Starts `request`, or returns the operation its id already names
    /// when it ran the same request, as a retry after a lost answer does.
    pub fn begin(&self, request: Request) -> Result<Operation, Refusal> {
        request.validate()?;
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| Error("SSH operation lock poisoned".into()))?;
        if state.closed {
            return Err(Error("server is stopping".into()).into());
        }
        if let Some(record) = state.records.get(&request.id) {
            if record.request == request {
                return Ok(record.operation.clone());
            }
            return Err(Refusal::Conflict);
        }
        if state.records.values().any(|record| record.active) {
            return Err(Error("another SSH operation is running".into()).into());
        }
        confirm(&mut state, &request)?;
        let operation = Operation {
            id: request.id.clone(),
            host: request.host.clone(),
            config: request.config.clone(),
            state: "running".into(),
            phase: "connecting".into(),
            ..Operation::default()
        };
        let cancel = Arc::new(AtomicBool::new(false));
        state.order.push_back(request.id.clone());
        state.records.insert(
            request.id.clone(),
            Record {
                request: request.clone(),
                operation: operation.clone(),
                discovery: None,
                consumed: false,
                active: true,
                cancel: Arc::clone(&cancel),
            },
        );
        if state.order.len() > 32
            && let Some(oldest) = state.order.pop_front()
        {
            state.records.remove(&oldest);
        }
        let inner = Arc::clone(&self.inner);
        // retain the state lock until the thread is registered, so close cannot
        // miss an operation that has already passed admission.
        let handle = thread::spawn(move || execute(&inner, &request, &cancel));
        let mut threads = self
            .threads
            .lock()
            .map_err(|_| Error("SSH thread lock poisoned".into()))?;
        let mut running = Vec::new();
        for previous in threads.drain(..) {
            if previous.is_finished() {
                let _ = previous.join();
            } else {
                running.push(previous);
            }
        }
        running.push(handle);
        *threads = running;
        Ok(operation)
    }

    pub fn get(&self, id: &str) -> Option<Operation> {
        self.inner
            .state
            .lock()
            .ok()?
            .records
            .get(id)
            .map(|record| record.operation.clone())
    }

    pub fn cancel(&self, id: &str) -> Option<Operation> {
        let mut state = self.inner.state.lock().ok()?;
        let record = state.records.get_mut(id)?;
        if record.operation.state == "running" {
            record.cancel.store(true, Ordering::Release);
            record.operation.state = "cancelled".into();
            record.operation.message = cancelled(&record.request.action).into();
        }
        Some(record.operation.clone())
    }

    pub fn close(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.closed = true;
            for record in state.records.values() {
                record.cancel.store(true, Ordering::Release);
            }
        }
        if let Ok(mut threads) = self.threads.lock() {
            for thread in threads.drain(..) {
                let _ = thread.join();
            }
        }
    }
}

impl Drop for Onboarding {
    fn drop(&mut self) {
        self.close();
    }
}

fn confirm(state: &mut State, request: &Request) -> Result<(), Error> {
    if request.action == "check" {
        return Ok(());
    }
    let previous = state
        .records
        .get_mut(&request.previous)
        .filter(|record| {
            !record.consumed
                && record.request.action == "check"
                && record.request.host == request.host
                && record.request.config == request.config
                && record.request.socket == request.socket
        })
        .ok_or_else(|| Error("run a matching check before confirming setup".into()))?;
    let expected = if request.action == "install" {
        "needs_install"
    } else {
        "needs_start"
    };
    if previous.operation.state != expected {
        return Err(Error("this check does not permit that setup action".into()));
    }
    previous.consumed = true;
    Ok(())
}

fn cancelled(action: &str) -> &'static str {
    if action == "check" {
        "SSH check cancelled"
    } else {
        "Setup cancelled; remote outcome is uncertain. Check the host before retrying."
    }
}

fn execute(inner: &Inner, request: &Request, cancel: &AtomicBool) {
    let deadline = Instant::now() + Duration::from_secs(120);
    let result = work(inner, request, cancel, deadline);
    let Ok(mut state) = inner.state.lock() else {
        return;
    };
    let Some(record) = state.records.get_mut(&request.id) else {
        return;
    };
    record.active = false;
    if record.operation.state == "cancelled" {
        return;
    }
    if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
        record.operation.state = "cancelled".into();
        record.operation.message = cancelled(&request.action).into();
        return;
    }
    match result {
        Ok(mut operation) => {
            operation.id.clone_from(&request.id);
            operation.host.clone_from(&request.host);
            operation.config.clone_from(&request.config);
            record.operation = operation;
        }
        Err(error) => {
            record.operation.state = "failed".into();
            record.operation.message = error.to_string();
            if request.action != "check" {
                record
                    .operation
                    .message
                    .push_str(". Remote outcome may be uncertain; check the host before retrying.");
            }
        }
    }
}

fn update(inner: &Inner, id: &str, phase: &str, message: &str) {
    if let Ok(mut state) = inner.state.lock()
        && let Some(record) = state.records.get_mut(id)
        && record.operation.state != "cancelled"
    {
        record.operation.phase = phase.into();
        record.operation.message = message.into();
    }
}

fn run_script(
    request: &Request,
    script: &str,
    args: &[&str],
    input: Option<File>,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<String, Error> {
    let worker = request.worker("/placeholder");
    let master = master_args(&worker, Path::new("none"));
    let mut options: Vec<String> = vec!["-T".into()];
    // preserve configured authentication/proxy settings while excluding all
    // master and automatic forward behavior from setup commands.
    let mut index = 6;
    while index < master.len() - 1 {
        let option = &master[index];
        let argument = &master[index + 1];
        if !(option == "-o" && argument.starts_with("ControlMaster=")) {
            options.extend([option.clone(), argument.clone()]);
        }
        index += 2;
    }
    for option in [
        "ControlMaster=no",
        "ControlPath=none",
        "RemoteCommand=none",
        "RequestTTY=no",
    ] {
        options.extend(["-o".into(), option.into()]);
    }
    let mut command = format!("sh -c {} sh", shell_quote(script));
    for argument in args {
        command.push(' ');
        command.push_str(&shell_quote(argument));
    }
    options.extend([request.host.clone(), command]);
    process::run(&options, input, cancel, timeout)
}

fn discover(request: &Request, cancel: &AtomicBool, deadline: Instant) -> Result<Discovery, Error> {
    let output = run_script(
        request,
        DISCOVER,
        &[&request.socket],
        None,
        cancel,
        remaining(deadline, Duration::from_secs(20)),
    )?;
    let parts: Vec<_> = output.trim_end_matches('\n').split('\n').collect();
    if parts.len() != 6 || parts[0] != "EVSSH2" {
        return Err(Error(
            "unexpected SSH discovery output; remove shell banners".into(),
        ));
    }
    let arch = match parts[4] {
        "x86_64" => "amd64",
        "aarch64" | "arm64" => "arm64",
        value => value,
    };
    let discovery = Discovery {
        socket: parts[1].into(),
        binary: parts[2].into(),
        os: parts[3].to_lowercase(),
        arch: arch.into(),
        endpoint: parts[5].into(),
    };
    request.worker(&discovery.socket).validate_endpoint()?;
    validate_path(&discovery.binary, true)?;
    Ok(discovery)
}

fn bind_discovery(inner: &Inner, request: &Request, discovery: &Discovery) -> Result<(), Error> {
    {
        let mut state = inner
            .state
            .lock()
            .map_err(|_| Error("SSH operation lock poisoned".into()))?;
        if request.action == "check" {
            if let Some(record) = state.records.get_mut(&request.id) {
                record.discovery = Some(discovery.clone());
            }
        } else if state
            .records
            .get(&request.previous)
            .and_then(|record| record.discovery.as_ref())
            != Some(discovery)
        {
            return Err(Error("remote executable, socket, platform or endpoint changed; run a new check before setup".into()));
        }
    }
    Ok(())
}

fn work(
    inner: &Inner,
    request: &Request,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<Operation, Error> {
    update(
        inner,
        &request.id,
        "checking",
        "Checking the selected SSH host",
    );
    let mut discovery = discover(request, cancel, deadline)?;
    bind_discovery(inner, request, &discovery)?;
    match Tunnel::connect_checked(
        &request.worker(&discovery.socket),
        cancel,
        remaining(deadline, Duration::from_secs(4)),
    ) {
        Ok(_) => return Ok(ready(&discovery)),
        Err(ConnectError::Mismatch(error)) => return Err(error),
        Err(ConnectError::Retry(_)) => {}
    }
    if request.action == "check" || discovery.endpoint != "absent" {
        return Ok(setup_needed(&discovery));
    }
    if request.action == "install" {
        if !discovery.binary.is_empty() {
            return Err(Error(
                "remote ev appeared since the check; run a new check before setup".into(),
            ));
        }
        if !request.socket.is_empty() {
            return Err(Error("new installations use a dedicated socket; clear the socket override and check again".into()));
        }
        let artifact = bundle::open_at(
            &inner.bin_dir,
            &inner.bundle_id,
            &discovery.os,
            &discovery.arch,
        )?;
        let file = File::open(&artifact.path)?;
        update(
            inner,
            &request.id,
            "installing",
            "Transferring the verified local worker bundle",
        );
        let output = upload(request, file, &artifact.sha256, cancel, deadline)?;
        let parts: Vec<_> = output.trim_end_matches('\n').split('\n').collect();
        if parts.len() != 3 || parts[0] != "EVINSTALL1" {
            return Err(Error(
                "unexpected installation output; remote outcome is uncertain".into(),
            ));
        }
        discovery.binary = parts[1].into();
        discovery.socket = parts[2].into();
        validate_path(&discovery.binary, false)?;
        request.worker(&discovery.socket).validate_endpoint()?;
    }
    if discovery.binary.is_empty() {
        return Err(Error(
            "remote executable disappeared; run a new check".into(),
        ));
    }
    update(
        inner,
        &request.id,
        "starting",
        "Starting Ev without replacing an existing server",
    );
    run_script(
        request,
        START,
        &[&discovery.binary, &discovery.socket, &request.action],
        None,
        cancel,
        remaining(deadline, Duration::from_secs(20)),
    )?;
    update(
        inner,
        &request.id,
        "verifying",
        "Waiting for the compatible Ev API",
    );
    while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
        match Tunnel::connect_checked(
            &request.worker(&discovery.socket),
            cancel,
            remaining(deadline, Duration::from_secs(4)),
        ) {
            Ok(_) => return Ok(ready(&discovery)),
            Err(ConnectError::Mismatch(error)) => return Err(error),
            Err(ConnectError::Retry(_)) => {}
        }
        thread::sleep(Duration::from_millis(300));
    }
    Err(Error("SSH setup cancelled or timed out".into()))
}

fn upload(
    request: &Request,
    input: File,
    digest: &str,
    cancel: &AtomicBool,
    deadline: Instant,
) -> Result<String, Error> {
    let mut nonce = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let mut token = String::with_capacity(64);
    for byte in nonce {
        let _ = write!(token, "{byte:02x}");
    }
    match run_script(
        request,
        INSTALL,
        &[digest, &token],
        Some(input),
        cancel,
        remaining(deadline, Duration::from_secs(90)),
    ) {
        Ok(output) => Ok(output),
        Err(error) => {
            let cleanup = AtomicBool::new(false);
            if let Err(cleanup_error) = run_script(
                request,
                CLEANUP,
                &[digest, &token],
                None,
                &cleanup,
                Duration::from_secs(10),
            ) {
                return Err(Error(format!(
                    "{error}; temporary upload cleanup failed: {cleanup_error}"
                )));
            }
            Err(error)
        }
    }
}

fn remaining(deadline: Instant, limit: Duration) -> Duration {
    limit.min(deadline.saturating_duration_since(Instant::now()))
}

fn ready(discovery: &Discovery) -> Operation {
    Operation {
        state: "ready".into(),
        phase: "verifying".into(),
        socket: discovery.socket.clone(),
        os: discovery.os.clone(),
        arch: discovery.arch.clone(),
        ..Operation::default()
    }
}

fn setup_needed(discovery: &Discovery) -> Operation {
    let (state, message) = if discovery.endpoint != "absent" {
        (
            "failed",
            "An existing endpoint did not answer with a compatible Ev API. Inspect the remote socket path and server version; Ev will not delete or restart it.",
        )
    } else if discovery.binary.is_empty() {
        (
            "needs_install",
            "Ev is not installed. Confirm installation into a dedicated user-owned location.",
        )
    } else {
        (
            "needs_start",
            "No compatible server answered. Confirm starting Ev without replacing an existing server.",
        )
    };
    Operation {
        state: state.into(),
        phase: "checking".into(),
        message: message.into(),
        os: discovery.os.clone(),
        arch: discovery.arch.clone(),
        ..Operation::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_confirmation_is_single_use_and_bound_to_request() {
        let check = Request {
            id: "check".into(),
            host: "host".into(),
            action: "check".into(),
            ..Request::default()
        };
        let mut state = State::default();
        state.records.insert(
            check.id.clone(),
            Record {
                request: check,
                operation: Operation {
                    state: "needs_start".into(),
                    ..Operation::default()
                },
                discovery: None,
                consumed: false,
                active: false,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        let mut setup = Request {
            id: "setup".into(),
            host: "other".into(),
            action: "start".into(),
            previous: "check".into(),
            ..Request::default()
        };
        assert!(confirm(&mut state, &setup).is_err());
        setup.host = "host".into();
        assert!(confirm(&mut state, &setup).is_ok());
        assert!(confirm(&mut state, &setup).is_err());
    }

    #[test]
    fn a_resent_begin_returns_its_operation_and_another_request_conflicts() {
        let onboarding = Onboarding::new("bundle".into(), PathBuf::new());
        let check = Request {
            id: "check".into(),
            host: "host".into(),
            action: "check".into(),
            ..Request::default()
        };
        let operation = Operation {
            id: "check".into(),
            state: "running".into(),
            ..Operation::default()
        };
        onboarding.inner.state.lock().unwrap().records.insert(
            check.id.clone(),
            Record {
                request: check.clone(),
                operation: operation.clone(),
                discovery: None,
                consumed: false,
                active: true,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        let resent = onboarding.begin(check.clone()).unwrap();
        assert_eq!((resent.id, resent.state), (operation.id, operation.state));
        let other = Request {
            host: "other".into(),
            ..check
        };
        assert!(matches!(onboarding.begin(other), Err(Refusal::Conflict)));
    }

    fn local_install(home: &Path, digest: &str, token: &str, data: &[u8]) -> std::process::Output {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(INSTALL)
            .arg("sh")
            .args([digest, token])
            .env("HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(data).unwrap();
        child.wait_with_output().unwrap()
    }

    #[test]
    fn install_verifies_bytes_and_never_overwrites_executable() {
        use sha2::{Digest, Sha256};
        let home = tempfile::tempdir().unwrap();
        let data = b"fixture worker";
        let digest = format!("{:x}", Sha256::digest(data));
        let token = "a".repeat(64);
        let first = local_install(home.path(), &digest, &token, data);
        assert!(
            first.status.success(),
            "{}",
            String::from_utf8_lossy(&first.stderr)
        );
        let binary = home
            .path()
            .join(".local/share/ev/ssh/bin")
            .join(&digest)
            .join("ev");
        assert_eq!(std::fs::read(&binary).unwrap(), data);
        assert!(
            !local_install(home.path(), &digest, &"b".repeat(64), data)
                .status
                .success()
        );
        assert_eq!(std::fs::read(&binary).unwrap(), data);
        let other_digest = "c".repeat(64);
        assert!(
            !local_install(home.path(), &other_digest, &token, data)
                .status
                .success()
        );
        assert!(
            !home
                .path()
                .join(".local/share/ev/ssh/bin")
                .join(other_digest)
                .join("ev")
                .exists()
        );
    }

    #[test]
    fn install_does_not_follow_preexisting_upload_symlink() {
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::symlink;
        let home = tempfile::tempdir().unwrap();
        let data = b"worker";
        let digest = format!("{:x}", Sha256::digest(data));
        let token = "a".repeat(64);
        let root = home.path().join(".local/share/ev/ssh/bin").join(&digest);
        std::fs::create_dir_all(&root).unwrap();
        let victim = home.path().join("victim");
        std::fs::write(&victim, b"original").unwrap();
        symlink(&victim, root.join(format!("upload.{token}"))).unwrap();
        assert!(
            !local_install(home.path(), &digest, &token, data)
                .status
                .success()
        );
        assert_eq!(std::fs::read(victim).unwrap(), b"original");
    }
}

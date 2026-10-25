//! `ev worker`: what runs inside a session's pod. The server starts it and
//! talks to it; people do not run it themselves.
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::{Error, Result};

/// Set on the tool worker its supervisor runs, which must serve instead of
/// supervising again.
const SUPERVISED: &str = "EV_WORKER_SUPERVISED";

const USAGE: &str = "worker serve --socket PATH DIR | connect PATH | unpack DIR MARKER | pack DIR SOCKET | snapshot DIR";

pub fn run(input: &[String]) -> Result<()> {
    let words: Vec<&str> = input.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["serve", "--socket", socket, directory] => {
            if std::env::var_os(SUPERVISED).is_none() {
                let mut worker = std::process::Command::new(std::env::current_exe()?);
                worker.arg("worker").args(input).env(SUPERVISED, "1");
                if std::process::id() == 1 {
                    std::process::exit(supervise(worker, &packing(socket), None)?);
                }
                if let Some(listener) = adopt(socket)? {
                    std::process::exit(supervise(worker, &packing(socket), Some(listener))?);
                }
            }
            // the pod's own environment, never the server's.
            let environment: BTreeMap<String, String> = std::env::vars()
                .filter(|(name, _)| name != SUPERVISED)
                .collect();
            let tools = ev_tools::ToolSet::new(directory.into(), environment);
            Ok(ev_tools::worker::serve_socket(tools, Path::new(socket))?)
        }
        ["connect", socket] => {
            wait_for(Path::new(socket), Duration::from_secs(30));
            Ok(ev_tools::worker::relay(Path::new(socket))?)
        }
        ["unpack", directory, marker] => {
            if Path::new(marker).exists() {
                return Ok(());
            }
            // an earlier attempt may have stopped halfway; start clean.
            for entry in std::fs::read_dir(directory)? {
                let path = entry?.path();
                if path.is_dir() && !path.is_symlink() {
                    std::fs::remove_dir_all(&path)?;
                } else {
                    std::fs::remove_file(&path)?;
                }
            }
            // links into the server's filesystem mean nothing here.
            let dropped =
                ev_store::volume::import_dir(std::io::stdin().lock(), Path::new(directory), true)
                    .map_err(|error| Error::Message(error.to_string()))?;
            if dropped > 0 {
                eprintln!("dropped {dropped} links that pointed outside the workspace");
            }
            std::fs::write(marker, b"")?;
            Ok(())
        }
        ["pack", directory, socket] => {
            // nothing may write to the files while they are read: stop the
            // worker's shells, then anything they left running detached.
            // an earlier pack that failed after stopping everything left
            // its marker and no worker; packing again goes on without one.
            let again = packing(socket).exists();
            std::fs::write(packing(socket), b"")?;
            // a container just started again serves a moment later; after
            // a failed pack, no worker may ever serve again.
            if !again {
                wait_for(Path::new(socket), Duration::from_secs(30));
            }
            if let Err(error) = ev_tools::worker::stop(Path::new(socket))
                && !again
            {
                return Err(error.into());
            }
            stop_everything_else(socket)?;
            // what Git ignores, such as build output, stayed out of the pod
            // when it was filled; keep it out of the copy back too.
            let directory = Path::new(directory);
            let ignored = ev_store::volume::git_ignored(directory);
            ev_store::volume::export_dir(directory, &ignored, std::io::stdout().lock())
                .map_err(|error| Error::Message(error.to_string()))
        }
        ["snapshot", directory] => {
            // between turns, with the session's programs still running.
            let directory = Path::new(directory);
            let ignored = ev_store::volume::git_ignored(directory);
            ev_store::volume::snapshot_dir(directory, &ignored, std::io::stdout().lock())
                .map_err(|error| Error::Message(error.to_string()))
        }
        _ => Err(Error::Usage(USAGE.into())),
    }
}

/// Wait up to `limit` for the worker to accept connections on `socket`: it
/// starts once the server has placed it, or a moment after its instance
/// started again, when a socket file from before may still be there.
fn wait_for(socket: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if std::os::unix::net::UnixStream::connect(socket).is_ok() {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Marks a pack in progress, which ends the tool worker on purpose.
fn packing(socket: &str) -> std::path::PathBuf {
    format!("{socket}.packing").into()
}

/// Names a supervisor outside PID 1 to a pack, even after its worker died.
fn supervisor(socket: &str) -> std::path::PathBuf {
    format!("{socket}.supervisor").into()
}

/// Keep all broad waits in a separate process from the shell manager: run
/// `worker` and reap every child until it exits. A worker that exits outside
/// a pack ends the pod with its code, so the session reports the pod gone
/// instead of waiting on one that never answers.
///
/// With `listener`, outside PID 1, nothing ends the session's processes
/// when this one exits, so a hangup or interrupt ends it like SIGTERM, and
/// each end first stops this process's whole tree.
fn supervise(
    mut worker: std::process::Command,
    packing: &Path,
    listener: Option<std::os::unix::net::UnixListener>,
) -> Result<i32> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            // install before spawning so an early SIGTERM cannot be lost.
            use tokio::signal::unix::{SignalKind, signal};
            let mut terminate = signal(SignalKind::terminate())?;
            // PID 1 keeps the default, ignored, hangup and interrupt.
            let mut ends = match listener {
                Some(_) => Some((
                    signal(SignalKind::hangup())?,
                    signal(SignalKind::interrupt())?,
                )),
                None => None,
            };
            let listener = listener
                .map(|listener| {
                    listener.set_nonblocking(true)?;
                    tokio::net::UnixListener::from_std(listener)
                })
                .transpose()?;
            let tree = listener.is_some();
            // a child's exit, including an adopted orphan's, wakes PID 1;
            // nothing polls while the pod is quiet.
            let mut exited = signal(SignalKind::child())?;
            let worker = worker.spawn()?;
            let worker = rustix::process::Pid::from_child(&worker);
            loop {
                tokio::select! {
                    _ = terminate.recv() => {
                        // the pod is being deleted, which ev does only after
                        // its pack; a pack's marker must not hold the pod.
                        let _ = rustix::process::kill_process(worker, rustix::process::Signal::TERM);
                        if tree {
                            tear_down();
                        }
                        return Ok(0);
                    }
                    () = hangup_or_interrupt(&mut ends) => {
                        let _ = rustix::process::kill_process(worker, rustix::process::Signal::TERM);
                        tear_down();
                        return Ok(0);
                    }
                    // a pack only reads who listens; take its connection so
                    // the queue never fills.
                    () = accept(listener.as_ref()) => {}
                    _ = exited.recv() => {
                        // signals coalesce: reap every exited child.
                        while let Some((pid, status)) =
                            reap_child(rustix::process::WaitOptions::NOHANG)?
                        {
                            if pid == worker && !packing.exists() {
                                if tree {
                                    tear_down();
                                }
                                return Ok(status.exit_status().unwrap_or(1));
                            }
                        }
                    }
                }
            }
        })
}

/// Waits for a hangup or interrupt; never without the signals.
async fn hangup_or_interrupt(
    signals: &mut Option<(tokio::signal::unix::Signal, tokio::signal::unix::Signal)>,
) {
    match signals {
        Some((hangup, interrupt)) => tokio::select! {
            _ = hangup.recv() => {}
            _ = interrupt.recv() => {}
        },
        None => std::future::pending().await,
    }
}

/// Accepts and drops one connection; never without a listener.
async fn accept(listener: Option<&tokio::net::UnixListener>) {
    match listener {
        Some(listener) => drop(listener.accept().await),
        None => std::future::pending().await,
    }
}

/// Stop every descendant of this process and reap them, since outside PID 1
/// whatever adopts them after this one exits would leave them running.
fn tear_down() {
    if let Some(me) = process(std::process::id()) {
        stop_all(|| descendants(&me));
    }
    while let Ok(Some(_)) = reap_child(rustix::process::WaitOptions::NOHANG) {}
}

fn reap_child(
    options: rustix::process::WaitOptions,
) -> std::io::Result<Option<(rustix::process::Pid, rustix::process::WaitStatus)>> {
    match rustix::process::waitpid(None, options) {
        Ok(reaped) => Ok(reaped),
        // packing kills the tool worker too. keep PID 1 alive until the pod
        // is deleted, including when there are no children for a while.
        Err(rustix::io::Errno::INTR | rustix::io::Errno::CHILD) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Outside PID 1, on Linux, become the parent of orphaned descendants, so
/// commands the session detaches stay in this tree: the supervisor reaps
/// them and stops them with the rest. Returns the socket that names this
/// supervisor to a pack. Elsewhere, such as macOS, nothing adopts orphans:
/// the worker serves directly, and a pack stops only the shells it started.
fn adopt(socket: &str) -> Result<Option<std::os::unix::net::UnixListener>> {
    if !cfg!(target_os = "linux") {
        return Ok(None);
    }
    // the worker replaces whatever socket it finds; a second tree on the
    // same socket would hide the first from its packs.
    let supervisor = supervisor(socket);
    for path in [Path::new(socket), &supervisor] {
        if std::os::unix::net::UnixStream::connect(path).is_ok() {
            return Err(Error::Message(format!(
                "a worker already serves on {}",
                path.display()
            )));
        }
    }
    become_subreaper()?;
    let _ = std::fs::remove_file(&supervisor);
    Ok(Some(std::os::unix::net::UnixListener::bind(&supervisor)?))
}

#[cfg(target_os = "linux")]
fn become_subreaper() -> std::io::Result<()> {
    // any nonzero argument sets the attribute.
    rustix::process::set_child_subreaper(Some(rustix::process::Pid::INIT)).map_err(Into::into)
}

#[cfg(not(target_os = "linux"))]
fn become_subreaper() -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Kill what the session left running besides its shells, such as daemons
/// a command started with setsid or nohup.
fn stop_everything_else(socket: &str) -> Result<()> {
    // a pod is the session's alone: kill every process but its first (the
    // reaper) and this one.
    if command(1).is_some_and(|command| serves(&command, socket)) {
        stop_all(others);
        return Ok(());
    }
    // without /proc or SO_PEERCRED, such as on macOS, the worker's shells
    // are all a pack stops.
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    // on a shared account, such as a VM over SSH, kill only the serve
    // process's descendants. what left its tree, such as a command started
    // with systemd-run --user or in a tmux server that already ran, is not
    // stopped.
    let Some(root) = serve_process(socket) else {
        return Err(Error::Message(format!(
            "no supervisor answers on {}, so the session's processes may still write",
            supervisor(socket).display()
        )));
    };
    stop_all(|| descendants(&root));
    if !still(&root) {
        return Err(Error::Message(
            "the supervisor exited while its processes were stopped".into(),
        ));
    }
    Ok(())
}

/// Kill what `find` returns until it returns nothing.
fn stop_all(find: impl Fn() -> Vec<rustix::process::Pid>) {
    // repeat until none remain, so a process that forks or respawns during a
    // pass cannot survive; zombies stay until their reaper reaps them.
    for _ in 0..50 {
        let found = find();
        if found.is_empty() {
            return;
        }
        for pid in found {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Whether `command`, without its program name, serves the tools on `socket`.
fn serves(command: &[String], socket: &str) -> bool {
    command.starts_with(&["worker", "serve", "--socket", socket].map(String::from))
}

/// The supervisor serving on `socket`, by what the kernel records for the
/// process listening there; a pid file could name any process.
fn serve_process(socket: &str) -> Option<Process> {
    let stream = std::os::unix::net::UnixStream::connect(supervisor(socket)).ok()?;
    let (pid, uid) = peer(&stream)?;
    // a peer in another PID namespace shows as 0; another account's
    // processes are never this session's.
    if pid <= 1 || uid != rustix::process::geteuid().as_raw() {
        return None;
    }
    let pid = u32::try_from(pid).ok()?;
    // a listener this process or an ancestor bound, held open by a child
    // forked before its exec, names no supervisor: its tree holds this
    // process's own siblings.
    if lineage().contains(&pid) {
        return None;
    }
    process(pid).filter(|process| !process.zombie)
}

/// The pid and uid of the process listening on the other end of `stream`.
#[cfg(target_os = "linux")]
fn peer(stream: &std::os::unix::net::UnixStream) -> Option<(i32, u32)> {
    let peer =
        nix::sys::socket::getsockopt(stream, nix::sys::socket::sockopt::PeerCredentials).ok()?;
    Some((peer.pid(), peer.uid()))
}

#[cfg(not(target_os = "linux"))]
fn peer(_stream: &std::os::unix::net::UnixStream) -> Option<(i32, u32)> {
    None
}

/// Live processes other than PID 1 and this one.
fn others() -> Vec<rustix::process::Pid> {
    let me = std::process::id();
    processes()
        .into_iter()
        .filter(|process| process.pid != 1 && process.pid != me && !process.zombie)
        .filter_map(|process| pid(process.pid))
        .collect()
}

/// Live descendants of `root`, but not this process or its ancestors, which
/// a pack started from one of the session's shells would be. Nothing once
/// `root` is gone, since its pid may then name another process.
fn descendants(root: &Process) -> Vec<rustix::process::Pid> {
    let processes = processes();
    if !processes.iter().any(|process| process.same(root)) {
        return Vec::new();
    }
    let spared = lineage();
    // the snapshot is not atomic, so a reused pid may close a cycle.
    let mut seen = std::collections::BTreeSet::from([root.pid]);
    let mut pending = vec![root.pid];
    let mut found = Vec::new();
    while let Some(parent) = pending.pop() {
        for process in &processes {
            if process.parent != parent || !seen.insert(process.pid) {
                continue;
            }
            pending.push(process.pid);
            if !spared.contains(&process.pid) && !process.zombie {
                found.extend(pid(process.pid));
            }
        }
    }
    found
}

/// This process and its ancestors.
fn lineage() -> std::collections::BTreeSet<u32> {
    let mut lineage = std::collections::BTreeSet::new();
    let mut next = Some(std::process::id());
    while let Some(pid) = next.filter(|pid| *pid != 0 && lineage.insert(*pid)) {
        next = process(pid).map(|process| process.parent);
    }
    lineage
}

struct Process {
    pid: u32,
    parent: u32,
    // with the pid, tells a process from a later one that reuses its pid.
    start: u64,
    // a zombie has already stopped writing.
    zombie: bool,
}

impl Process {
    fn same(&self, other: &Process) -> bool {
        self.pid == other.pid && self.start == other.start && !self.zombie
    }
}

/// Whether `process` still runs, rather than a later one with its pid.
fn still(process: &Process) -> bool {
    self::process(process.pid).is_some_and(|now| now.same(process))
}

/// Every process in /proc, or none where there is no /proc.
fn processes() -> Vec<Process> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter_map(process)
        .collect()
}

fn process(pid: u32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // the name before ") " may hold spaces and parentheses; the fields
    // after it start at the third, the state.
    let (_, rest) = stat.rsplit_once(") ")?;
    let fields: Vec<&str> = rest.split(' ').collect();
    Some(Process {
        pid,
        zombie: fields.first()?.starts_with('Z'),
        parent: fields.get(1)?.parse().ok()?,
        start: fields.get(19)?.parse().ok()?,
    })
}

/// The arguments `pid` runs with, without its program name.
fn command(pid: u32) -> Option<Vec<String>> {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    // each argument ends with a NUL, the last one too.
    let line = line.strip_suffix(&[0]).unwrap_or(&line);
    Some(
        line.split(|byte| *byte == 0)
            .skip(1)
            .map(|argument| String::from_utf8_lossy(argument).into_owned())
            .collect(),
    )
}

fn pid(pid: u32) -> Option<rustix::process::Pid> {
    rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_for_the_worker_needs_it_to_listen() {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("sock");
        // a socket file left by a worker that is gone is not enough.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert!(socket.exists());
        // a process another test forks holds the listener until it execs.
        let released = Instant::now() + Duration::from_secs(2);
        while std::os::unix::net::UnixStream::connect(&socket).is_ok() && Instant::now() < released
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!wait_for(&socket, Duration::from_millis(300)));
        std::fs::remove_file(&socket).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(wait_for(&socket, Duration::from_millis(300)));
    }

    #[test]
    fn supervisor_forwards_sigterm_even_after_a_pack() {
        const CHILD: &str = "EV_TEST_WORKER_TERMINATE";
        if let Some(directory) = std::env::var_os(CHILD) {
            let directory = Path::new(&directory);
            let mut worker = std::process::Command::new("sh");
            worker
                .args([
                    "-c",
                    "trap 'touch forwarded; exit 0' TERM; touch ready; while :; do sleep 0.02; done",
                ])
                .current_dir(directory);
            std::process::exit(supervise(worker, &directory.join("packing"), None).unwrap());
        }

        for packing in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let marker = directory.path().join("packing");
            if packing {
                std::fs::write(&marker, b"").unwrap();
            }
            let mut supervisor = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "worker::tests::supervisor_forwards_sigterm_even_after_a_pack",
                    "--nocapture",
                ])
                .env(CHILD, directory.path())
                .spawn()
                .unwrap();
            let pid = rustix::process::Pid::from_child(&supervisor);
            let deadline = Instant::now() + Duration::from_secs(3);
            while !directory.path().join("ready").exists() {
                assert!(Instant::now() < deadline, "worker did not start");
                std::thread::sleep(Duration::from_millis(10));
            }
            rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
            while supervisor.try_wait().unwrap().is_none() {
                if Instant::now() >= deadline {
                    supervisor.kill().unwrap();
                    supervisor.wait().unwrap();
                    panic!("supervisor did not exit promptly");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(supervisor.wait().unwrap().success());
            while !directory.path().join("forwarded").exists() {
                assert!(Instant::now() < deadline, "SIGTERM was not forwarded");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[test]
    fn supervisor_ends_with_a_worker_that_exits_outside_a_pack() {
        const CHILD: &str = "EV_TEST_WORKER_EXITS";
        if let Some(directory) = std::env::var_os(CHILD) {
            let mut worker = std::process::Command::new("sh");
            // an orphan exits first; only the worker's exit ends PID 1.
            worker.args(["-c", "(sleep 0.05 &); sleep 0.2; exit 7"]);
            std::process::exit(
                supervise(worker, &Path::new(&directory).join("packing"), None).unwrap(),
            );
        }
        let directory = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "worker::tests::supervisor_ends_with_a_worker_that_exits_outside_a_pack",
                "--nocapture",
            ])
            .env(CHILD, directory.path())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(7));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn reaper_preserves_descendant_status() {
        const CHILD: &str = "EV_TEST_WORKER_REAPER";
        if std::env::var_os(CHILD).is_some() {
            // a separate test process keeps waitpid(-1) away from the test
            // harness's other children. the shell owns its child's status.
            let directory = tempfile::tempdir().unwrap();
            let marker = directory.path().join("status");
            let mut child = std::process::Command::new("sh")
                .args([
                    "-c",
                    "sh -c 'exit 37' & wait $!; printf '%s' $? > \"$1\"",
                    "sh",
                ])
                .arg(&marker)
                .spawn()
                .unwrap();
            reap_child(rustix::process::WaitOptions::empty()).unwrap();
            assert_eq!(std::fs::read_to_string(marker).unwrap(), "37");
            assert!(child.try_wait().is_err());

            #[cfg(target_os = "linux")]
            {
                // emulate PID 1 adoption without requiring a PID namespace.
                rustix::process::set_child_subreaper(Some(rustix::process::Pid::INIT)).unwrap();
                let output = std::process::Command::new("sh")
                    .args(["-c", "sleep 0.05 >/dev/null 2>&1 & echo $!"])
                    .output()
                    .unwrap();
                assert!(output.status.success());
                let pid = String::from_utf8(output.stdout).unwrap();
                reap_child(rustix::process::WaitOptions::empty()).unwrap();
                assert!(!Path::new(&format!("/proc/{}", pid.trim())).exists());
            }
            // no children is normal after the pack sweep, not an exit.
            reap_child(rustix::process::WaitOptions::empty()).unwrap();
            // a worker that dies on its own ends the pod with its code.
            let mut worker = std::process::Command::new("sh");
            worker.args(["-c", "exit 7"]);
            assert_eq!(
                supervise(worker, &directory.path().join("absent"), None).unwrap(),
                7
            );
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "worker::tests::reaper_preserves_descendant_status",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// A test process that runs as part of a session tree when its parent
    /// test asks: a supervisor outside PID 1, or that supervisor's worker.
    fn session_role(test: &str) {
        // the test process runs other tests' children; whatever stops,
        // adopts, or reaps processes runs in a child of its own.
        if let Some(socket) = std::env::var_os(TREE_PACK) {
            let stopped = stop_everything_else(socket.to_str().unwrap());
            std::process::exit(if stopped.is_ok() { 0 } else { 2 });
        }
        if let Some(socket) = std::env::var_os(TREE_ADOPT) {
            let adopted = adopt(socket.to_str().unwrap());
            std::process::exit(if adopted.is_ok() { 0 } else { 2 });
        }
        if let Some(directory) = std::env::var_os(TREE_WORKER) {
            // a detached command outlives its shell; the supervisor adopts it.
            let directory = Path::new(&directory);
            let output = std::process::Command::new("sh")
                .args(["-c", "sleep 300 >/dev/null 2>&1 & echo $!"])
                .output()
                .unwrap();
            std::fs::write(directory.join("orphan"), output.stdout).unwrap();
            std::fs::write(directory.join("worker"), std::process::id().to_string()).unwrap();
            let tools = ev_tools::ToolSet::new(directory.into(), BTreeMap::new());
            ev_tools::worker::serve_socket(tools, &directory.join("sock")).unwrap();
            std::process::exit(0);
        }
        if let Some(directory) = std::env::var_os(TREE_SUPERVISOR) {
            let directory = Path::new(&directory);
            let socket = directory.join("sock");
            let socket = socket.to_str().unwrap();
            let mut worker = std::process::Command::new(std::env::current_exe().unwrap());
            worker
                .args(["--exact", test, "--nocapture"])
                .env_remove(TREE_SUPERVISOR)
                .env(TREE_WORKER, directory);
            let listener = adopt(socket).unwrap();
            assert!(listener.is_some());
            std::process::exit(supervise(worker, &packing(socket), listener).unwrap());
        }
    }

    const TREE_SUPERVISOR: &str = "EV_TEST_TREE_SUPERVISOR";
    const TREE_WORKER: &str = "EV_TEST_TREE_WORKER";
    const TREE_PACK: &str = "EV_TEST_TREE_PACK";
    const TREE_ADOPT: &str = "EV_TEST_TREE_ADOPT";

    /// Run `role` on `socket` in a child test process, for its exit code.
    fn in_child(test: &str, role: &str, socket: &str) -> Option<i32> {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(role, socket)
            .status()
            .unwrap()
            .code()
    }

    /// A session tree outside PID 1: a supervisor, its worker, and a command
    /// the worker detached. Dropping it kills whatever is left.
    struct Session {
        directory: tempfile::TempDir,
        supervisor: std::process::Child,
        worker: Process,
        orphan: Process,
    }

    impl Session {
        fn start(test: &str) -> Self {
            let directory = tempfile::tempdir().unwrap();
            let supervisor = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(TREE_SUPERVISOR, directory.path())
                .spawn()
                .unwrap();
            let mut started = Started(Some(supervisor));
            assert!(wait_for(
                &directory.path().join("sock"),
                Duration::from_secs(10)
            ));
            let read = |name: &str| {
                let pid = std::fs::read_to_string(directory.path().join(name)).unwrap();
                process(pid.trim().parse().unwrap()).unwrap()
            };
            let (worker, orphan) = (read("worker"), read("orphan"));
            let supervisor = started.0.take().unwrap();
            assert_eq!(orphan.parent, supervisor.id());
            Session {
                directory,
                supervisor,
                worker,
                orphan,
            }
        }

        fn socket(&self) -> String {
            self.directory.path().join("sock").to_str().unwrap().into()
        }

        fn serving(&self) -> bool {
            std::os::unix::net::UnixStream::connect(self.socket()).is_ok()
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            for process in [&self.orphan, &self.worker] {
                if still(process) {
                    let _ = rustix::process::kill_process(
                        pid(process.pid).unwrap(),
                        rustix::process::Signal::KILL,
                    );
                }
            }
            end(&mut self.supervisor);
        }
    }

    /// Kills a child that a failed assertion would otherwise leave running.
    struct Started(Option<std::process::Child>);

    impl Drop for Started {
        fn drop(&mut self) {
            if let Some(child) = &mut self.0 {
                end(child);
            }
        }
    }

    /// Ask `child` to stop, which makes a supervisor stop its tree, then
    /// kill it if it does not.
    fn end(child: &mut std::process::Child) {
        if let Some(pid) = pid(child.id()) {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::TERM);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    fn unrelated() -> Started {
        // the same account's process, outside any session.
        Started(Some(
            std::process::Command::new("sleep")
                .arg("300")
                .spawn()
                .unwrap(),
        ))
    }

    fn running(started: &mut Started) -> bool {
        started.0.as_mut().unwrap().try_wait().unwrap().is_none()
    }

    fn until_gone(process: &Process) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while still(process) {
            assert!(
                Instant::now() < deadline,
                "process {} survived",
                process.pid
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "needs /proc and a subreaper")]
    fn a_pack_outside_pid_1_stops_only_its_own_tree() {
        const TEST: &str = "worker::tests::a_pack_outside_pid_1_stops_only_its_own_tree";
        session_role(TEST);
        let mut unrelated = unrelated();
        let first = Session::start(TEST);
        let second = Session::start(TEST);
        // the marker keeps the supervisor up once the pack kills its worker.
        std::fs::write(packing(&first.socket()), b"").unwrap();
        assert_eq!(
            serve_process(&first.socket()).map(|process| process.pid),
            Some(first.supervisor.id())
        );

        assert_eq!(in_child(TEST, TREE_PACK, &first.socket()), Some(0));
        until_gone(&first.orphan);
        // the tool worker is the supervisor's descendant too, as in a pod.
        until_gone(&first.worker);
        assert!(!first.serving());
        assert!(still(&process(first.supervisor.id()).unwrap()));
        // another session and the account's other processes are left alone.
        assert!(still(&second.orphan) && still(&second.worker) && second.serving());
        assert!(running(&mut unrelated));
        // the stopped tree's supervisor is still found, as by a retried pack.
        assert_eq!(in_child(TEST, TREE_PACK, &first.socket()), Some(0));
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "needs /proc and a subreaper")]
    fn a_pack_without_a_supervisor_fails() {
        const TEST: &str = "worker::tests::a_pack_without_a_supervisor_fails";
        session_role(TEST);
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("sock");
        let socket = socket.to_str().unwrap();
        // a supervisor's socket file outlives it. a datagram socket makes
        // one that no stream connects to, even while a child another test
        // forks holds it open.
        drop(std::os::unix::net::UnixDatagram::bind(supervisor(socket)).unwrap());
        assert_eq!(in_child(TEST, TREE_PACK, socket), Some(2));
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "needs /proc and a subreaper")]
    fn a_pack_never_stops_its_own_tree() {
        const TEST: &str = "worker::tests::a_pack_never_stops_its_own_tree";
        session_role(TEST);
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("sock");
        let socket = socket.to_str().unwrap();
        // as when a forked child holds a listener this process bound: the
        // peer is the pack's own parent, whose other children must live.
        let _listener = std::os::unix::net::UnixListener::bind(supervisor(socket)).unwrap();
        let mut sibling = unrelated();
        assert_eq!(in_child(TEST, TREE_PACK, socket), Some(2));
        assert!(running(&mut sibling));
    }

    #[test]
    #[cfg_attr(not(target_os = "linux"), ignore = "needs /proc and a subreaper")]
    fn a_supervisor_outside_pid_1_stops_its_tree_when_it_ends() {
        const TEST: &str = "worker::tests::a_supervisor_outside_pid_1_stops_its_tree_when_it_ends";
        session_role(TEST);
        let mut unrelated = unrelated();
        for end in ["TERM", "HUP", "INT", "worker"] {
            let mut session = Session::start(TEST);
            // a second worker on the same socket would hide this tree.
            assert_eq!(in_child(TEST, TREE_ADOPT, &session.socket()), Some(2));
            let signal = match end {
                "TERM" => rustix::process::Signal::TERM,
                "HUP" => rustix::process::Signal::HUP,
                "INT" => rustix::process::Signal::INT,
                _ => rustix::process::Signal::KILL,
            };
            let target = if end == "worker" {
                session.worker.pid
            } else {
                session.supervisor.id()
            };
            rustix::process::kill_process(pid(target).unwrap(), signal).unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            let status = loop {
                if let Some(status) = session.supervisor.try_wait().unwrap() {
                    break status;
                }
                assert!(Instant::now() < deadline, "{end}: supervisor kept running");
                std::thread::sleep(Duration::from_millis(10));
            };
            // a worker that dies on its own ends the session with its code.
            assert_eq!(status.code(), Some(i32::from(end == "worker")), "{end}");
            assert!(
                !still(&session.orphan),
                "{end}: the detached command survived"
            );
            assert!(!still(&session.worker), "{end}: the worker survived");
            assert!(running(&mut unrelated), "{end}");
        }
    }
}

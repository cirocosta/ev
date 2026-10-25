//! `ev worker`: what runs inside a session's pod. The server starts it and
//! talks to it; people do not run it themselves.
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::{Error, Result};

const USAGE: &str = "worker serve --socket PATH DIR | connect PATH | unpack DIR MARKER | pack DIR SOCKET | snapshot DIR";

pub fn run(input: &[String]) -> Result<()> {
    let words: Vec<&str> = input.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["serve", "--socket", socket, directory] => {
            if std::process::id() == 1 {
                let mut worker = std::process::Command::new(std::env::current_exe()?);
                worker.arg("worker").args(input);
                std::process::exit(supervise(worker, &packing(socket))?);
            }
            // the pod's own environment, never the server's.
            let environment: BTreeMap<String, String> = std::env::vars().collect();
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
            stop_everything_else();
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

/// Keep all broad waits in a separate process from the shell manager: run
/// `worker` and reap every child until it exits. A worker that exits outside
/// a pack ends the pod with its code, so the session reports the pod gone
/// instead of waiting on one that never answers.
fn supervise(mut worker: std::process::Command, packing: &Path) -> Result<i32> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            // install before spawning so an early SIGTERM cannot be lost.
            use tokio::signal::unix::{SignalKind, signal};
            let mut terminate = signal(SignalKind::terminate())?;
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
                        return Ok(0);
                    }
                    _ = exited.recv() => {
                        // signals coalesce: reap every exited child.
                        while let Some((pid, status)) =
                            reap_child(rustix::process::WaitOptions::NOHANG)?
                        {
                            if pid == worker && !packing.exists() {
                                return Ok(status.exit_status().unwrap_or(1));
                            }
                        }
                    }
                }
            }
        })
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

/// Kill every process in the pod but its first (the reaper) and this one,
/// such as daemons a command started with setsid or nohup.
fn stop_everything_else() {
    // repeat until none remain, so a process that forks or respawns during a
    // pass cannot survive; zombies stay until PID 1 reaps them.
    for _ in 0..50 {
        let others = others();
        if others.is_empty() {
            return;
        }
        for pid in others {
            let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Live processes other than PID 1 and this one.
fn others() -> Vec<rustix::process::Pid> {
    let me = std::process::id();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != 1 && *pid != me)
        .filter(|pid| {
            // a zombie has already stopped writing.
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(") ")
                    .is_some_and(|(_, rest)| !rest.starts_with('Z'))
            })
        })
        .filter_map(|pid| rustix::process::Pid::from_raw(i32::try_from(pid).ok()?))
        .collect()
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
            std::process::exit(supervise(worker, &directory.join("packing")).unwrap());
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
            std::process::exit(supervise(worker, &Path::new(&directory).join("packing")).unwrap());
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
                supervise(worker, &directory.path().join("absent")).unwrap(),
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
}

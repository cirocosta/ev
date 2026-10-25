//! `ev worker`: what runs inside a session's pod. The server starts it and
//! talks to it; people do not run it themselves.
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::{Error, Result};

const USAGE: &str =
    "worker serve --socket PATH DIR | connect PATH | unpack DIR MARKER | pack DIR SOCKET";

pub fn run(input: &[String]) -> Result<()> {
    let words: Vec<&str> = input.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["serve", "--socket", socket, directory] => {
            // the pod's own environment, never the server's.
            let environment: BTreeMap<String, String> = std::env::vars().collect();
            let tools = ev_tools::ToolSet::new(directory.into(), environment);
            Ok(ev_tools::worker::serve_socket(tools, Path::new(socket))?)
        }
        ["connect", socket] => {
            // the worker starts once the server has placed it; wait briefly.
            let deadline = Instant::now() + Duration::from_secs(30);
            while !Path::new(socket).exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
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
            ev_tools::worker::stop(Path::new(socket))?;
            stop_everything_else();
            ev_store::volume::export_dir(Path::new(directory), std::io::stdout().lock())
                .map_err(|error| Error::Message(error.to_string()))
        }
        _ => Err(Error::Usage(USAGE.into())),
    }
}

/// Kill every process in the pod but its first, the worker, and this one,
/// such as daemons a command started with setsid or nohup.
fn stop_everything_else() {
    // repeat until none remain, so a process that forks or respawns during a
    // pass cannot survive; zombies stay until the worker reaps them.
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

/// Live processes other than the worker and this one.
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

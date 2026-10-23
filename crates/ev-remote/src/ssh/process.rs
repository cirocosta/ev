use crate::Error;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use std::fs::File;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub(super) struct Process {
    child: Child,
    stderr: Option<JoinHandle<Vec<u8>>>,
}

impl Process {
    pub fn spawn(args: &[String]) -> Result<Self, Error> {
        let mut command = command(args);
        let mut child = command
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()?;
        let stderr = child
            .stderr
            .take()
            .map(|stderr| thread::spawn(move || capture(stderr, 4096)));
        Ok(Self { child, stderr })
    }

    pub fn running(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|status| status.is_none())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        stop(&mut self.child);
        if let Some(stderr) = self.stderr.take() {
            let _ = stderr.join();
        }
    }
}

fn command(args: &[String]) -> Command {
    let mut command = Command::new("ssh");
    command.args(args).stdin(Stdio::null()).process_group(0);
    command
}

fn stop(child: &mut Child) {
    if let Ok(id) = i32::try_from(child.id()) {
        let _ = killpg(Pid::from_raw(id), Signal::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn capture(mut reader: impl Read, limit: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    while let Ok(count) = reader.read(&mut buffer) {
        if count == 0 {
            break;
        }
        let retain = count.min(limit.saturating_sub(bytes.len()));
        bytes.extend_from_slice(&buffer[..retain]);
    }
    bytes
}

pub(super) fn run(
    args: &[String],
    input: Option<File>,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<String, Error> {
    if cancel.load(Ordering::Acquire) {
        return Err(Error("SSH operation cancelled".into()));
    }
    let mut command = command(args);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(input) = input {
        command.stdin(Stdio::from(input));
    }
    let mut child = command.spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error("missing SSH stdout".into()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error("missing SSH stderr".into()))?;
    let output = thread::spawn(move || capture(stdout, 8193));
    let error = thread::spawn(move || capture(stderr, 4096));
    let deadline = Instant::now() + timeout;
    let result = loop {
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            break Err(Error("SSH operation cancelled or timed out".into()));
        }
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => break Err(Error(error.to_string())),
        }
    };
    // ssh may exit while proxy descendants retain pipes; reap its entire group.
    stop(&mut child);
    let output = output.join().unwrap_or_default();
    let error = error.join().unwrap_or_default();
    let status = result?;
    if !status.success() {
        return Err(Error(format!(
            "SSH failed; verify authentication and host keys with ssh outside Ev: {}",
            String::from_utf8_lossy(&error).trim()
        )));
    }
    if output.len() > 8192 {
        return Err(Error("SSH output exceeded the discovery limit".into()));
    }
    String::from_utf8(output).map_err(|_| Error("SSH returned non-UTF-8 output".into()))
}

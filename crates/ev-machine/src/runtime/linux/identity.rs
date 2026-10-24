use super::Error;
use crate::fsutil;
use ev_protocol::machine::{FileIdentity, ProcessIdentity};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use std::fs::File;
use std::io::Read;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
pub struct RuntimeEvidence {
    pub id: String,
    pub directory: PathBuf,
    pub root: FileIdentity,
    pub data: FileIdentity,
}
fn open_process(pid: u32) -> Result<std::os::fd::OwnedFd, Error> {
    let pid = i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .ok_or(Error::Invalid("positive Linux PID required"))?;
    Ok(pidfd_open(pid, PidfdFlags::empty()).map_err(std::io::Error::from)?)
}
fn read_proc(path: &str, bound: u64) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    File::open(path)?.take(bound + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > bound {
        return Err(Error::Invalid("process evidence exceeds size bound"));
    }
    Ok(bytes)
}
fn read_text(path: &str, bound: u64) -> Result<String, Error> {
    String::from_utf8(read_proc(path, bound)?)
        .map_err(|_| Error::Invalid("non-text process evidence"))
}
fn read_identity(pid: u32) -> Result<ProcessIdentity, Error> {
    let boot = read_text("/proc/sys/kernel/random/boot_id", 64)?;
    let stat = read_text(&format!("/proc/{pid}/stat"), 16 << 10)?;
    let start_ticks = start_ticks(&stat, pid)?;
    // exe deliberately follows the proc link; caller-independent expected inode
    // must come from recorded evidence, never this observation alone.
    let executable = fsutil::identity(&File::open(format!("/proc/{pid}/exe"))?)?;
    Ok(ProcessIdentity {
        pid,
        boot_id: boot.trim().to_owned(),
        start_ticks,
        executable,
    })
}
fn start_ticks(stat: &str, pid: u32) -> Result<u64, Error> {
    let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else {
        return Err(Error::Invalid("malformed process stat"));
    };
    if close <= open || stat[..open].trim() != pid.to_string() {
        return Err(Error::Invalid("mismatched process stat"));
    }
    stat[close + 1..]
        .split_whitespace()
        .nth(19)
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|v| *v > 0)
        .ok_or(Error::Invalid("invalid process start identity"))
}
fn dead(fd: impl AsFd) -> Result<bool, Error> {
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    loop {
        match poll(
            &mut fds,
            Some(&Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            }),
        ) {
            Ok(_) => break,
            Err(rustix::io::Errno::INTR) => {}
            Err(e) => return Err(std::io::Error::from(e).into()),
        }
    }
    let flags = fds[0].revents();
    if flags.intersects(PollFlags::ERR | PollFlags::NVAL) {
        return Err(Error::Invalid("cannot determine pinned process liveness"));
    }
    Ok(flags.intersects(PollFlags::IN | PollFlags::HUP))
}
fn live(fd: impl AsFd) -> Result<(), Error> {
    if dead(fd)? {
        return Err(Error::Invalid(
            "pinned process exited; verify disk ownership separately",
        ));
    }
    Ok(())
}
/// Observation is not signaling authority and does not imply safe disk reuse.
pub fn observe_process(pid: u32) -> Result<ProcessIdentity, Error> {
    let fd = open_process(pid)?;
    let identity = read_identity(pid)?;
    live(&fd)?;
    Ok(identity)
}
fn verify_launch(pid: u32, evidence: &RuntimeEvidence) -> Result<(), Error> {
    let data = read_text(&format!("/proc/{pid}/cmdline"), 64 << 10)?;
    let args: Vec<_> = data.split('\0').collect();
    if args.len() != 6
        || args[0].is_empty()
        || args[1] != "--id"
        || args[2] != evidence.id
        || args[3] != "--api-sock"
        || args[4] != evidence.directory.join("api").to_str().unwrap_or("")
        || !args[5].is_empty()
    {
        return Err(Error::Invalid(
            "arguments do not match recorded incarnation",
        ));
    }
    if std::fs::read_link(format!("/proc/{pid}/cwd"))? != evidence.directory {
        return Err(Error::Invalid(
            "working directory does not match recorded incarnation",
        ));
    }
    for (number, expected) in [(3, &evidence.root), (4, &evidence.data)] {
        let file = File::open(format!("/proc/{pid}/fd/{number}"))?;
        if &fsutil::identity(&file)? != expected {
            return Err(Error::Invalid(
                "inherited disk does not match prepared storage",
            ));
        }
        let info = read_text(&format!("/proc/{pid}/fdinfo/{number}"), 16 << 10)?;
        if !locked_writable(&info, expected) {
            return Err(Error::Invalid(
                "inherited disk lacks exclusive writable flock",
            ));
        }
    }
    Ok(())
}
fn locked_writable(info: &str, identity: &FileIdentity) -> bool {
    let mut writable = false;
    let mut locked = false;
    for line in info.lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        if fields.len() == 2 && fields[0] == "flags:" {
            writable = u32::from_str_radix(fields[1], 8).is_ok_and(|v| v & 3 == 2);
        }
        if fields.len() == 9
            && fields[0] == "lock:"
            && fields[2..5] == ["FLOCK", "ADVISORY", "WRITE"]
            && fields[7..9] == ["0", "EOF"]
        {
            let parts: Vec<_> = fields[6].split(':').collect();
            if parts.len() == 3 {
                locked |= u32::from_str_radix(parts[0], 16)
                    == Ok(rustix::fs::major(identity.device))
                    && u32::from_str_radix(parts[1], 16) == Ok(rustix::fs::minor(identity.device))
                    && parts[2].parse::<u64>() == Ok(identity.inode);
            }
        }
    }
    writable && locked
}
/// Verified forced termination only. The pidfd fences both observation and
/// signal; success confirms death, not reaping, deletion authority or disk reuse.
pub async fn terminate_orphan(
    expected: &ProcessIdentity,
    evidence: &RuntimeEvidence,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    if cancel.is_cancelled() {
        return Err(Error::Canceled);
    }
    if !fsutil::hex(&evidence.id, 32)
        || !fsutil::clean_absolute(&evidence.directory)
        || expected.start_ticks == 0
        || expected.executable.inode == 0
        || expected.executable.size == 0
        || evidence.root.inode == 0
        || evidence.root.size == 0
        || evidence.data.inode == 0
        || evidence.data.size == 0
        || (evidence.root.device, evidence.root.inode)
            == (evidence.data.device, evidence.data.inode)
    {
        return Err(Error::Invalid(
            "recovery requires recorded process and runtime identities",
        ));
    }
    let fd = open_process(expected.pid)?;
    if &read_identity(expected.pid)? != expected {
        return Err(Error::Invalid("recorded process identity does not match"));
    }
    verify_launch(expected.pid, evidence)?;
    live(&fd)?;
    if cancel.is_cancelled() {
        return Err(Error::Canceled);
    }
    pidfd_send_signal(&fd, Signal::KILL).map_err(std::io::Error::from)?;
    loop {
        if dead(&fd)? {
            return Ok(());
        }
        tokio::select! { biased; () = cancel.cancelled() => return Err(Error::Canceled), () = tokio::time::sleep(Duration::from_millis(10)) => {} }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stat_names_cannot_shift_start_identity() {
        let stat = format!(
            "42 (task ) with\nparentheses ()) S {}12345",
            "0 ".repeat(18)
        );
        assert_eq!(start_ticks(&stat, 42).unwrap(), 12345);
        assert!(start_ticks(&stat, 43).is_err());
    }
    #[test]
    fn evidence_requires_exact_whole_file_flock() {
        let id = FileIdentity {
            device: rustix::fs::makedev(8, 1),
            inode: 123,
            size: 10,
        };
        let info = "flags:\t0100002\nlock:\t1: FLOCK ADVISORY WRITE 99 08:01:123 0 EOF\n";
        assert!(locked_writable(info, &id));
        for (a, b) in [
            ("WRITE", "READ"),
            ("FLOCK", "POSIX"),
            ("0 EOF", "1 EOF"),
            ("0100002", "0100000"),
            ("08:01:123", "08:01:124"),
        ] {
            assert!(!locked_writable(&info.replace(a, b), &id));
        }
    }
    #[test]
    fn invalid_pid_refused() {
        assert!(observe_process(0).is_err());
        assert!(observe_process(u32::MAX).is_err());
    }
}

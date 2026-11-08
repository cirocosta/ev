//! Bounded runs of the programs that drive instances, such as `kubectl`:
//! their output has a limit, and a run that stops making progress is killed.
use super::{Error, Result};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// The most a command may print for ev to read.
const OUTPUT_LIMIT: u64 = 1 << 20;
/// How long one command may run; filling a large workspace is the slowest.
const COMMAND_LIMIT: Duration = Duration::from_secs(3600);
/// How long a stream may make no progress before it is killed, as when a
/// node stops answering without closing the connection.
const IDLE: Duration = Duration::from_mins(5);
/// How long filling or reading a workspace may take while its bytes keep
/// moving: 64 GiB at about a megabyte a second.
pub(crate) const STREAM: Duration = Duration::from_hours(24);

/// Run `command`, such as `kubectl get` or a command in an instance, and
/// return what it printed. `input` is streamed to it while other threads
/// read its output, so a large archive never sits in memory.
pub(crate) fn run(command: Command, input: Option<&mut dyn Read>) -> Result<Vec<u8>> {
    run_within(command, input, COMMAND_LIMIT)
}

/// [`run`], killing the command once it has run for `limit`, as for a
/// control call that a stalled engine would otherwise hold.
pub(crate) fn run_within(
    mut command: Command,
    input: Option<&mut dyn Read>,
    limit: Duration,
) -> Result<Vec<u8>> {
    let name = name(&command);
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = spawn(&mut command).map_err(|error| {
        Error(format!(
            "cannot run {}: {error}; install it on the server",
            Path::new(command.get_program()).display()
        ))
    })?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error("no output pipe".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error("no error pipe".into()))?;
    let stdin = child.stdin.take();
    let child = Arc::new(Mutex::new(child));
    // the limit holds while input is still being written, too.
    let watchdog = Watchdog::start(child.clone(), limit);
    let activity = watchdog.activity.clone();
    let (output, errors, written, status) = std::thread::scope(|scope| {
        let output = scope.spawn(|| {
            // nothing these programs print for us is large; an instance
            // cannot fill the server's memory through them.
            let mut bytes = Vec::new();
            let mut reader = Touching {
                inner: &mut stdout,
                activity: activity.clone(),
            };
            (&mut reader)
                .take(OUTPUT_LIMIT + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > OUTPUT_LIMIT {
                // drain the rest so the program can exit, then refuse what
                // would otherwise be a silently cut answer.
                io::copy(&mut reader, &mut io::sink())?;
                return Err(io::Error::other(format!(
                    "{name} printed more than {} KiB",
                    OUTPUT_LIMIT >> 10
                )));
            }
            Ok(bytes)
        });
        let errors = scope.spawn(move || error_tail(&mut stderr));
        let written = match (input, stdin) {
            (Some(input), Some(mut stdin)) => io::copy(
                &mut Touching {
                    inner: input,
                    activity: watchdog.activity.clone(),
                },
                &mut stdin,
            )
            .map(drop),
            _ => Ok(()),
        };
        // the watchdog kills a command that stops making progress.
        let status = loop {
            // the lock is released before sleeping, for the watchdog.
            let polled = locked(&child).try_wait();
            match polled {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(error) => break Err(error),
            }
        };
        watchdog.stop();
        // a descendant may hold the pipes after the command exits.
        kill_group(&mut locked(&child));
        (output.join(), errors.join(), written, status)
    });
    let status = status?;
    if watchdog.fired() {
        return Err(Error(format!(
            "{name} did not finish in {}s",
            limit.as_secs()
        )));
    }
    let errors = errors.unwrap_or_default();
    if !status.success() {
        return Err(Error(failure(&name, &errors)));
    }
    written?;
    output
        .map_err(|_| Error(format!("{name} output reader failed")))?
        .map_err(Error::from)
}

/// Run `command` and hand its output to `consume`; fails unless both
/// finish cleanly.
pub(crate) fn stream(
    mut command: Command,
    consume: &mut dyn FnMut(&mut dyn Read) -> std::result::Result<(), String>,
) -> Result<()> {
    let name = name(&command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = spawn(&mut command)?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error("no output pipe".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error("no error pipe".into()))?;
    let errors = std::thread::spawn(move || error_tail(&mut stderr));
    let child = Arc::new(Mutex::new(child));
    let watchdog = Watchdog::start(child.clone(), STREAM);
    let consumed = consume(&mut Touching {
        inner: &mut stdout,
        activity: watchdog.activity.clone(),
    });
    drop(watchdog);
    if consumed.is_err() {
        // whatever the instance still sends is not wanted.
        kill_group(&mut locked(&child));
    }
    drop(stdout);
    let status = wait_for(&mut locked(&child), Duration::from_secs(30));
    kill_group(&mut locked(&child));
    let status = status?;
    let errors = errors.join().unwrap_or_default();
    consumed.map_err(|error| Error(format!("reading the workspace failed: {error}")))?;
    if !status.success() {
        return Err(Error(failure(&name, &errors)));
    }
    Ok(())
}

/// Start `command`, retrying briefly while its executable is busy: a file
/// just written, as kubectl replaced by an upgrade, can be held open for
/// writing by another process's fork for a moment.
pub fn spawn(command: &mut Command) -> io::Result<Child> {
    let mut attempts = 0;
    loop {
        match command.spawn() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy && attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            spawned => return spawned,
        }
    }
}

/// The program's file name, for messages.
fn name(command: &Command) -> String {
    let program = Path::new(command.get_program());
    program
        .file_name()
        .unwrap_or(program.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// Kills a process that makes no progress for [`IDLE`] or runs past its
/// limit; stopping or dropping it stops watching. It kills through the
/// shared [`Child`], which signals nothing once the child is reaped, so
/// a process that reused its pid is never killed.
struct Watchdog {
    activity: Arc<Activity>,
    done: Arc<std::sync::atomic::AtomicBool>,
    /// It killed the process for running past its limit.
    fired: Arc<std::sync::atomic::AtomicBool>,
}

/// When a watched stream last moved, in milliseconds since it started.
struct Activity {
    start: Instant,
    last: std::sync::atomic::AtomicU64,
}

impl Activity {
    fn touch(&self) {
        let now = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.last.store(now, std::sync::atomic::Ordering::Relaxed);
    }
    fn idle(&self) -> Duration {
        let last = self.last.load(std::sync::atomic::Ordering::Relaxed);
        self.start
            .elapsed()
            .saturating_sub(Duration::from_millis(last))
    }
}

impl Watchdog {
    fn start(child: Arc<Mutex<Child>>, limit: Duration) -> Self {
        use std::sync::atomic::Ordering;
        let activity = Arc::new(Activity {
            start: Instant::now(),
            last: std::sync::atomic::AtomicU64::new(0),
        });
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (activity, done, fired) = (activity.clone(), done.clone(), fired.clone());
            std::thread::spawn(move || {
                while !done.load(Ordering::Acquire) {
                    let late = activity.start.elapsed() > limit;
                    if late || activity.idle() > IDLE {
                        fired.store(late, Ordering::Release);
                        kill_group(&mut locked(&child));
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
        }
        Self {
            activity,
            done,
            fired,
        }
    }

    fn stop(&self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
    }

    fn fired(&self) -> bool {
        self.fired.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Kill `child` and the process group it leads, whose other members may
/// hold its pipes. Once the leader is reaped its id names the group only
/// while a member lives; the SSH runner accepts the same narrow reuse.
fn kill_group(child: &mut Child) {
    if let Ok(id) = i32::try_from(child.id()) {
        let _ = killpg(Pid::from_raw(id), Signal::SIGKILL);
    }
    let _ = child.kill();
}

/// The shared child, even if a thread panicked while holding it.
fn locked(child: &Mutex<Child>) -> MutexGuard<'_, Child> {
    child.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Records progress on every read.
struct Touching<R> {
    inner: R,
    activity: Arc<Activity>,
}

impl<R: Read> Read for Touching<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.activity.touch();
        Ok(count)
    }
}

/// Wait for `child`, killing it after `limit`.
fn wait_for(child: &mut Child, limit: Duration) -> io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            return child.wait();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Read all of a program's error output, so a talkative program never
/// blocks or takes SIGPIPE, and keep its last 64 KiB, where the error is.
pub(crate) fn error_tail(mut reader: impl Read) -> Vec<u8> {
    const KEPT: usize = 64 << 10;
    let mut tail = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                tail.extend_from_slice(&buffer[..count]);
                if tail.len() > KEPT {
                    tail.drain(..tail.len() - KEPT);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    tail
}

/// The useful line of a program's error output.
fn failure(name: &str, stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    if line.trim().is_empty() {
        return format!("{name} failed");
    }
    line.trim().chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bounded_run_is_killed_at_its_limit() {
        let mut command = Command::new("sh");
        command.args(["-c", "exec sleep 30"]);
        let started = Instant::now();
        let error = run_within(command, None, Duration::from_millis(200)).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(error.0, "sh did not finish in 0s");
    }

    #[test]
    fn a_descendant_holding_the_pipes_does_not_outlive_the_limit() {
        // the shell exits at once, or is killed at the limit, while its
        // background child keeps the output pipes open.
        for (script, expected) in [
            ("sleep 30 & exit 7", "sh failed"),
            ("sleep 30 & wait", "sh did not finish in 0s"),
        ] {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            let started = Instant::now();
            let error = run_within(command, None, Duration::from_millis(200)).unwrap_err();
            assert!(started.elapsed() < Duration::from_secs(5), "{script}");
            assert_eq!(error.0, expected);
        }
    }

    #[test]
    fn a_command_still_reading_its_input_stops_at_its_limit() {
        // tail reads its input to the end, which an endless input never has.
        let mut command = Command::new("tail");
        command.args(["-c", "1"]);
        let started = Instant::now();
        let error = run_within(
            command,
            Some(&mut io::repeat(b'x')),
            Duration::from_millis(300),
        )
        .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(error.0, "tail did not finish in 0s");
    }

    #[test]
    fn long_error_output_is_drained_and_its_end_reported() {
        let run = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            run_within(command, None, Duration::from_secs(10))
        };
        // a program writing past the capture must not die of a closed
        // pipe; the shell's own writes take SIGPIPE.
        let chatty = "i=0; while [ $i -lt 20000 ]; do echo 123456789 >&2; i=$((i+1)); done";
        assert_eq!(run(&format!("{chatty}; echo ok")).unwrap(), b"ok\n");
        let error = run("yes x | head -c 200000 >&2; echo final >&2; exit 1").unwrap_err();
        assert_eq!(error.0, "final");
        let mut command = Command::new("sh");
        command.args(["-c", "yes x | head -c 200000 >&2; echo final >&2; exit 1"]);
        let error = stream(command, &mut |output| {
            io::copy(output, &mut io::sink())
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap_err();
        assert_eq!(error.0, "final");
    }

    #[test]
    fn failures_keep_the_last_message() {
        assert_eq!(
            failure(
                "kubectl",
                b"warning\nError from server (Forbidden): pods is forbidden\n\n"
            ),
            "Error from server (Forbidden): pods is forbidden"
        );
        assert_eq!(failure("kubectl", b"\n"), "kubectl failed");
    }
}

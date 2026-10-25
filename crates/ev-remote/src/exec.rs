//! Running the command-line clients that drive guests, such as `kubectl`
//! and `docker`: input streamed in, output bounded, and stalled or overlong
//! commands killed.
use crate::Error;
use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The most a command may print for ev to read.
const OUTPUT_LIMIT: u64 = 1 << 20;
/// How long a stream may make no progress before it is killed, as when a
/// node stops answering without closing the connection.
const IDLE: Duration = Duration::from_mins(5);
/// How long filling or reading a workspace may take while its bytes keep
/// moving: 64 GiB at about a megabyte a second.
pub(crate) const STREAM: Duration = Duration::from_hours(24);

/// How a command may run: how long at most, whether it is killed when it
/// reads and prints nothing for a while, and when its caller gave up.
pub(crate) struct Bounds<'a> {
    pub(crate) limit: Duration,
    pub(crate) idle: bool,
    pub(crate) cancelled: &'a dyn Fn() -> bool,
}

impl Bounds<'_> {
    pub(crate) fn within(limit: Duration) -> Self {
        Bounds {
            limit,
            idle: true,
            cancelled: &|| false,
        }
    }
}

/// Run `command` with `input` streamed to it from another thread, so a
/// large archive never sits in memory, and kill it outside `bounds`.
pub(crate) fn run(
    mut command: Command,
    input: Option<&mut dyn Read>,
    bounds: &Bounds<'_>,
) -> Result<Vec<u8>, Error> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = spawn(&mut command).map_err(|error| {
        Error(format!(
            "cannot run {program}: {error}; install it on the server"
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
    let watchdog = Watchdog::start(child.id(), bounds.idle, bounds.limit);
    let activity = watchdog.activity.clone();
    let name = program.as_str();
    let (output, errors, written, status) = std::thread::scope(|scope| {
        let output = scope.spawn(move || {
            // nothing a client prints for us is large; a guest cannot fill
            // the server's memory through it.
            let mut bytes = Vec::new();
            let mut reader = Touching {
                inner: &mut stdout,
                activity: activity.clone(),
            };
            (&mut reader)
                .take(OUTPUT_LIMIT + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() as u64 > OUTPUT_LIMIT {
                // drain the rest so the client can exit, then refuse what
                // would otherwise be a silently cut answer.
                io::copy(&mut reader, &mut io::sink())?;
                return Err(io::Error::other(format!(
                    "{name} printed more than {} KiB",
                    OUTPUT_LIMIT >> 10
                )));
            }
            Ok(bytes)
        });
        let errors = scope.spawn(move || {
            let mut bytes = Vec::new();
            let _ = (&mut stderr).take(64 << 10).read_to_end(&mut bytes);
            bytes
        });
        let written = match (input, child.stdin.take()) {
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
        // a command that stops making progress must not hold the server.
        let status = wait_for(&mut child, bounds.limit, bounds.cancelled);
        // the child is reaped; its pid may be reused.
        watchdog.stop();
        (output.join(), errors.join(), written, status)
    });
    drop(watchdog);
    let status = status?;
    if (bounds.cancelled)() {
        return Err(Error("cancelled".into()));
    }
    let errors = errors.unwrap_or_default();
    if !status.success() {
        return Err(Error(failure(&errors)));
    }
    written?;
    output
        .map_err(|_| Error(format!("{program} output reader failed")))?
        .map_err(Error::from)
}

/// Run `command`, such as a guest's `worker pack`, and hand its output to
/// `consume`. Fails if `consume` fails or the command does not finish
/// cleanly, so a caller commits what it read only on success.
pub(crate) fn stream(
    mut command: Command,
    consume: &mut dyn FnMut(&mut dyn Read) -> Result<(), String>,
) -> Result<(), Error> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = spawn(&mut command)?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error("no output pipe".into()))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| Error("no error pipe".into()))?;
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = (&mut stderr).take(64 << 10).read_to_end(&mut bytes);
        bytes
    });
    let watchdog = Watchdog::start(child.id(), true, STREAM);
    let consumed = consume(&mut Touching {
        inner: &mut stdout,
        activity: watchdog.activity.clone(),
    });
    drop(watchdog);
    if consumed.is_err() {
        // whatever the guest still sends is not wanted.
        let _ = child.kill();
    }
    drop(stdout);
    let status = wait_for(&mut child, Duration::from_secs(30), &|| false)?;
    let errors = errors.join().unwrap_or_default();
    // the guest's own error explains a stream that ended early; a stream
    // ev stopped reading, as at a size limit, explains itself.
    if !status.success() && (consumed.is_ok() || !errors.is_empty()) {
        return Err(Error(failure(&errors)));
    }
    consumed.map_err(|error| Error(format!("reading the workspace failed: {error}")))
}

/// Start `command`, retrying briefly while its executable is busy: a file
/// just written, as a client replaced by an upgrade, can be held open for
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

/// Kills a process that runs past its limit or, when asked, makes no
/// progress for [`IDLE`]; stopping or dropping it stops watching.
struct Watchdog {
    activity: std::sync::Arc<Activity>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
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
    /// Kill `pid` after `limit`, or with `idle`, once it stalls for
    /// [`IDLE`]. Waiting for the process enforces `limit` too, but only
    /// after its input is written, which a slow guest can hold up.
    fn start(pid: u32, idle: bool, limit: Duration) -> Self {
        use std::sync::atomic::Ordering;
        let activity = std::sync::Arc::new(Activity {
            start: Instant::now(),
            last: std::sync::atomic::AtomicU64::new(0),
        });
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let (activity, done) = (activity.clone(), done.clone());
            std::thread::spawn(move || {
                while !done.load(Ordering::Acquire) {
                    if idle && activity.idle() > IDLE || activity.start.elapsed() > limit {
                        if let Ok(pid) = i32::try_from(pid) {
                            let _ = nix::sys::signal::kill(
                                nix::unistd::Pid::from_raw(pid),
                                nix::sys::signal::Signal::SIGKILL,
                            );
                        }
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
        }
        Self { activity, done }
    }

    fn stop(&self) {
        self.done.store(true, std::sync::atomic::Ordering::Release);
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Records progress on every read.
struct Touching<R> {
    inner: R,
    activity: std::sync::Arc<Activity>,
}

impl<R: Read> Read for Touching<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.activity.touch();
        Ok(count)
    }
}

/// Wait for `child`, killing it after `limit` or once `cancelled`.
fn wait_for(
    child: &mut Child,
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() > deadline || cancelled() {
            let _ = child.kill();
            return child.wait();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The useful line of a client's error output: the last one that is not a
/// pointer to its help.
pub(crate) fn failure(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("Usage:") && !line.starts_with("Run '"))
        .unwrap_or("the command failed");
    line.chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_still_reading_its_input_stops_at_its_limit() {
        // reads forever and prints nothing until its input ends.
        let mut command = Command::new("tail");
        command.args(["-c", "1"]);
        let start = Instant::now();
        let result = run(
            command,
            Some(&mut io::repeat(0)),
            &Bounds::within(Duration::from_secs(1)),
        );
        assert!(result.is_err());
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn failures_keep_the_last_message() {
        assert_eq!(
            failure(b"warning\nError from server (Forbidden): pods is forbidden\n\n"),
            "Error from server (Forbidden): pods is forbidden"
        );
        assert_eq!(
            failure(
                b"invalid argument \"4Gi\" for \"-m, --memory\" flag: invalid suffix: 'gi'\n\nUsage:  docker create [OPTIONS] IMAGE\n\nRun 'docker create --help' for more information\n"
            ),
            "invalid argument \"4Gi\" for \"-m, --memory\" flag: invalid suffix: 'gi'"
        );
    }
}

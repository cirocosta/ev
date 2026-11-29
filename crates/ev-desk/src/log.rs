//! The panic record: one line per panic in `$EV_STATE/logs/view.log`,
//! with the installed app's server start ([`note`]) and the output of the
//! CLI it runs.
//!
//! Finder starts the viewer with stderr on `/dev/null`, so the default
//! hook's message is lost with the process; this file names the line
//! afterwards.
//!
//! Format, one record per panic, as the old viewer wrote it:
//!
//! ```text
//! 2026-11-13T21:26:58.853Z thread 'main' panicked at crates/ev-desk/src/feed.rs:120:9: the message
//! ```
//!
//! UTC time with milliseconds, the thread's name (`<unnamed>` when it has
//! none), the source location, and the message. With `RUST_BACKTRACE` set
//! (and not `0`) the backtrace follows the record.
//!
//! Rotation: [`rotate`] runs once at start. A log above 1 MiB is copied to
//! `view.log.1`, replacing the one before, and emptied in place. It is not
//! renamed, because a viewer that `ev view` started holds the file open as
//! stderr in append mode and a rename would take its next writes out of
//! the log.
//!
//! The file is created with mode 0600 and its directory with 0700.

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The exit status of a viewer that a panic on its UI thread ended:
/// `EX_SOFTWARE` of sysexits(3). The application shows its alert first.
pub const PANIC_STATUS: i32 = 70;

/// The size above which [`rotate`] sets the log aside.
const ROTATE_ABOVE: u64 = 1 << 20;

/// Ends the process with [`PANIC_STATUS`]. The window is not kept alive:
/// a panic may have left its state half changed.
pub fn exit_after_panic() -> ! {
    std::process::exit(PANIC_STATUS)
}

/// Rotates the log if it is too large, then makes every later panic, on
/// any thread, append a record to `path` before the previous hook runs, so
/// that stderr reads as it did. Call it first in `main`.
pub fn install(path: PathBuf) {
    if let Err(error) = rotate(&path) {
        eprintln!("ev-view: cannot rotate {}: {error}", path.display());
    }
    // read here: the hook must not wait on the environment's lock.
    let backtrace = std::env::var_os("RUST_BACKTRACE").is_some_and(|value| value != "0");
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let record = record(info, backtrace);
        // a failed write has nowhere to be reported: this is the report.
        let _ = append(&path, record.as_bytes());
        previous(info);
    }));
}

/// Copies a log above 1 MiB to `<path>.1` and empties it in place. A
/// missing log is fine. Two viewers that start together both see the size,
/// so one at a time holds a lock and reads the size again; the one that
/// finds the lock taken leaves the log to its holder.
pub fn rotate(path: &Path) -> io::Result<()> {
    let log = match OpenOptions::new().write(true).open(path) {
        Ok(log) => log,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if log.metadata()?.len() <= ROTATE_ABOVE {
        return Ok(());
    }
    match log.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(error)) => return Err(error),
    }
    if log.metadata()?.len() > ROTATE_ABOVE {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".1");
        fs::copy(path, &aside)?;
        log.set_len(0)?;
    }
    Ok(())
}

/// The text of one record.
/// Now, in UTC with milliseconds, as a record starts.
fn now() -> String {
    // not `Utc::now`, which panics on a clock before 1970.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(now.as_secs())
        .ok()
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, now.subsec_nanos()))
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Appends one line about the viewer's own start to the log at `path`,
/// for what a Finder launch, with stderr on `/dev/null`, would lose.
pub(crate) fn note(path: &Path, message: &str) {
    let line = format!("{} ev-view: {message}\n", now());
    // a failed write has nowhere to be reported
    let _ = append(path, line.as_bytes());
}

fn record(info: &PanicHookInfo<'_>, backtrace: bool) -> String {
    let time = now();
    let thread = std::thread::current();
    let name = thread.name().unwrap_or("<unnamed>");
    let mut text = format!("{time} thread '{name}' panicked at ");
    let _ = match info.location() {
        Some(location) => write!(text, "{location}"),
        None => write!(text, "<unknown>"),
    };
    let message = info.payload_as_str().unwrap_or("<not a string>");
    let _ = writeln!(text, ": {message}");
    if backtrace {
        // not `capture`, which lets `RUST_LIB_BACKTRACE` overrule.
        let _ = write!(text, "{}", Backtrace::force_capture());
    }
    text
}

/// Appends `bytes` in one write, so records of two threads do not mix.
fn append(path: &Path, bytes: &[u8]) -> io::Result<()> {
    opened(path)?.write_all(bytes)
}

/// The log at `path`, opened to append and private to this account, its
/// directory made when missing.
pub(crate) fn opened(path: &Path) -> io::Result<File> {
    if let Some(directory) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)?;
    }
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Output, Stdio};

    use super::*;

    /// Names the log for the child process; `child` does nothing without it.
    const LOG: &str = "EV_DESK_TEST_PANIC_LOG";
    const THREAD: &str = "panic-log-worker";
    const MESSAGE: &str = "boom at line ";

    // the message carries the line, so the parent can check the location.
    #[rustfmt::skip]
    fn fail() { panic!("{MESSAGE}{}", line!()) }

    /// The child: a hook is process-global, so only a process of its own
    /// may install one. It panics on a named thread, then on an unnamed one.
    #[test]
    fn child() {
        let Some(log) = std::env::var_os(LOG) else {
            return;
        };
        install(PathBuf::from(log));
        let named = std::thread::Builder::new().name(THREAD.into()).spawn(fail);
        assert!(named.is_ok_and(|handle| handle.join().is_err()));
        assert!(std::thread::spawn(fail).join().is_err());
    }

    fn run_child(log: &Path) -> Output {
        let exe = std::env::current_exe().expect("test executable");
        Command::new(exe)
            .args(["--exact", "log::tests::child", "--nocapture"])
            .env(LOG, log)
            .env_remove("RUST_BACKTRACE")
            .stdin(Stdio::null())
            .output()
            .expect("run the child")
    }

    #[test]
    fn a_panic_on_any_thread_appends_a_record() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("logs/view.log");
        let output = run_child(&log);
        assert!(output.status.success(), "{output:?}");
        let text = fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        let (named, unnamed) = (lines[0], lines[1]);
        let line = fail_line();
        let at = format!("src/log.rs:{line}:");
        assert!(
            named.contains(&format!("thread '{THREAD}' panicked at ")),
            "{named}"
        );
        assert!(
            unnamed.contains("thread '<unnamed>' panicked at "),
            "{unnamed}"
        );
        for record in lines {
            // 2026-11-13T21:26:58.853Z, UTC with milliseconds.
            let time = record.split(' ').next().unwrap();
            assert_eq!(time.len(), 24, "{record}");
            assert!(time.ends_with('Z') && &time[10..11] == "T" && &time[19..20] == ".");
            assert!(record.contains(&at), "{record} lacks {at}");
            assert!(record.ends_with(&format!(": {MESSAGE}{line}")), "{record}");
        }
        // the previous hook still ran: stderr has the default message.
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(MESSAGE), "{stderr}");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&log), 0o600);
        assert_eq!(mode(log.parent().unwrap()), 0o700);
    }

    /// The line of the `fail` function, found in this file's source.
    fn fail_line() -> u32 {
        let source = include_str!("log.rs");
        let index = source
            .lines()
            .position(|line| line.starts_with("    fn fail() {"))
            .unwrap();
        u32::try_from(index).unwrap() + 1
    }

    #[test]
    fn a_note_is_one_timestamped_line() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("logs").join("view.log");
        note(&log, "cannot run /gone/ev: No such file or directory");
        note(&log, "second");
        let text = fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(
            lines[0].ends_with(" ev-view: cannot run /gone/ev: No such file or directory"),
            "{text}"
        );
        assert!(
            lines[0].starts_with("20") && lines[0].contains('T'),
            "{text}"
        );
    }

    #[test]
    fn records_accumulate_across_runs() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        run_child(&log);
        run_child(&log);
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 4);
    }

    #[test]
    fn rotate_moves_a_large_log_aside_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        let big = vec![b'x'; usize::try_from(ROTATE_ABOVE).unwrap() + 1];
        fs::write(&log, &big).unwrap();
        fs::write(dir.path().join("view.log.1"), "older").unwrap();
        // an inherited stderr: a descriptor open in append mode.
        let mut inherited = OpenOptions::new().append(true).open(&log).unwrap();
        let inode = |p: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(p).unwrap());
        let before = inode(&log);
        rotate(&log).unwrap();
        assert_eq!(fs::metadata(&log).unwrap().len(), 0);
        assert_eq!(inode(&log), before);
        assert_eq!(fs::read(dir.path().join("view.log.1")).unwrap(), big);
        inherited.write_all(b"after\n").unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "after\n");
    }

    #[test]
    fn rotate_leaves_small_missing_and_exact_size_logs() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        rotate(&log).unwrap();
        assert!(!log.exists());
        fs::write(&log, "small").unwrap();
        rotate(&log).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), "small");
        let exact = vec![b'y'; usize::try_from(ROTATE_ABOVE).unwrap()];
        fs::write(&log, &exact).unwrap();
        rotate(&log).unwrap();
        assert_eq!(fs::read(&log).unwrap(), exact);
        assert!(!dir.path().join("view.log.1").exists());
    }

    #[test]
    fn rotate_leaves_the_log_to_a_holder_of_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        fs::write(&log, vec![b'z'; usize::try_from(ROTATE_ABOVE).unwrap() + 1]).unwrap();
        let holder = OpenOptions::new().write(true).open(&log).unwrap();
        holder.lock().unwrap();
        rotate(&log).unwrap();
        assert!(fs::metadata(&log).unwrap().len() > ROTATE_ABOVE);
        assert!(!dir.path().join("view.log.1").exists());
    }

    #[test]
    fn the_exit_status_is_ex_software() {
        assert_eq!(PANIC_STATUS, 70);
    }
}

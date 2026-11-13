//! A record of every panic, appended to a log file. Finder starts the
//! viewer with stderr on `/dev/null`, so the default hook's message is
//! lost with the process; the file is what names the line afterwards.

use std::backtrace::Backtrace;
use std::fmt::Write as _;
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The size above which `install` sets the log aside as `<log>.1`.
const ROTATE_ABOVE: u64 = 1 << 20;

/// Appends a record of each panic, on any thread, to `path`, then runs
/// the hook that was there before, so stderr reads as it did. A backtrace
/// follows the record when `RUST_BACKTRACE` asks the default hook for
/// one. A log larger than `ROTATE_ABOVE` is first set aside as
/// `<path>.1`, replacing the one before it; nothing else touches the file
/// until a panic.
pub fn install(path: PathBuf) {
    if std::fs::metadata(&path).is_ok_and(|log| log.len() > ROTATE_ABOVE) {
        let _ = set_aside(&path);
    }
    // read here, not in the hook, which must not wait on the environment's
    // lock. the default hook's rule: set, and not to 0.
    let backtrace = std::env::var_os("RUST_BACKTRACE").is_some_and(|value| value != "0");
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        append(&path, info, backtrace);
        previous(info);
    }));
}

/// Copies a log that is still above the limit to `<path>.1` and empties
/// it. Not a rename: a viewer that `ev view` started holds this file open
/// as stderr, and a rename would take what it writes next out of the log.
/// Every holder appends, so its next write lands at the new end; one
/// between the copy and the emptying is lost.
fn set_aside(path: &Path) -> std::io::Result<()> {
    let log = std::fs::OpenOptions::new().write(true).open(path)?;
    // two viewers that start together both see the size. one at a time,
    // and the size read again: the second would copy the log the first
    // has just emptied over what that one set aside. a start that finds
    // the lock taken leaves the log to its holder rather than wait.
    log.try_lock()?;
    if log.metadata()?.len() > ROTATE_ABOVE {
        let mut aside = path.as_os_str().to_owned();
        aside.push(".1");
        std::fs::copy(path, aside)?;
        log.set_len(0)?;
    }
    Ok(())
}

/// Writes one record: the time, thread, location and message on a line,
/// then the backtrace when `backtrace` asks for one. This runs in
/// the panic hook, where a panic aborts with no message and a lock may
/// belong to the panicking thread: it takes no lock of the viewer's,
/// ignores every error, and hands the file one whole record in one write.
fn append(path: &Path, info: &PanicHookInfo<'_>, backtrace: bool) {
    // not `Utc::now`, which panics on a clock before 1970.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let time = i64::try_from(now.as_secs())
        .ok()
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, now.subsec_nanos()))
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let thread = std::thread::current();
    let thread = thread.name().unwrap_or("<unnamed>");
    let mut record = format!("{time} thread '{thread}' panicked at ");
    let _ = match info.location() {
        Some(location) => write!(record, "{location}"),
        None => write!(record, "<unknown>"),
    };
    let message = info.payload_as_str().unwrap_or("<not a string>");
    let _ = writeln!(record, ": {message}");
    if backtrace {
        // not `capture`, which lets `RUST_LIB_BACKTRACE` overrule.
        let _ = write!(record, "{}", Backtrace::force_capture());
    }
    if let Some(directory) = path.parent() {
        let _ = std::fs::create_dir_all(directory);
    }
    let log = crate::workbench_store::private_options()
        .append(true)
        .create(true)
        .open(path);
    if let Ok(mut log) = log {
        let _ = log.write_all(record.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::{Command, Output, Stdio};

    use super::*;

    /// Names the log for the child process; `child` does nothing without it.
    const LOG: &str = "EV_TEST_PANIC_LOG";
    const THREAD: &str = "panic-log-worker";
    const MESSAGE: &str = "boom at line ";

    // the message carries the line, so the parent can check the location.
    #[rustfmt::skip]
    fn fail() { panic!("{MESSAGE}{}", line!()) }

    /// The child process: a hook is process-global, so only a process of
    /// its own may install one. It panics on a named thread that is not
    /// the main one.
    #[test]
    fn child() {
        let Some(log) = std::env::var_os(LOG) else {
            return;
        };
        install(log.into());
        let worker = std::thread::Builder::new()
            .name(THREAD.into())
            .spawn(fail)
            .unwrap();
        // fails this test with the worker's panic; the hook does not run again.
        std::panic::resume_unwind(worker.join().unwrap_err());
    }

    /// `child` in a process of its own, with only `backtrace` set of the
    /// variables that ask for one.
    fn child_process(log: &Path, backtrace: &[(&str, &str)]) -> Command {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "panic_log::tests::child", "--nocapture"])
            .env(LOG, log)
            .env_remove("RUST_LIB_BACKTRACE")
            .env_remove("RUST_BACKTRACE")
            .envs(backtrace.iter().copied());
        child
    }

    /// Runs `child` and returns how it ended.
    fn panic_with(log: &Path, backtrace: &[(&str, &str)]) -> Output {
        let output = child_process(log, backtrace).output().unwrap();
        // the panic's outcome: the child fails, and stderr still has the
        // message of the hook that was installed first.
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(101), "{stderr}");
        assert!(stderr.contains(MESSAGE), "{stderr}");
        output
    }

    /// Checks that `record` is one whole record of the child's panic.
    fn assert_record(record: &str) {
        let (time, rest) = record.split_once(' ').unwrap();
        assert!(
            chrono::DateTime::parse_from_rfc3339(time).is_ok(),
            "{record}"
        );
        let location = rest
            .strip_prefix(&format!("thread '{THREAD}' panicked at {}:", file!()))
            .unwrap_or_else(|| panic!("{record}"));
        let (location, message) = location.split_once(": ").unwrap();
        let (line, column) = location.split_once(':').unwrap();
        assert!(column.parse::<u32>().is_ok(), "{record}");
        assert_eq!(message, format!("{MESSAGE}{line}"), "{record}");
    }

    /// Whether a backtrace in `text` has the frame of `fail`: a numbered
    /// line that names it. linux prints the path to it,
    /// `ev_view::panic_log::tests::fail`, from the symbol table. macos
    /// prints `fail` alone, from the debug info, where this profile's
    /// `line-tables-only` keeps the name and not the path.
    fn has_frame(text: &str) -> bool {
        text.lines().any(|line| {
            let frame = line.trim_start().split_once(": ");
            frame.is_some_and(|(index, name)| {
                index.parse::<u32>().is_ok() && name.split("::").any(|part| part == "fail")
            })
        })
    }

    #[test]
    fn a_panic_on_a_named_thread_leaves_one_record() {
        let dir = tempfile::tempdir().unwrap();
        // the hook makes the directory: nothing creates it at startup.
        let log = dir.path().join("logs/view.log");
        panic_with(&log, &[]);
        let text = fs::read_to_string(&log).unwrap();
        let record = text.strip_suffix('\n').unwrap();
        assert!(!record.contains('\n'), "{text}");
        assert_record(record);
    }

    #[test]
    fn a_backtrace_follows_the_record_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        panic_with(&log, &[("RUST_BACKTRACE", "1")]);
        let text = fs::read_to_string(&log).unwrap();
        let (record, backtrace) = text.split_once('\n').unwrap();
        assert_record(record);
        assert!(has_frame(backtrace), "{text}");
        assert!(text.ends_with('\n') && !text.ends_with("\n\n"), "{text:?}");
    }

    #[test]
    fn only_rust_backtrace_decides_the_backtrace() {
        // the default hook reads `RUST_BACKTRACE` alone, and the log must
        // hold what stderr would: `RUST_LIB_BACKTRACE` changes neither.
        for (backtrace, wanted) in [
            (
                &[("RUST_BACKTRACE", "1"), ("RUST_LIB_BACKTRACE", "0")][..],
                true,
            ),
            (
                &[("RUST_BACKTRACE", "0"), ("RUST_LIB_BACKTRACE", "1")][..],
                false,
            ),
            (&[("RUST_LIB_BACKTRACE", "1")][..], false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let log = dir.path().join("view.log");
            let output = panic_with(&log, backtrace);
            let text = fs::read_to_string(&log).unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(has_frame(&text), wanted, "{backtrace:?}: {text}");
            assert_eq!(has_frame(&stderr), wanted, "{backtrace:?}: {stderr}");
        }
    }

    #[test]
    fn a_second_panic_appends() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        fs::write(&log, "earlier\n").unwrap();
        panic_with(&log, &[]);
        panic_with(&log, &[]);
        let text = fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert_eq!(lines[0], "earlier");
        assert_record(lines[1]);
        assert_record(lines[2]);
    }

    #[test]
    fn a_log_above_the_limit_is_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        let aside = dir.path().join("view.log.1");
        fs::write(&aside, "oldest\n").unwrap();
        fs::File::create(&log)
            .unwrap()
            .set_len(ROTATE_ABOVE)
            .unwrap();

        // at the limit the log stays, and the record takes it past it.
        panic_with(&log, &[]);
        assert_eq!(fs::read_to_string(&aside).unwrap(), "oldest\n");
        let grown = fs::metadata(&log).unwrap().len();
        assert!(grown > ROTATE_ABOVE);

        panic_with(&log, &[]);
        assert_eq!(fs::metadata(&aside).unwrap().len(), grown);
        let text = fs::read_to_string(&log).unwrap();
        assert_record(text.strip_suffix('\n').unwrap());
    }

    #[test]
    fn stderr_held_on_the_log_stays_in_it_through_rotations() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        let aside = dir.path().join("view.log.1");
        // as `ev view` opens the stderr of the viewer it spawns.
        let stderr = || {
            fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&log)
                .unwrap()
        };
        // a viewer that keeps running while later ones start.
        let mut running = stderr();
        for round in ["first", "second"] {
            running.set_len(ROTATE_ABOVE + 1).unwrap();
            let status = child_process(&log, &[])
                .stdout(Stdio::null())
                .stderr(stderr())
                .status()
                .unwrap();
            assert_eq!(status.code(), Some(101));
            writeln!(running, "{round}").unwrap();

            // the start set the old log aside, and all that came after is
            // in the new one: the record, the default hook's message on
            // the child's stderr, and the running viewer's line.
            assert!(fs::metadata(&aside).unwrap().len() > ROTATE_ABOVE);
            let text = fs::read_to_string(&log).unwrap();
            assert_eq!(text.matches(MESSAGE).count(), 2, "{text}");
            assert!(text.ends_with(&format!("\n{round}\n")), "{text}");
        }
    }

    #[test]
    fn a_start_during_another_rotation_leaves_it_alone() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        let aside = dir.path().join("view.log.1");
        fs::write(&aside, "oldest\n").unwrap();
        // another viewer is setting this log aside: it holds the lock.
        let other = fs::File::create(&log).unwrap();
        other.set_len(ROTATE_ABOVE + 1).unwrap();
        other.try_lock().unwrap();

        // a copy now could follow the other's emptying, and replace what
        // that one set aside with the little that came after.
        panic_with(&log, &[]);
        assert_eq!(fs::read_to_string(&aside).unwrap(), "oldest\n");
        let grown = fs::metadata(&log).unwrap().len();
        assert!(grown > ROTATE_ABOVE + 1);

        // only that start skipped it: the next one finds the lock free.
        drop(other);
        panic_with(&log, &[]);
        assert_eq!(fs::metadata(&aside).unwrap().len(), grown);
        let text = fs::read_to_string(&log).unwrap();
        assert_record(text.strip_suffix('\n').unwrap());
    }

    #[test]
    fn a_start_that_another_one_beat_keeps_what_that_one_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("view.log");
        let aside = dir.path().join("view.log.1");
        // two viewers start on a log above the limit and both see its
        // size. the first has set it aside and written since; the second
        // comes here with the size it saw before.
        fs::write(&aside, "the crash record\n").unwrap();
        fs::write(&log, "since\n").unwrap();
        set_aside(&log).unwrap();
        assert_eq!(fs::read_to_string(&aside).unwrap(), "the crash record\n");
        assert_eq!(fs::read_to_string(&log).unwrap(), "since\n");
    }

    #[test]
    fn an_unwritable_log_leaves_the_panic_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        // a file where the log's directory would be: nothing can open.
        let blocker = dir.path().join("logs");
        fs::write(&blocker, "in the way").unwrap();
        panic_with(&blocker.join("view.log"), &[]);
        assert_eq!(fs::read_to_string(&blocker).unwrap(), "in the way");
    }
}

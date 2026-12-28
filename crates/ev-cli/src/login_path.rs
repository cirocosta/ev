//! The `PATH` of the login shell, for an app launch. Launch Services starts
//! the app with a bare `PATH`, so the tools a shell profile adds would be
//! missing from the server, the viewer and every session they create.
//!
//! A launch does not wait for a profile: it uses the answer that the launch
//! before it cached, and leaves a refresh behind for the launch after it.
//! Only the refresh runs the shell.
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};

/// The hidden command that a launch leaves behind; see [`refresh`].
pub const REFRESH: &str = "__login-path";
/// The file in the state directory that holds the last answer.
const CACHE: &str = "login-path";
/// How long a launch with no cached answer waits for its refresh.
const LAUNCH: Duration = Duration::from_secs(2);
/// What the refresh takes at most, 10 s in all. No launch waits that long,
/// so a slow profile, which would never answer a launch in time, still
/// gets cached.
const BEHIND: Time = Time {
    answer: Duration::from_millis(9500),
    listing: Duration::from_millis(500),
};
/// Lists the processes; at this path on macOS and on Linux.
const PS: &str = "/bin/ps";
/// The longest `PATH` accepted, in bytes.
const LIMIT: usize = 16 * 1024;
/// How much of what a profile prints is read in search of the answer.
const PRINTED: usize = 256 * 1024;
/// The shells known to take `-l -i -c`.
const SHELLS: &[&str] = &["bash", "dash", "fish", "ksh", "sh", "zsh"];

/// The time a refresh has: for the shell to answer, and then for ps to list
/// what the shell left behind.
#[derive(Clone, Copy)]
struct Time {
    answer: Duration,
    listing: Duration,
}

/// The `PATH` for what an app launch starts, or `None` to leave the one of
/// this process: the launch did not ask, `$SHELL` is unknown, or there is
/// no cached answer and the refresh brought no usable one in time.
pub fn launch(state: &Path) -> Option<String> {
    if std::env::var_os("EV_LOGIN_PATH")? != "1" {
        return None;
    }
    known(&std::env::var_os("SHELL")?)?;
    let current = match std::env::var("PATH") {
        Ok(current) => current,
        Err(std::env::VarError::NotPresent) => String::new(),
        // sessions take their environment as text; leave such a PATH alone.
        Err(std::env::VarError::NotUnicode(_)) => return None,
    };
    let login = resolve(&state.join(CACHE), LAUNCH, start_refresh)?;
    Some(merge(&login, &current))
}

/// The cached answer for a launch, which starts `refresh` in any case.
/// With nothing cached, as on a first launch, the launch waits at most
/// `wait` for that refresh and takes what it cached.
fn resolve(cache: &Path, wait: Duration, refresh: impl FnOnce(Stdio)) -> Option<String> {
    if let Some(login) = cached(cache) {
        refresh(Stdio::null());
        return Some(login);
    }
    // a byte signals that the cache is ready. older helpers close the pipe.
    let (done, held) = io::pipe().ok()?;
    refresh(held.into());
    finished(done.take(1), wait);
    cached(cache)
}

/// The answer in `cache`, when the file holds a valid one.
fn cached(cache: &Path) -> Option<String> {
    let mut path = String::new();
    // one byte past the limit shows a file that is too large.
    let mut cache = File::open(cache).ok()?.take(LIMIT as u64 + 1);
    cache.read_to_string(&mut path).ok()?;
    valid(&path).then_some(path)
}

/// Starts the hidden command, with `stdout` as its output, as the child of
/// no process. This one becomes the viewer, which would never reap a child
/// it did not start.
fn start_refresh(stdout: Stdio) {
    let Ok(ev) = std::env::current_exe() else {
        return;
    };
    // sh leaves its background job to init and exits at once.
    let _ = Command::new("/bin/sh")
        .args(["-c", "\"$0\" \"$1\" --notify-ready &"])
        .arg(ev)
        .arg(REFRESH)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null())
        .status();
}

/// waits until the bounded reader finishes or its caller runs out of time.
fn finished(mut done: impl Read + Send + 'static, wait: Duration) {
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = io::copy(&mut done, &mut io::sink());
        let _ = sender.send(());
    });
    let _ = receiver.recv_timeout(wait);
}

/// Asks the shell again and caches its answer for the next launch.
pub fn refresh(state: &Path, notify: bool) -> io::Result<()> {
    // a session of its own, or no shell at all. the session holds whatever
    // the shell starts, so that all of it can be found and killed, and it
    // has no terminal, where an interactive shell in a background group
    // would stop.
    if rustix::process::setsid().is_err() {
        return Ok(());
    }
    let Some(shell) = std::env::var_os("SHELL") else {
        return Ok(());
    };
    match known(&shell) {
        Some(shell) => rewrite(
            shell,
            Path::new(PS),
            &state.join(CACHE),
            BEHIND,
            notify.then_some(&mut io::stdout().lock() as &mut dyn Write),
        ),
        None => Ok(()),
    }
}

/// Replaces `cache` with the shell's answer. No usable answer leaves the
/// last one in place.
fn rewrite(
    shell: &Path,
    ps: &Path,
    cache: &Path,
    time: Time,
    ready: Option<&mut dyn Write>,
) -> io::Result<()> {
    with_answer(shell, ps, time, |path| {
        store(cache, path)?;
        if let Some(out) = ready {
            // the launcher may already have timed out and closed its pipe.
            let _ = out.write_all(b"R").and_then(|()| out.flush());
        }
        Ok(())
    })
    .unwrap_or(Ok(()))
}

fn store(cache: &Path, path: &str) -> io::Result<()> {
    if let Some(state) = cache.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state)?;
    }
    // renamed over the cache, so a launch reads the last answer or this
    // one, never a part of either.
    let new = cache.with_extension(std::process::id().to_string());
    let written = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&new)
        .and_then(|mut file| file.write_all(path.as_bytes()))
        .and_then(|()| fs::rename(&new, cache));
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written
}

/// `shell` as a path, when it is absolute and names a known shell.
fn known(shell: &OsStr) -> Option<&Path> {
    let shell = Path::new(shell);
    let name = shell.file_name()?.to_str()?;
    (shell.is_absolute() && SHELLS.contains(&name)).then_some(shell)
}

/// Asks `shell`, run as a login and interactive shell, for its `PATH`,
/// within `time`. The refresh also clears jobs it finds in its own session.
fn with_answer<T>(
    shell: &Path,
    ps: &Path,
    time: Time,
    publish: impl FnOnce(&str) -> T,
) -> Option<T> {
    // new for each run, so nothing a profile prints passes for one.
    let marker = format!("__ev_login_path_{}__", ev_client::new_input_id());
    let mut command = Command::new(shell);
    command
        .args(["-l", "-i", "-c"])
        .arg(format!("printf '%s%s%s' {marker} \"$PATH\" {marker}"));
    let (mut child, path) = started(&mut command, time.answer, move |printed| {
        read(printed, marker.as_bytes())
    })?;
    // the answer is in or the shell's time is up.
    // the child still reserves its group ID while we signal it.
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    let _ = child.kill();
    let _ = child.wait();
    let published = path.as_deref().filter(|path| valid(path)).map(publish);
    end_jobs(ps, time.listing);
    published
}

/// Starts `command` with nothing to read, in a process group of its own,
/// and waits at most `wait` for what `read` makes of its output. The child
/// may still run; the caller ends it.
fn started<T: Send + 'static>(
    command: &mut Command,
    wait: Duration,
    read: impl FnOnce(ChildStdout) -> Option<T> + Send + 'static,
) -> Option<(Child, Option<T>)> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .ok()?;
    let output = child.stdout.take();
    let (sender, receiver) = mpsc::channel();
    // a process that left the group can hold the pipe open for longer, so
    // the wait is for the reader, not in the read.
    std::thread::spawn(move || {
        let _ = sender.send(output.and_then(read));
    });
    let made = receiver.recv_timeout(wait).ok().flatten();
    Some((child, made))
}

/// a background job can create another group after ps takes its snapshot.
fn end_jobs(ps: &Path, listing: Duration) {
    let own = rustix::process::getpid();
    if rustix::process::getsid(None) != Ok(own) {
        return;
    }
    let deadline = Instant::now() + listing;
    for _ in 0..4 {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let mut groups = HashSet::new();
        for (pid, group) in processes(&listed(ps, remaining)) {
            if group != own
                && rustix::process::getsid(Some(pid)) == Ok(own)
                && rustix::process::getpgid(Some(pid)) == Ok(group)
            {
                groups.insert(group);
            }
        }
        if groups.is_empty() {
            break;
        }
        for group in groups {
            if Instant::now() >= deadline {
                return;
            }
            kill_job(group, deadline);
        }
    }
}

// A helper signalling its own group can die before the other members
// on macOS. Keep the helper in the job with a pipe while the session
// leader signals it from outside. The kernel refuses to join a group
// that disappeared or whose ID now belongs to another session.
fn kill_job(group: Pid, deadline: Instant) {
    let own = rustix::process::getpid();
    if group == own || rustix::process::getsid(None) != Ok(own) {
        return;
    }
    let Ok((done, held)) = io::pipe() else { return };
    let helper = Command::new("/bin/cat")
        .env_clear()
        .process_group(group.as_raw_pid())
        .stdin(Stdio::piped())
        .stdout(held)
        .stderr(Stdio::null())
        .spawn();
    if let Ok(mut helper) = helper {
        let pid = Pid::from_child(&helper);
        if rustix::process::getsid(Some(pid)) == Ok(own)
            && rustix::process::getpgid(Some(pid)) == Ok(group)
            && Instant::now() < deadline
        {
            let _ = kill_process_group(group, Signal::KILL);
        }
        // Let cat exit even if the group could not be verified.
        drop(helper.stdin.take());
        reap_helper(helper, done, deadline);
    }
}

fn reap_helper(mut helper: Child, done: io::PipeReader, deadline: Instant) {
    finished(done, deadline.saturating_duration_since(Instant::now()));
    let _ = helper.kill();
    let _ = helper.wait();
}

/// What `ps` prints: the pid and the process group of every process. A ps
/// that takes longer than `wait` is killed and lists nothing.
fn listed(ps: &Path, wait: Duration) -> String {
    let mut command = Command::new(ps);
    command.args(["-A", "-o", "pid=", "-o", "pgid=", "-o", "stat="]);
    let Some((mut child, listed)) = started(&mut command, wait, |mut printed| {
        let mut listed = String::new();
        printed.read_to_string(&mut listed).ok()?;
        Some(listed)
    }) else {
        return String::new();
    };
    let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
    let _ = child.wait();
    listed.unwrap_or_default()
}

/// The pid and the process group that each line of `listed` gives.
fn processes(listed: &str) -> impl Iterator<Item = (Pid, Pid)> {
    listed.lines().filter_map(|line| {
        let mut fields = line.split_whitespace();
        let pid = Pid::from_raw(fields.next()?.parse::<u32>().ok()?.try_into().ok()?)?;
        let group = Pid::from_raw(fields.next()?.parse::<u32>().ok()?.try_into().ok()?)?;
        (!fields.next()?.starts_with('Z')).then_some((pid, group))
    })
}

/// Reads what the shell prints until the answer is complete.
fn read(mut printed: impl Read, marker: &[u8]) -> Option<String> {
    let mut text = Vec::new();
    let mut chunk = [0; 4096];
    while text.len() <= PRINTED {
        match printed.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => text.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
        if let Some(path) = parse(&text, marker) {
            return String::from_utf8(path.to_vec()).ok();
        }
    }
    None
}

/// What `printed` has between its first two `marker`s.
fn parse<'a>(printed: &'a [u8], marker: &[u8]) -> Option<&'a [u8]> {
    let find = |text: &[u8]| {
        text.windows(marker.len())
            .position(|window| window == marker)
    };
    let start = find(printed)? + marker.len();
    let end = start + find(&printed[start..])?;
    Some(&printed[start..end])
}

/// Whether `path` can replace a `PATH`: within the limit, and absolute in
/// every entry. An empty value is one empty entry.
fn valid(path: &str) -> bool {
    path.len() <= LIMIT
        // no environment holds a NUL: starting a child with one would fail.
        && !path.contains('\0')
        && path.split(':').all(|entry| Path::new(entry).is_absolute())
}

/// The entries of `login` in their order, then those of `current` that
/// `login` lacks. An empty entry, which means the working directory, is
/// left out.
fn merge(login: &str, current: &str) -> String {
    let mut seen = HashSet::new();
    let entries: Vec<&str> = login
        .split(':')
        .chain(current.split(':'))
        .filter(|entry| !entry.is_empty() && seen.insert(*entry))
        .collect();
    entries.join(":")
}

#[cfg(test)]
mod tests {
    use super::*;
    mod cleanup;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::time::Instant;

    /// What a login shell does with the command it is given, once its
    /// `PATH` is `login`.
    fn answer(login: &str) -> String {
        format!("(PATH='{login}'; eval \"$4\")\n")
    }

    /// An executable `sh` script, `name`, in `dir`. `cp` writes it: a file
    /// this process had open for writing may still be open in a child that
    /// another test forked, and the system refuses to run such a file.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let text = dir.join(format!("{name}.text"));
        let script = dir.join(name);
        fs::write(&text, format!("#!/bin/sh\n{body}")).unwrap();
        assert!(
            Command::new("cp")
                .args([&text, &script])
                .status()
                .unwrap()
                .success()
        );
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    fn shell(dir: &Path, body: &str) -> PathBuf {
        script(dir, "shell", body)
    }

    fn capture(shell: &Path, ps: &Path, time: Time) -> Option<String> {
        with_answer(shell, ps, time, str::to_owned)
    }

    /// The ps of this system.
    fn ps() -> &'static Path {
        Path::new(PS)
    }

    /// More time than a fake needs on any machine. A test that passes
    /// does not wait for it to run out.
    const AMPLE: Time = Time {
        answer: Duration::from_secs(60),
        listing: Duration::from_secs(60),
    };

    /// What `capture` answers in a process that leads a session of its own,
    /// as the refresh does: `session_leader`, run by this test binary.
    fn in_session(shell: &Path, ps: &Path, time: Time) -> Option<String> {
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "login_path::tests::session_leader"])
            .args(["--ignored", "--nocapture"])
            .env("EV_LOGIN_PATH_TEST_SHELL", shell)
            .env("EV_LOGIN_PATH_TEST_PS", ps)
            .env(
                "EV_LOGIN_PATH_TEST_ANSWER",
                time.answer.as_millis().to_string(),
            )
            .env(
                "EV_LOGIN_PATH_TEST_LISTING",
                time.listing.as_millis().to_string(),
            )
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let output = String::from_utf8(output.stdout).unwrap();
        let answer = output.lines().find_map(|line| line.strip_prefix("answer="));
        Some(answer.unwrap().to_owned()).filter(|path| !path.is_empty())
    }

    #[test]
    #[ignore = "child process fixture invoked by in_session"]
    fn session_leader() {
        if let Some(root) = std::env::var_os("EV_LOGIN_PATH_TEST_REFRESH") {
            let root = Path::new(&root);
            rustix::process::setsid().unwrap();
            rewrite(
                &root.join("shell"),
                &root.join("ps"),
                &root.join(CACHE),
                AMPLE,
                Some(&mut io::stderr().lock()),
            )
            .unwrap();
            return;
        }
        let Some(shell) = std::env::var_os("EV_LOGIN_PATH_TEST_SHELL") else {
            return;
        };
        let time =
            |name: &str| Duration::from_millis(std::env::var(name).unwrap().parse().unwrap());
        let time = Time {
            answer: time("EV_LOGIN_PATH_TEST_ANSWER"),
            listing: time("EV_LOGIN_PATH_TEST_LISTING"),
        };
        let ps = std::env::var_os("EV_LOGIN_PATH_TEST_PS").unwrap();
        rustix::process::setsid().unwrap();
        let path = capture(Path::new(&shell), Path::new(&ps), time);
        println!("answer={}", path.unwrap_or_default());
    }

    fn fifo(path: &Path) {
        assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
    }

    /// A pipe in `dir` for a fake to hold open.
    struct Held {
        pipe: PathBuf,
        read: File,
    }

    fn held(dir: &Path) -> Held {
        let pipe = dir.join("held");
        fifo(&pipe);
        // opened without waiting for a fake to open its end: one that never
        // gets to start opens nothing.
        let read = File::options()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&pipe)
            .unwrap();
        Held { pipe, read }
    }

    impl Held {
        /// What was written to the pipe, once no process holds it any
        /// more; nothing when none ever did.
        fn gone(self) -> String {
            // from here on a read waits for the last holder to go.
            rustix::fs::fcntl_setfl(&self.read, rustix::fs::OFlags::empty()).unwrap();
            let (sender, receiver) = mpsc::channel();
            let mut read = self.read;
            std::thread::spawn(move || {
                let mut written = String::new();
                read.read_to_string(&mut written).unwrap();
                sender.send(written)
            });
            // killed processes go at once; the bound only ends a test that
            // would hang on one that was missed.
            receiver
                .recv_timeout(Duration::from_secs(60))
                .expect("a process still holds the pipe")
        }
    }

    /// Runs `hang` with a time for a fake to outlast, and again with twice
    /// the time for as long as the fake had not started within it, as on a
    /// busy machine. `hang` gives what the fake wrote before it was gone.
    fn outlasted(hang: impl Fn(Duration) -> String) {
        let mut time = Duration::from_millis(500);
        loop {
            match hang(time).as_str() {
                "started\n" => return,
                "" => time *= 2,
                written => panic!("the fake wrote {written:?}"),
            }
        }
    }

    #[test]
    fn the_answer_is_what_the_markers_enclose() {
        assert_eq!(parse(b"motd\n<>/a:/b<>bye\n", b"<>"), Some(&b"/a:/b"[..]));
        assert_eq!(parse(b"<><>", b"<>"), Some(&b""[..]));
        // an answer still on its way is no answer.
        assert_eq!(parse(b"motd\n<>/a:/b", b"<>"), None);
        assert_eq!(parse(b"motd\n", b"<>"), None);
        assert_eq!(parse(b"", b"<>"), None);
    }

    #[test]
    fn each_line_of_the_listing_is_a_process_and_its_group() {
        let listed = "1 1 Ss\n 10 10 R\n 4012 10 S+\nnot a line\n30\n0 0 S\n-5 7 S\n42 42 Z\n";
        let pid = |raw| Pid::from_raw(raw).unwrap();
        assert_eq!(
            processes(listed).collect::<Vec<_>>(),
            [(pid(1), pid(1)), (pid(10), pid(10)), (pid(4012), pid(10))]
        );
    }

    #[test]
    fn only_absolute_entries_within_the_limit_are_valid() {
        assert!(valid("/usr/bin"));
        assert!(valid("/opt/a b/bin:/usr/bin"));
        let longest = format!("/{}", "a".repeat(LIMIT - 1));
        assert!(valid(&longest));
        assert!(!valid(&format!("{longest}a")));
        for path in [
            "",
            "bin",
            "/usr/bin:bin",
            "/usr/bin:./bin",
            "/usr/bin:",
            ":/usr/bin",
            "/usr/bin::/bin",
            "/usr/\0bin",
        ] {
            assert!(!valid(path), "{path:?}");
        }
    }

    #[test]
    fn login_entries_come_first_and_none_repeats() {
        assert_eq!(
            merge("/go/bin:/usr/bin:/go/bin", "/usr/bin:/bin:/opt/bin:/bin"),
            "/go/bin:/usr/bin:/bin:/opt/bin"
        );
        assert_eq!(merge("/go/bin", ""), "/go/bin");
        assert_eq!(merge("/go/bin", ":/bin::rel:"), "/go/bin:/bin:rel");
    }

    #[test]
    fn only_an_absolute_known_shell_is_asked() {
        for shell in ["/bin/zsh", "/opt/homebrew/bin/fish", "/usr/bin/bash"] {
            assert_eq!(known(OsStr::new(shell)), Some(Path::new(shell)));
        }
        for shell in ["", "zsh", "bin/zsh", "/bin/nu", "/bin/zsh -l", "/bin/"] {
            assert_eq!(known(OsStr::new(shell)), None, "{shell:?}");
        }
    }

    #[test]
    fn a_profile_that_prints_does_not_change_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        // a login, interactive shell with nothing to read.
        let body = format!(
            "[ \"$1 $2 $3\" = '-l -i -c' ] || exit 1\nread line && exit 1\necho 'welcome, PATH=/not/this'\n{}",
            answer("/go/bin:/usr/bin")
        );
        let shell = shell(dir.path(), &body);
        assert_eq!(
            capture(&shell, ps(), AMPLE).as_deref(),
            Some("/go/bin:/usr/bin")
        );
    }

    #[test]
    fn a_shell_that_hangs_dies_with_its_group_when_its_time_is_up() {
        outlasted(|answer| {
            let dir = tempfile::tempdir().unwrap();
            let held = held(dir.path());
            // the shell and the job it starts both hold the pipe.
            let body = format!(
                "exec 3>'{}'\necho started >&3\nsleep 1000 &\nsleep 1000\n",
                held.pipe.display()
            );
            let shell = shell(dir.path(), &body);
            let started = Instant::now();
            assert_eq!(in_session(&shell, ps(), Time { answer, ..AMPLE }), None);
            assert!(started.elapsed() >= answer);
            held.gone()
        });
    }

    #[test]
    fn a_shell_that_stays_after_its_answer_does_not_hold_the_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let held = held(dir.path());
        let body = format!(
            "exec 3>'{}'\n{}sleep 1000 &\nsleep 1000\n",
            held.pipe.display(),
            answer("/go/bin")
        );
        let shell = shell(dir.path(), &body);
        let started = Instant::now();
        assert_eq!(in_session(&shell, ps(), AMPLE).as_deref(), Some("/go/bin"));
        assert!(started.elapsed() < AMPLE.answer);
        assert_eq!(held.gone(), "");
    }

    #[test]
    fn a_job_in_a_group_of_its_own_dies_with_the_shell() {
        // job control, which bash takes from set -m, gives each background
        // job a process group.
        let job = |rest: &str, time: Time, path: Option<&str>| {
            let dir = tempfile::tempdir().unwrap();
            let held = held(dir.path());
            // the job keeps the pipe of this test, not the one the shell
            // answers on.
            let body = format!(
                "exec 3>'{}'\necho started >&3\nexec bash -c 'set -m; sleep 300 >/dev/null & {rest}' bash \"$4\"\n",
                held.pipe.display()
            );
            let shell = shell(dir.path(), &body);
            assert_eq!(in_session(&shell, ps(), time).as_deref(), path, "{rest}");
            held.gone()
        };
        // the first shell hangs, the second answers, and the third exits
        // before it is asked anything.
        outlasted(|answer| job("wait", Time { answer, ..AMPLE }, None));
        let answered = job("PATH=/go/bin; eval \"$1\"", AMPLE, Some("/go/bin"));
        assert_eq!(answered, "started\n");
        assert_eq!(job("exit 1", AMPLE, None), "started\n");
    }

    #[test]
    fn a_listing_that_stalls_is_cut_off_and_the_answer_kept() {
        outlasted(|listing| {
            let dir = tempfile::tempdir().unwrap();
            let held = held(dir.path());
            let stalled = format!(
                "exec 3>'{}'\necho started >&3\nsleep 1000\n",
                held.pipe.display()
            );
            let stalled = script(dir.path(), "ps", &stalled);
            let shell = shell(dir.path(), &answer("/go/bin"));
            let time = Time { listing, ..AMPLE };
            assert_eq!(
                in_session(&shell, &stalled, time).as_deref(),
                Some("/go/bin")
            );
            held.gone()
        });
    }

    #[test]
    fn the_listing_of_this_system_names_this_process() {
        let own = (rustix::process::getpid(), rustix::process::getpgrp());
        assert!(processes(&listed(ps(), AMPLE.listing)).any(|process| process == own));
    }

    #[test]
    fn only_a_valid_cached_answer_is_used() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("login-path");
        assert_eq!(cached(&cache), None);
        fs::write(&cache, "/cached/bin:/usr/bin").unwrap();
        assert_eq!(cached(&cache).as_deref(), Some("/cached/bin:/usr/bin"));
        // a cache that holds no valid answer is as good as none.
        let oversized = format!("/{}", "a".repeat(LIMIT));
        for damaged in ["", "cached/bin", &oversized] {
            fs::write(&cache, damaged).unwrap();
            assert_eq!(cached(&cache), None);
        }
    }

    /// A refresh that runs `script` with sh and holds the output it is
    /// given until sh ends, which the receiver then tells.
    fn refresh(script: String) -> (impl FnOnce(Stdio), mpsc::Receiver<()>) {
        let (sender, ended) = mpsc::channel();
        let start = move |stdout: Stdio| {
            let mut sh = Command::new("sh")
                .args(["-c", &script])
                .stdin(Stdio::null())
                .stdout(stdout)
                .spawn()
                .unwrap();
            std::thread::spawn(move || {
                let _ = sh.wait();
                let _ = sender.send(());
            });
        };
        (start, ended)
    }

    #[test]
    fn a_launch_with_nothing_cached_takes_what_its_refresh_caches() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("login-path");
        let (start, _ended) = refresh(format!("printf /go/bin >'{}'", cache.display()));
        // far longer than the refresh takes: the launch goes on when it ends.
        let wait = Duration::from_secs(60);
        assert_eq!(resolve(&cache, wait, start).as_deref(), Some("/go/bin"));
    }

    #[test]
    fn a_launch_goes_on_without_a_refresh_that_takes_longer() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("login-path");
        let gate = dir.path().join("gate");
        fifo(&gate);
        // the refresh stays at the gate until the launch went on without it.
        let (start, ended) = refresh(format!(
            "cat '{}' >/dev/null; printf /go/bin >'{}'",
            gate.display(),
            cache.display()
        ));
        let wait = Duration::from_millis(200);
        let started = Instant::now();
        assert_eq!(resolve(&cache, wait, start), None);
        assert!(started.elapsed() >= wait);
        // let through, it carries on for the next launch.
        drop(File::options().write(true).open(&gate).unwrap());
        ended.recv_timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(cached(&cache).as_deref(), Some("/go/bin"));
    }

    #[test]
    fn a_launch_with_a_cached_answer_still_starts_its_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("login-path");
        fs::write(&cache, "/cached/bin").unwrap();
        let started = std::cell::Cell::new(false);
        let wait = Duration::from_secs(60);
        assert_eq!(
            resolve(&cache, wait, |_| started.set(true)).as_deref(),
            Some("/cached/bin")
        );
        assert!(started.get());
    }

    #[test]
    fn the_refresh_replaces_the_cache_with_the_new_answer() {
        let dir = tempfile::tempdir().unwrap();
        // the state directory of a first launch may not exist yet.
        let state = dir.path().join("state");
        let cache = state.join("login-path");
        rewrite(
            &shell(dir.path(), &answer("/go/bin")),
            ps(),
            &cache,
            AMPLE,
            None,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&cache).unwrap(), "/go/bin");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&state), mode(&cache)), (0o700, 0o600));
        rewrite(
            &shell(dir.path(), &answer("/opt/bin")),
            ps(),
            &cache,
            AMPLE,
            None,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&cache).unwrap(), "/opt/bin");
        // no usable answer keeps the last one.
        rewrite(
            &shell(dir.path(), &answer("bin")),
            ps(),
            &cache,
            AMPLE,
            None,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&cache).unwrap(), "/opt/bin");
        // nothing but the cache is left behind.
        assert_eq!(fs::read_dir(&state).unwrap().count(), 1);
    }

    #[test]
    fn a_launch_never_reads_a_cache_in_the_middle_of_its_refresh() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("login-path");
        // long answers, of which a part would still be a valid PATH.
        let answers = ["a", "b"].map(|name| format!("/{}", name.repeat(LIMIT - 1)));
        let shells = [0, 1].map(|index| {
            let dir = dir.path().join(index.to_string());
            fs::create_dir(&dir).unwrap();
            shell(&dir, &answer(&answers[index]))
        });
        rewrite(&shells[0], ps(), &cache, AMPLE, None).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let read = cached(&cache);
                    assert!(read.as_ref().is_some_and(|read| answers.contains(read)));
                }
            });
            for round in 1..40 {
                rewrite(&shells[round % 2], ps(), &cache, AMPLE, None).unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }

    #[test]
    fn an_answer_that_is_not_valid_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let oversized = format!("/{}", "a".repeat(LIMIT));
        for login in ["", "/usr/bin:bin", &oversized] {
            let shell = shell(dir.path(), &answer(login));
            assert_eq!(capture(&shell, ps(), AMPLE), None);
        }
        // no answer at all, and no shell at all.
        let shell = shell(dir.path(), "echo welcome\n");
        assert_eq!(capture(&shell, ps(), AMPLE), None);
        let missing = dir.path().join("missing");
        assert_eq!(capture(&missing, ps(), AMPLE), None);
    }
}

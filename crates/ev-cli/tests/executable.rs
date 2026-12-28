use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, ChildStderr, Command, ExitStatus, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use ev_client::{Client, Close, Endpoint};
use rustix::process::{Pid, Signal};
use serde_json::{Value, json};

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ev"));
    command
        .current_dir(root)
        .env("HOME", root)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("EV_STATE", root.join("state"))
        .env("EV_HOME", root.join("home"))
        .env("CODEX_HOME", root.join("codex"));
    command
}

#[track_caller]
fn checked(output: Output) -> Output {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn bounded(mut command: Command) -> Output {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!(
                "command timed out: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().unwrap()
}

/// `ev ARGS` with no stdin, which must end in time.
fn run(root: &Path, args: &[&str]) -> Output {
    let mut ev = command(root);
    ev.stdin(Stdio::null()).args(args);
    bounded(ev)
}

fn private_json(path: &Path, value: &Value) {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    serde_json::to_writer(&mut file, value).unwrap();
}

/// A state under `root` whose server stays off the tailnet.
fn local_home(root: &Path) {
    fs::create_dir(root.join("home")).unwrap();
    fs::create_dir(root.join("codex")).unwrap();
    private_json(
        &root.join("home/settings.json"),
        &json!({"tailscale":false}),
    );
}

struct ServerGuard(Client);
fn guard(root: &Path) -> ServerGuard {
    ServerGuard(Client::new(
        Endpoint::Socket(root.join("state/ev.sock")),
        "test-inspector",
    ))
}
impl Drop for ServerGuard {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Endpoint::Socket(socket) = self.0.endpoint()
            && let Some(state) = socket.parent()
            && let Ok(log) = fs::read_to_string(state.join("server.log"))
        {
            eprintln!("private server diagnostic: {log}");
        }
        let _ = self.0.shutdown();
    }
}

#[test]
fn offline_help_version_and_invalid_host_flags_do_not_start_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let output = checked(command(dir.path()).arg("--version").output().unwrap());
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("ev "));
    checked(command(dir.path()).arg("help").output().unwrap());
    let dictate = checked(
        command(dir.path())
            .args(["dictate", "--help"])
            .output()
            .unwrap(),
    );
    let usage = String::from_utf8_lossy(&dictate.stdout);
    assert!(usage.contains("ev dictate [--stdio] [--input FILE.wav]"));
    for detail in ["24 kHz", "finish", "cancel", "EOF", "error", "exit 0"] {
        assert!(usage.contains(detail), "{detail:?} missing from {usage}");
    }
    let invalid = command(dir.path())
        .args(["stop", "--remote", "wrong"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    let forced = command(dir.path())
        .args(["stop", "--force"])
        .output()
        .unwrap();
    assert_eq!(forced.status.code(), Some(2));
    assert!(!dir.path().join("state").exists());
}

#[test]
fn passive_resume_recognizes_help_and_refuses_settings_before_setup() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| command(dir.path()).env_clear().args(args).output().unwrap();
    let help = checked(run(&["resume", "--observe", "--help"]));
    assert!(String::from_utf8_lossy(&help.stdout).contains("--observe"));
    for setting in ["--model", "--provider", "--effort"] {
        let output = run(&["resume", "--observe", setting, "value"]);
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("--observe cannot change"));
    }
    let ordinary = run(&["resume", "--observe=false", "--model", "value"]);
    assert_eq!(
        ordinary.stderr,
        b"ev: HOME is required to locate ev files\n"
    );
    assert!(!dir.path().join("state").exists());
}

#[test]
fn usage_errors_point_at_the_matching_offline_help_once() {
    let dir = tempfile::tempdir().unwrap();
    for (args, topic) in [
        (&["schedules", "list", "extra"][..], Some("schedules")),
        (&["top", "--interval", "later"], Some("top")),
        (&["decide", "--help"], Some("decide")),
        (&["sessoins"], None),
    ] {
        let error = command(dir.path()).args(args).output().unwrap();
        assert_eq!(error.status.code(), Some(2), "{args:?}");
        let text = String::from_utf8(error.stderr).unwrap();
        assert_eq!(text.matches("ev --help").count(), 1, "{text}");
        let mut hint = vec!["--help"];
        hint.extend(topic);
        assert!(
            text.ends_with(&format!("run ev {} for usage\n", hint.join(" "))),
            "{text}"
        );
        let help = checked(command(dir.path()).args(hint).output().unwrap());
        if let Some(name) = topic {
            assert!(
                String::from_utf8(help.stdout)
                    .unwrap()
                    .contains(&format!("  ev {name} "))
            );
        }
    }
    assert!(!dir.path().join("state").exists());
}

#[test]
fn command_help_shows_only_the_requested_topic_offline() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| checked(command(dir.path()).args(args).output().unwrap()).stdout;
    let help = run(&["help", "show"]);
    assert_eq!(run(&["show", "--help"]), help);
    assert_eq!(run(&["show", "last", "-h"]), help);
    let text = String::from_utf8(help).unwrap();
    assert!(text.contains("ev show [--remote"), "{text}");
    assert!(
        text.contains("ev show --transcript --last 3 --json last"),
        "{text}"
    );
    assert!(
        !text.contains("ev vm") && !text.contains("Session flags:"),
        "{text}"
    );
    // what the full reference says of a command is in its own help too
    let schedules = String::from_utf8(run(&["help", "schedules"])).unwrap();
    for note in [
        "RFC 3339",
        "must be reconciled",
        "at least 60 seconds",
        "366 days",
        "tickers only",
        "interval.revision",
        "ev schedules list --kind timer",
    ] {
        assert!(schedules.contains(note), "{note}: {schedules}");
    }
    let close = String::from_utf8(run(&["help", "close"])).unwrap();
    for note in ["--cwd", "history", "--input", "uncommitted"] {
        assert!(close.contains(note), "{note}: {close}");
    }
    let volumes = String::from_utf8(run(&["volumes", "--help"])).unwrap();
    assert!(volumes.contains("ev close"), "{volumes}");
    assert!(volumes.contains("tar"), "{volumes}");
    let view = String::from_utf8(run(&["help", "view"])).unwrap();
    for note in [
        "ev view sessions",
        "ev view dump",
        "--live",
        "ev view showcase",
    ] {
        assert!(view.contains(note), "{note}: {view}");
    }
    assert!(!dir.path().join("state").exists());
}

#[test]
fn a_standalone_help_flag_needs_no_home_directory() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| command(dir.path()).env_clear().args(args).output().unwrap();
    for topic in [
        "ask",
        "assistants",
        "show",
        "sessions",
        "stop",
        "serve",
        "remote",
    ] {
        let expected = checked(run(&["help", topic])).stdout;
        for flag in ["-h", "--help", "-help"] {
            assert_eq!(
                checked(run(&[topic, flag])).stdout,
                expected,
                "{topic} {flag}"
            );
        }
    }
    assert_eq!(
        checked(run(&["-help"])).stdout,
        checked(run(&["-h"])).stdout
    );
    let decision = run(&["decide", "--help"]);
    assert_eq!(decision.status.code(), Some(2));
    assert_eq!(decision.stdout, b"");
    // prompt text or an option value can itself look like a help flag.
    for args in [
        &["ask", "--", "--help"][..],
        &["ask", "--model", "-h"],
        &["ask", "explain", "--help"],
        &["stop", "--bogus", "-h"],
    ] {
        let result = run(args);
        assert!(!result.status.success(), "{args:?}");
        assert!(result.stdout.is_empty(), "{args:?}");
    }
    assert!(!dir.path().join("state").exists());
}

#[test]
fn option_help_uses_the_command_parser_without_a_home_directory() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| command(dir.path()).env_clear().args(args).output().unwrap();
    for (topic, args) in [
        ("show", &["show", "--transcript", "--help"][..]),
        ("sessions", &["sessions", "--top-level", "-help"]),
        ("ask", &["ask", "--json", "-h"]),
        ("sessions", &["sessions", "delete", "--yes", "-h"]),
        ("lisp", &["lisp", "run", "--help"]),
        ("lisp", &["lisp", "tools", "-h"]),
        ("lisp", &["lisp", "check", "-f", "-", "-h"]),
        ("lisp", &["lisp", "debug", "-ex", "step", "-help"]),
        ("view", &["view", "./missing", "-h"]),
    ] {
        let expected = checked(run(&["help", topic]));
        let actual = checked(run(args));
        assert_eq!(actual.stdout, expected.stdout, "{args:?}");
        assert_eq!(actual.stderr, b"");
        let configured = checked(command(dir.path()).args(args).output().unwrap());
        assert_eq!(configured.stdout, expected.stdout, "{args:?}");
        assert_eq!(configured.stderr, b"");
    }
    let mut ask = command(dir.path());
    ask.env_clear()
        .args(["ask", "--stdin", "--help"])
        .stdin(Stdio::piped());
    // bounded keeps the writer open until the process exits.
    let actual = checked(bounded(ask));
    assert_eq!(actual.stdout, checked(run(&["help", "ask"])).stdout);
    assert_eq!(actual.stderr, b"");

    let decision = run(&["decide", "--model", "small", "--help"]);
    assert_eq!(decision.status.code(), Some(2));
    assert_eq!(decision.stdout, b"");
    assert!(String::from_utf8_lossy(&decision.stderr).contains("decide answers a question"));

    // a help flag in the file slot is still a file name.
    let file = run(&["lisp", "check", "-f", "--help"]);
    assert!(!file.status.success());
    assert!(String::from_utf8_lossy(&file.stderr).contains("--help"));

    // These invocations reach path discovery: the help spelling was an
    // option value or a literal session reference, or no help was requested.
    for args in [
        &["show", "--remote", "--help"][..],
        &["show", "--", "--help"],
        &["view", "./missing"],
    ] {
        let actual = run(args);
        assert_eq!(actual.status.code(), Some(1), "{args:?}");
        assert_eq!(actual.stdout, b"", "{args:?}");
        assert_eq!(actual.stderr, b"ev: HOME is required to locate ev files\n");
    }
    assert!(!dir.path().join("state").exists());
}

#[test]
fn root_help_fits_one_screen_and_links_to_the_complete_offline_reference() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        String::from_utf8(checked(command(dir.path()).args(args).output().unwrap()).stdout).unwrap()
    };
    let overview = run(&["--help"]);
    assert_eq!(overview, run(&["help"]));
    assert_eq!(overview, run(&["-h"]));
    let physical_rows: usize = overview
        .lines()
        .map(|line| line.len().div_ceil(80).max(1))
        .sum();
    assert!(
        physical_rows <= 23,
        "root help occupies {physical_rows} rows at 80 columns"
    );
    assert!(overview.contains("ev resume last"));
    assert!(overview.contains("ev help flags"));
    assert!(overview.contains("ev help --all"));
    let reference = run(&["help", "--all"]);
    assert_eq!(reference, include_str!("../src/usage.txt"));
    let flags = run(&["help", "flags"]);
    assert_eq!(
        flags,
        &reference[reference.find("Session flags:").unwrap()..]
    );
    assert!(flags.contains("--input NAME="));
    assert!(!flags.contains("--permissions"));
    assert!(!flags.contains("ev serve"));
    let groups = overview
        .split_once("\nCommands:\n")
        .unwrap()
        .1
        .split_once("\n\n")
        .unwrap()
        .0;
    let mut indexed: Vec<_> = groups
        .lines()
        .flat_map(|row| row.split_whitespace().skip(1))
        .collect();
    indexed.sort_unstable();
    let mut public: Vec<_> = reference
        .lines()
        .filter_map(|row| row.strip_prefix("  ev ")?.split_whitespace().next())
        .filter(|name| !name.starts_with('['))
        // help has a footer of its own in the full reference.
        .chain(["help"])
        .collect();
    public.sort_unstable();
    public.dedup();
    assert_eq!(indexed, public);
    assert!(!dir.path().join("state").exists());
}

#[test]
fn closed_stdout_ends_output_quietly() {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["help"][..],
        &["version"],
        &["stop", "--help"],
        &["help", "show"],
        &["help", "flags"],
        &["help", "--all"],
    ] {
        // a reader that is gone before ev writes makes every write fail.
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = command(dir.path())
            .args(args)
            .stdout(writer)
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stderr.is_empty(), "{args:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn vm_status_survives_a_stdout_that_cannot_take_it() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    // private, as a VM's state must be.
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let asset = json!({"path":"/none","sha256":""});
    private_json(
        &dir.path().join("state.json"),
        &json!({"generation":1,"phase":"exited","boot_id":"b","pid":null,"start_ticks":null,
            "exit_code":0,"config":{"firecracker":asset,"kernel":asset,"rootfs":asset,
            "cpus":1,"memory_mib":128,"boot_args":""}}),
    );
    let status = |stdout: Stdio| {
        command(dir.path())
            .args(["vm", "status", "--state"])
            .arg(dir.path())
            .stdout(stdout)
            .output()
            .unwrap()
    };
    let full = OpenOptions::new().write(true).open("/dev/full").unwrap();
    let output = status(full.into());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.starts_with("ev: No space left"), "{stderr}");
    // a reader that left is no failure, as for every other command.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = status(writer.into());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stderr}");
}

#[test]
fn an_export_cut_short_by_its_reader_fails() {
    use std::os::unix::net::UnixListener;
    let dir = tempfile::tempdir().unwrap();
    let version = checked(command(dir.path()).arg("version").output().unwrap());
    let build = String::from_utf8(version.stdout).unwrap();
    let build = build.trim().strip_prefix("ev ").unwrap().to_owned();
    fs::create_dir(dir.path().join("state")).unwrap();
    let listener = UnixListener::bind(dir.path().join("state/ev.sock")).unwrap();
    let fixture = std::thread::spawn(move || {
        for expected in ["GET /v1/info ", "GET /v1/volumes/h/archive "] {
            let (socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket);
            let mut head = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                head.push_str(&line);
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            assert!(head.starts_with(expected), "{head}");
            let body = if expected.contains("info") {
                json!({"api":ev_protocol::API,"build":build})
                    .to_string()
                    .into_bytes()
            } else {
                vec![0; 4 << 20]
            };
            let socket = reader.get_mut();
            let _ = write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            // ev stops reading once its own stdout is gone.
            let _ = socket.write_all(&body);
        }
    });
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = command(dir.path())
        .args(["volumes", "export", "h"])
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    fixture.join().unwrap();
    // a truncated archive must not look like a finished one.
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn missing_terminal_is_a_plain_error() {
    let dir = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (&["resume", "x"][..], "ev: resume needs a terminal\n"),
        (
            &[],
            "ev: the interactive client needs a terminal on stdin and stdout and a TERM other than dumb; pass a prompt, or use ev ask in scripts\n",
        ),
    ] {
        let output = command(dir.path())
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&output.stderr), expected);
    }
    assert!(!dir.path().join("state").exists());
}

#[test]
fn retired_launch_options_do_not_start_a_server_or_send_a_prompt() {
    let dir = tempfile::tempdir().unwrap();
    for (args, expected) in [
        (&["vm", "--help"][..], "ev vm is no longer supported"),
        (&["pod", "abc"], "ev pod is no longer supported"),
        (&["worker", "serve"], "ev worker is no longer supported"),
        (&["help", "pod", "abc"], "ev pod is no longer supported"),
        (
            &["--remote", "local", "pod", "--", "abc"],
            "ev pod is no longer supported",
        ),
        (
            &["compute", "--refresh"],
            "ev compute is no longer supported",
        ),
        (
            &["--remote", "other", "pod", "abc"],
            "ev pod is no longer supported",
        ),
        (&["ask", "--pod", "pool", "check"], "unknown option --pod"),
        (&["ask", "--on=pool", "check"], "unknown option --on=pool"),
        (
            &["ask", "--image=guest", "check"],
            "unknown option --image=guest",
        ),
        (
            &["ask", "--remote", "vm:/absent", "check this"],
            "vm: remotes are no longer supported",
        ),
    ] {
        let output = command(dir.path()).args(args).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    assert!(!dir.path().join("state").exists());
    assert!(!dir.path().join("home").exists());
}

#[test]
fn a_saved_vm_default_does_not_start_a_local_server() {
    for remotes in [
        json!({}),
        json!({"vm:/old":{"url":"http://127.0.0.1:1","token":"fixture"}}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        fs::create_dir(&state).unwrap();
        private_json(
            &state.join("remotes.json"),
            &json!({"default":"vm:/old","remotes":remotes}),
        );
        let output = run(dir.path(), &["ask", "--remote", "default", "check"]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(
            stderr.contains("vm: remotes are no longer supported"),
            "{stderr}"
        );
        assert!(!state.join("ev.sock").exists());
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one table of mistakes
fn argument_mistakes_are_usage_errors_before_any_server() {
    let dir = tempfile::tempdir().unwrap();
    // a file where the state directory belongs keeps a regression from
    // leaving a server behind; it would fail to start rather than run.
    fs::write(dir.path().join("state"), "").unwrap();
    for (args, expected) in [
        (&["close"][..], "close requires one session ID"),
        (
            &["close", "x", "--keep-workspace"],
            "unknown option --keep-workspace",
        ),
        (
            &["close", "x", "--discard-workspace"],
            "unknown option --discard-workspace",
        ),
        // an unset "$ID" must not reach the newest session.
        (&["close", ""], "session ID is empty"),
        (
            &["assistant"],
            "without a terminal the assistant needs a prompt",
        ),
        // it would work somewhere else than asked.
        (
            &["assistant", "--cwd", "/tmp", "hi"],
            "the session keeps its own directory; ev assistant takes no --cwd",
        ),
        (
            &["resume", "--cwd", "/tmp", "x"],
            "the session keeps its own directory; ev resume takes no --cwd",
        ),
        // a typo or unknown command must not start a paid turn.
        (&["projects", "list"], "unknown command"),
        (&["--model", "--", "projects", "list"], "unknown command"),
        (&["projects", "list", "--"], "unknown command"),
        (&["ls", "--"], "did you mean ev sessions?"),
        (&["sessoins"], "did you mean ev sessions?"),
        (&["ls"], "did you mean ev sessions?"),
        (&["models"], "did you mean ev help flags?"),
        (&["archive", "assistant"], "did you mean ev close?"),
        (&["logs", "last"], "did you mean ev show?"),
        (&["--model", "m", "session"], "did you mean ev sessions?"),
        (&["clsoe", "abc123"], "did you mean ev close?"),
        (&["resmue", "last"], "did you mean ev resume?"),
        (&["shwo", "abc123"], "did you mean ev show?"),
        // run reads the command from the first argument only.
        (&["--cwd", "/tmp", "sessions"], "flags go after the command"),
        (
            &["--remote", "r", "close", "abc123"],
            "flags go after the command",
        ),
        // the server cannot change them, so a flag would be silently ignored.
        (&["ask", "--id", "", "hi"], "session ID is empty"),
        // an unset "$HOST" must not run the turn on this machine.
        (&["ask", "--remote", "", "hi"], "--remote is empty"),
        (&["ask", "--remote=", "hi"], "--remote is empty"),
        (&["ask", "--cwd", "", "hi"], "--cwd is empty"),
        (&["sessions", "--remote", ""], "--remote is empty"),
        (&["mcp", "list", "--cwd", ""], "--cwd is empty"),
        (
            &["ask", "--id", "x", "--cwd", "/tmp", "hi"],
            "it excludes --cwd",
        ),
        (&["decide", "--id", "x", "q"], "--id retries a session"),
        (&["--id", "x", "hi"], "--id retries a session"),
        (&["sessions", "--cwd", "/tmp"], "unknown option --cwd"),
        (&["sessions", "--model", "m"], "unknown option --model"),
        (
            &["sessions", "--input", "a=dir:/tmp"],
            "unknown option --input",
        ),
        (
            &["close", "x", "--effort", "high"],
            "unknown option --effort",
        ),
        (&["close", "x", "--pod", "p"], "unknown option --pod"),
        (&["mcp"], "add NAME FILE"),
        (&["mcp", "add", "x"], "add NAME FILE"),
        (&["mcp", "trust", "nope"], "approve|reject NAME FINGERPRINT"),
        (&["volumes", "bogus"], "volumes accepts no arguments"),
        (&["dictate", "--bogus"], "unknown option --bogus"),
        (&["dictate", "extra"], "unexpected positional arguments"),
        (
            &["volumes", "bogus", "--remote", "nope"],
            "volumes accepts no arguments",
        ),
        (&["show"], "show requires one session ID or unique prefix"),
        (&["show", ""], "session ID is empty"),
        // a prompt that begins with the word must not pass for an ID.
        (
            &["show", "me", "the", "code"],
            "ev -- show me the code sends it as a prompt",
        ),
        (
            &["show", "x", "--answer", "--transcript"],
            "--answer and --transcript are two views; give one",
        ),
        (&["show", "x", "--cwd", "/tmp"], "unknown option --cwd"),
    ] {
        let output = command(dir.path()).args(args).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
        // a screenful of usage would scroll the message off the terminal.
        assert_eq!(stderr.lines().count(), 2, "{args:?}: {stderr}");
        assert!(stderr.starts_with("ev: "), "{args:?}: {stderr}");
        assert!(stderr.contains("ev --help"), "{args:?}: {stderr}");
    }
}

#[test]
fn mcp_remote_local_works_in_the_callers_directory() {
    let dir = tempfile::tempdir().unwrap();
    local_home(dir.path());
    let _guard = guard(dir.path());
    // the server starts here, and the caller works elsewhere.
    checked(command(dir.path()).arg("sessions").output().unwrap());
    let work = dir.path().join("work");
    fs::create_dir(&work).unwrap();
    let server = json!({"transport":"stdio","command":"/bin/cat"});
    fs::write(work.join("tool.json"), server.to_string()).unwrap();
    fs::write(
        work.join(".mcp.json"),
        json!({"servers":{"named":server}}).to_string(),
    )
    .unwrap();
    let mcp = |args: &[&str]| {
        let mut command = command(dir.path());
        command.current_dir(&work).arg("mcp").args(args);
        checked(command.output().unwrap())
    };
    let listed = mcp(&["list", "--remote", "local"]);
    let listed = String::from_utf8_lossy(&listed.stdout);
    assert!(listed.contains("named"), "{listed}");
    // the file is relative to the workspace; the server's holds no such file.
    mcp(&["add", "--remote", "local", "added", "tool.json"]);
    let shown = mcp(&["show", "added", "--remote", "local"]);
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(shown.contains("/bin/cat"), "{shown}");
}

#[test]
fn mcp_remote_naming_this_machine_works_in_the_callers_directory() {
    use std::os::unix::net::UnixListener;
    let dir = tempfile::tempdir().unwrap();
    let version = checked(command(dir.path()).arg("version").output().unwrap());
    let build = String::from_utf8(version.stdout).unwrap();
    let build = build.trim().strip_prefix("ev ").unwrap().to_owned();
    fs::create_dir(dir.path().join("state")).unwrap();
    let listener = UnixListener::bind(dir.path().join("state/ev.sock")).unwrap();
    // a server lists itself only on a tailnet, so this stands in for one.
    let fixture = std::thread::spawn(move || {
        let answers = [
            json!({"api":ev_protocol::API,"build":build}),
            json!([{"name":"myhost","self":true}]),
            json!({"servers":[]}),
        ];
        answers.map(|body| {
            let (socket, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(socket);
            let head = (&mut reader)
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .collect::<Vec<_>>();
            let body = body.to_string();
            let answer = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            reader.get_mut().write_all(answer.as_bytes()).unwrap();
            head[0].clone()
        })
    });
    let work = dir.path().join("work");
    fs::create_dir(&work).unwrap();
    let mut mcp = command(dir.path());
    mcp.current_dir(&work)
        .args(["mcp", "list", "--remote", "myhost"]);
    checked(mcp.output().unwrap());
    let [.., listed] = fixture.join().unwrap();
    assert!(listed.contains("%2Fwork "), "{listed}");
}

#[test]
fn a_missing_viewer_is_named_however_it_would_start() {
    let dir = tempfile::tempdir().unwrap();
    local_home(dir.path());
    // a link in the target directory: a viewer built beside ev must not count.
    let alone = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let ev = alone.path().join("ev");
    fs::hard_link(env!("CARGO_BIN_EXE_ev"), &ev).unwrap();
    let _guard = guard(dir.path());
    for args in [&["view"][..], &["view", "--exec"], &["view", "sessions"]] {
        let output = Command::new(&ev)
            .args(args)
            .current_dir(dir.path())
            .env("PATH", alone.path())
            .env("HOME", dir.path())
            .env("EV_STATE", dir.path().join("state"))
            .env("EV_HOME", dir.path().join("home"))
            .env("CODEX_HOME", dir.path().join("codex"))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(
            stderr.contains("cannot start ev-view"),
            "{args:?}: {stderr}"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn local_open_hands_off_without_starting_a_server() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    local_home(dir.path());
    fs::create_dir(dir.path().join("state")).unwrap();
    let listener =
        std::os::unix::net::UnixListener::bind(dir.path().join("state/ev.sock")).unwrap();
    listener.set_nonblocking(true).unwrap();
    let bin = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let ev = bin.path().join("ev");
    fs::hard_link(env!("CARGO_BIN_EXE_ev"), &ev).unwrap();
    let viewer = bin.path().join("ev-view");
    fs::write(&viewer, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$CAPTURE\"\n").unwrap();
    fs::set_permissions(&viewer, fs::Permissions::from_mode(0o755)).unwrap();
    let file = dir.path().join("file with spaces.txt");
    fs::write(&file, "fixture").unwrap();
    symlink(&file, dir.path().join("alias")).unwrap();
    let capture = dir.path().join("capture");
    let output = Command::new(&ev)
        .args(["open", "alias"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("EV_STATE", dir.path().join("state"))
        .env("EV_HOME", dir.path().join("home"))
        .env("CODEX_HOME", dir.path().join("codex"))
        .env("CAPTURE", &capture)
        .output()
        .unwrap();
    checked(output);
    let got = fs::read_to_string(capture).unwrap();
    assert_eq!(
        got.lines().collect::<Vec<_>>(),
        [
            "__handoff",
            "__local",
            "file",
            file.canonicalize().unwrap().to_str().unwrap()
        ]
    );
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock)
    );
    assert!(!dir.path().join("state/sessions").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn local_open_starts_the_viewer_when_no_owner_exists() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    local_home(dir.path());
    let bin = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let ev = bin.path().join("ev");
    fs::hard_link(env!("CARGO_BIN_EXE_ev"), &ev).unwrap();
    let viewer = bin.path().join("ev-view");
    fs::write(
        &viewer,
        "#!/bin/sh\n[ \"$1\" != __handoff ] || exit 3\nprintf '%s\\n' \"$@\" > \"$CAPTURE.tmp\" && mv \"$CAPTURE.tmp\" \"$CAPTURE\"\n",
    )
    .unwrap();
    fs::set_permissions(&viewer, fs::Permissions::from_mode(0o755)).unwrap();
    let capture = dir.path().join("capture");
    checked(
        Command::new(&ev)
            .args(["open", "."])
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("EV_STATE", dir.path().join("state"))
            .env("EV_HOME", dir.path().join("home"))
            .env("CODEX_HOME", dir.path().join("codex"))
            .env("CAPTURE", &capture)
            .output()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !capture.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let got = fs::read_to_string(capture).unwrap();
    assert_eq!(
        got.lines().collect::<Vec<_>>(),
        [
            "__local",
            "directory",
            dir.path().canonicalize().unwrap().to_str().unwrap()
        ]
    );
    assert!(!dir.path().join("state/ev.sock").exists());
}

#[test]
fn server_ignores_scratch_globally_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _guard = guard(root);
    let ignore = root.join(".config/git/ignore");
    checked(run(root, &["--version"]));
    assert!(!ignore.exists());
    checked(run(root, &["__app-server"]));
    checked(run(root, &["stop"]));
    assert_eq!(fs::read(&ignore).unwrap(), b".ev.local/\n");

    // Both user config files exist, and the checkout points elsewhere.
    fs::write(root.join(".gitconfig"), "[user]\nname = example\n").unwrap();
    fs::write(
        root.join(".config/git/config"),
        "[core]\nexcludesFile = ~/my excludes\n",
    )
    .unwrap();
    fs::create_dir_all(root.join(".git/objects")).unwrap();
    fs::create_dir_all(root.join(".git/refs")).unwrap();
    fs::write(root.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(root.join(".git/config"), "[core]\nexcludesFile = ~/local\n").unwrap();
    let custom = root.join("my excludes");
    fs::write(&custom, "previous/").unwrap();
    for _ in 0..2 {
        checked(run(root, &["__app-server"]));
        checked(run(root, &["stop"]));
    }
    assert_eq!(fs::read(custom).unwrap(), b"previous/\n.ev.local/\n");
    assert!(!root.join("local").exists());
}

/// The installed app's viewer runs `ev __app-server` at launch: it starts
/// an absent local server and leaves a running one alone, so a relaunch
/// never restarts the server the sessions run on.
#[test]
fn the_app_server_command_starts_an_absent_server_and_reuses_a_running_one() {
    use std::os::unix::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    local_home(dir.path());
    let _guard = guard(dir.path());
    let socket = dir.path().join("state/ev.sock");
    assert!(!socket.exists());
    checked(run(dir.path(), &["__app-server"]));
    let started = fs::metadata(&socket).expect("the server listens").ino();
    checked(run(dir.path(), &["__app-server"]));
    assert_eq!(
        fs::metadata(&socket).unwrap().ino(),
        started,
        "the running server was reused, not replaced"
    );
    let refused = run(dir.path(), &["__app-server", "extra"]);
    assert_eq!(refused.status.code(), Some(2));
}

#[test]
fn status_never_launches_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let stopped = run(root, &["status"]);
    assert_eq!(stopped.status.code(), Some(1));
    assert_eq!(stopped.stdout, b"stopped\n");
    let output = run(root, &["status", "--json"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(json_result(&output.stdout), json!({"running": false}));
    let failure = command(root)
        .env_remove("HOME")
        .args(["status", "--json"])
        .output()
        .unwrap();
    assert_eq!(failure.status.code(), Some(3));
    assert_eq!(failure.stdout, b"");
    let invalid = run(root, &["status", "--remote", "local"]);
    assert_eq!(invalid.status.code(), Some(2));
    checked(run(root, &["status", "--help"]));
    assert!(!root.join("state").exists());
}

#[test]
fn status_only_reads_info_even_on_a_different_build_or_api() {
    for api in [ev_protocol::API, ev_protocol::API + 1] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let id = "0123456789abcdef0123456789abcdef";
        let asked = replaying_server(root, id, "200 OK", LIVE.to_owned(), api);
        let output = run(root, &["status", "--json"]);
        assert_eq!(*asked.lock().unwrap(), ["GET /v1/info"]);
        let status = json_result(&output.stdout);
        assert_eq!(status["running"], true);
        assert_eq!(status["build"], "other-build");
        assert_eq!(status["api"], api);
        assert_eq!(status["client_api"], ev_protocol::API);
        if api == ev_protocol::API {
            checked(output);
        } else {
            assert_eq!(output.status.code(), Some(3));
            assert!(status.get("defaults").is_none());
        }
    }
}

#[test]
fn status_checks_the_api_before_decoding_the_server_settings() {
    for api in [ev_protocol::API + 1, ev_protocol::API] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (listener, _, _) = fixture_server(root, "unused");
        let info = json!({"api": api, "build":"changed", "defaults":"private fixture"});
        let server = close_fixture(listener, info.to_string(), vec![], None);
        let output = run(root, &["status", "--json"]);
        drop(std::os::unix::net::UnixStream::connect(root.join("state/ev.sock")).unwrap());
        server.join().unwrap();
        assert_eq!(output.status.code(), Some(3));
        if api == ev_protocol::API {
            assert_eq!(output.stdout, b"");
        } else {
            let status = json_result(&output.stdout);
            assert_eq!(status["build"], "changed");
            assert_eq!(status["api"], api);
            assert!(status.get("defaults").is_none());
        }
        assert!(!String::from_utf8_lossy(&output.stderr).contains("private fixture"));
    }
}

#[test]
fn invalid_work_defaults_report_the_setting_and_allow_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let server = guard(root);
    let mut start = command(root);
    start
        .env_remove("EV_PROVIDER")
        .env_remove("EV_MODEL")
        .env("EV_EFFORT", "auto")
        .stdin(Stdio::null())
        .arg("sessions");
    let failure = bounded(start);
    assert!(!failure.status.success());
    let message = String::from_utf8_lossy(&failure.stderr);
    assert!(message.contains("effort is unsupported"), "{message}");
    assert!(message.contains("ev stop"), "{message}");
    assert!(server.0.info().is_err());
    let status = run(root, &["status", "--json"]);
    assert_eq!(status.status.code(), Some(3));
    assert_eq!(
        json_result(&status.stdout),
        json!({"running": true, "reason":"provider_settings"})
    );

    let mut restart = command(root);
    restart
        .env_remove("EV_PROVIDER")
        .env_remove("EV_MODEL")
        .env_remove("EV_EFFORT")
        .arg("restart");
    checked(bounded(restart));
    let info = server.0.info().unwrap();
    let ready = checked(run(root, &["status", "--json"]));
    let status = json_result(&ready.stdout);
    assert_eq!(status["build"], info.build);
    assert_eq!(status["defaults"], json!(info.defaults));
    checked(run(root, &["stop"]));
}

#[test]
fn stop_still_works_but_restart_checks_for_work_with_bad_settings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let requests = silent_provider(root);
    let server = guard(root);
    checked(run(root, &["ask", "--detach", "test prompt"]));
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    fs::write(root.join("home/providers.json"), "{").unwrap();
    assert_eq!(
        server.0.info().unwrap_err().reason(),
        Some("provider_settings")
    );
    let refused = run(root, &["restart"]);
    let message = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success());
    assert!(message.contains("active work"), "{message}");
    checked(run(root, &["stop"]));
    assert!(!root.join("state/ev.sock").exists());
}

#[test]
fn prompt_text_is_never_answered_with_help() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("state"), "").unwrap();
    let run = |args: &[&str]| {
        command(dir.path())
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    };
    for args in [
        &["--help"][..],
        &["-h"],
        &["help"],
        &["help", "sessions"],
        // a word that is no command is still no paid turn.
        &["help", "bogus"],
        &["help", "show"],
        &["version", "foo"],
        &["ask", "--help"],
        &["ask", "--model", "m", "-h"],
        &["close", "x", "--help"],
        // these take no prompt for a -h to belong to.
        &["resume", "x", "--help"],
        &["resume", "--help", "x"],
        &["resume", "--model", "m", "-h"],
        &["help", "--help"],
        &["version", "-h"],
    ] {
        let output = checked(run(args));
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("Usage:"),
            "{args:?}"
        );
    }
    // a split prompt's -h or --help is refused, or sent, but never shown usage.
    for (args, expected) in [
        (
            &["ask", "explain", "what", "grep", "-h", "does"][..],
            "unknown option -h",
        ),
        (&["ask", "-h", "means", "what"], "unknown option -h"),
        (&["fix", "this", "--help"], "unknown option --help"),
        (&["-h", "means", "what"], "unknown option -h"),
        (&["ask", "-1 is negative?"], "put -- before prompt text"),
    ] {
        let output = run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(expected), "{args:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
    // Unmarked multi-word invocations without a terminal are ambiguous;
    // they must fail before starting a session, never print help.
    for args in [
        &["help", "me", "fix", "this"][..],
        &["help", "flags", "for", "this", "command"],
        &["version", "of", "node"],
        &["clsoe", "the", "door"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unknown command"),
            "{args:?}"
        );
    }
    // Marked or single-argument prompts still reach for the server this
    // state refuses.
    for args in [
        &["help me fix this"][..],
        &["--", "help", "flags", "for", "this", "command"],
        &["ask", "version", "of", "node"],
        &["ask", "--", "-h"],
        &["remove"],
        &["clsoe the door"],
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn an_unreachable_remote_is_named_with_its_cause() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let mut add = command(dir.path());
    add.args(["remote", "add", "r1", "--url", &url, "--token-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = add.spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"tok\n").unwrap();
    checked(child.wait_with_output().unwrap());
    let output = run(dir.path(), &["sessions", "--remote", "r1"]);
    let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("remote r1") && stderr.contains("connection refused"),
        "{stderr}"
    );
}

#[test]
fn non_utf8_arguments_are_usage_errors() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tempfile::tempdir().unwrap();
    let output = command(dir.path())
        .arg("--cwd")
        .arg(std::ffi::OsStr::from_bytes(b"\xff"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("is not valid UTF-8"), "{stderr}");
    assert!(!dir.path().join("state").exists());
}

#[test]
fn failures_name_the_path_and_no_http_status() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _server = guard(root);
    let file = root.join("plain-file");
    fs::write(&file, "").unwrap();
    let file = file.to_str().unwrap();
    let missing = root.join("missing");
    let missing = missing.to_str().unwrap();
    for (args, expected) in [
        (
            &["ask", "--cwd", missing, "hi"][..],
            format!("--cwd {missing}: "),
        ),
        (&["ask", "--cwd", file, "hi"], format!("--cwd {file}: ")),
        (&["view", missing], format!("{missing}: ")),
        (
            &["ask", "--provider", "bogus", "hi"],
            "unknown provider \"bogus\"\n".to_owned(),
        ),
    ] {
        let output = command(root).args(args).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(stderr.contains(&expected), "{args:?}: {stderr}");
    }
    // a state directory that cannot exist, through the file in its way.
    let inside = format!("{file}/state");
    for state in [file, inside.as_str()] {
        let output = command(root)
            .env("EV_STATE", state)
            .arg("sessions")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{state}: {stderr}");
        assert!(stderr.contains(file), "{state}: {stderr}");
    }
    // the client already names a socket path the system refuses for its length.
    let output = command(root)
        .env("EV_STATE", root.join("x".repeat(120)))
        .arg("sessions")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert_eq!(stderr.matches("ev.sock").count(), 1, "{stderr}");
}

#[test]
fn a_removed_working_directory_is_named_as_the_problem() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("gone");
    fs::create_dir(&gone).unwrap();
    local_home(dir.path());
    let _server = guard(dir.path());
    // a running server: one started from here would inherit the same problem.
    checked(command(dir.path()).arg("sessions").output().unwrap());
    let output = Command::new("/bin/sh")
        .args(["-c", r#"cd "$1" && rmdir "$1" && exec "$0" ask hi"#])
        .arg(env!("CARGO_BIN_EXE_ev"))
        .arg(&gone)
        .env("HOME", dir.path())
        .env("EV_STATE", dir.path().join("state"))
        .env("EV_HOME", dir.path().join("home"))
        .env("CODEX_HOME", dir.path().join("codex"))
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("working directory"), "{stderr}");
}

#[test]
fn absolute_paths_need_no_working_directory() {
    let dir = tempfile::tempdir().unwrap();
    let gone = dir.path().join("gone");
    fs::create_dir(&gone).unwrap();
    // the shell removes its own directory, then runs ev inside it.
    let output = Command::new("/bin/sh")
        .args(["-c", r#"cd "$1" && rmdir "$1" && exec "$0" stop"#])
        .arg(env!("CARGO_BIN_EXE_ev"))
        .arg(&gone)
        .env("HOME", dir.path())
        .env("EV_STATE", dir.path().join("state"))
        .env("EV_HOME", dir.path().join("home"))
        .env("CODEX_HOME", dir.path().join("codex"))
        .output()
        .unwrap();
    checked(output);
    assert!(!gone.exists());
}

fn fixture_provider(root: &Path, answer: &str, turns: usize) -> std::thread::JoinHandle<()> {
    let answer = answer.to_owned();
    fixture_chat(root, turns, move |body| {
        assert!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "user" && message["content"] == "test prompt")
        );
        json!({"role":"assistant","content":answer})
    })
}

/// Makes `fixture` the chat provider of the state under `root`.
fn fixture_connection(root: &Path, fixture: &TcpListener) {
    let url = format!("http://{}/v1", fixture.local_addr().unwrap());
    private_json(
        &root.join("home/providers.json"),
        &json!({
            "connections":[{"id":"fixture","name":"Fixture","adapter":"chat","base_url":url,"models":["fixture-model"]}],
            "defaults":{"work":{"connection":"fixture","model":"fixture-model"}}
        }),
    );
    private_json(
        &root.join("home/provider-fixture-auth.json"),
        &json!({"source":"key","adapter":"chat","destination":url,"key":"fixture-secret"}),
    );
}

/// `ev ask` whose turn runs against a provider that never answers.
struct RunningAsk {
    child: Child,
    stderr: BufReader<ChildStderr>,
    session: String,
    server: ServerGuard,
}

/// Sets up the state under `root` with a provider that never answers,
/// and reports each request that reaches it.
fn silent_provider(root: &Path) -> mpsc::Receiver<()> {
    local_home(root);
    let fixture = TcpListener::bind("127.0.0.1:0").unwrap();
    fixture_connection(root, &fixture);
    let (requested, requests) = mpsc::channel();
    std::thread::spawn(move || {
        // holding each socket open keeps its request unanswered.
        let mut held = Vec::new();
        for socket in fixture.incoming() {
            held.push(socket);
            let _ = requested.send(());
        }
    });
    requests
}

impl RunningAsk {
    /// `ev ask ARGS`, once it has named its session.
    fn spawn(root: &Path, args: &[&str]) -> Self {
        let server = guard(root);
        let mut child = command(root)
            .arg("ask")
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stderr = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        stderr.read_line(&mut line).unwrap();
        let session = line.trim().strip_prefix("ev: session ").unwrap().to_owned();
        Self {
            child,
            stderr,
            session,
            server,
        }
    }

    fn start(root: &Path, requests: &mpsc::Receiver<()>) -> Self {
        let ask = Self::spawn(root, &["test prompt"]);
        requests.recv_timeout(Duration::from_secs(15)).unwrap();
        ask
    }

    /// Its exit status and the rest of what it wrote to stderr.
    #[track_caller]
    fn finish(&mut self) -> (ExitStatus, String) {
        let status = bounded_exit(&mut self.child);
        let mut stderr = String::new();
        self.stderr.read_to_string(&mut stderr).unwrap();
        let Some(status) = status else {
            panic!("ev ask did not exit in time; stderr: {stderr}");
        };
        (status, stderr)
    }
}

#[test]
fn a_turn_ended_elsewhere_reports_no_dangling_colon() {
    let dir = tempfile::tempdir().unwrap();
    let requests = silent_provider(dir.path());
    let mut ask = RunningAsk::start(dir.path(), &requests);
    let closed = checked(
        command(dir.path())
            .args(["close", &ask.session])
            .output()
            .unwrap(),
    );
    assert_eq!(
        String::from_utf8_lossy(&closed.stderr),
        format!("ev: closed {}\n", ask.session)
    );
    let (status, stderr) = ask.finish();
    assert_eq!(status.code(), Some(1), "{stderr}");
    assert_eq!(stderr, "ev: turn interrupted\n");
}

#[test]
fn a_signalled_ask_interrupts_its_turn() {
    for signal in [Signal::TERM, Signal::INT] {
        let dir = tempfile::tempdir().unwrap();
        let requests = silent_provider(dir.path());
        let mut ask = RunningAsk::start(dir.path(), &requests);
        let pid = Pid::from_child(&ask.child);
        rustix::process::kill_process(pid, signal).unwrap();
        let (status, stderr) = ask.finish();
        assert_eq!(status.signal(), Some(signal.as_raw()), "{stderr}");
        assert!(stderr.contains(&ask.session), "{stderr}");
        assert!(
            stderr.contains(&format!("ev resume {}", ask.session)),
            "{stderr}"
        );
        // the turn stopped, so no tokens are spent after the signal.
        let session = ask.server.0.list().unwrap().remove(0);
        assert_eq!(session.status, "idle", "{stderr}");
        assert!(session.turn.is_empty(), "{stderr}");
        wait_until("a stopped ask gives control back", || {
            listed(&ask.server.0, &ask.session).controller.is_empty()
        });
    }
}

/// Bash running `script`, with this test's ev as `$0` and state under `root`.
fn shell(root: &Path, script: &str) -> Command {
    let mut shell = Command::new("bash");
    shell
        .args(["-c", script])
        .arg(env!("CARGO_BIN_EXE_ev"))
        .current_dir(root)
        .env("HOME", root)
        .env("EV_STATE", root.join("state"))
        .env("EV_HOME", root.join("home"))
        .env("CODEX_HOME", root.join("codex"))
        .stdin(Stdio::null());
    shell
}

/// A job protected with `trap ''` or `nohup`, or put in the background by a
/// shell, keeps its turn through a signal meant for someone else.
#[test]
fn a_signal_ignored_on_arrival_stays_ignored() {
    for (script, signals) in [
        (
            r#"trap '' INT TERM; exec "$0" ask "test prompt""#,
            &[Signal::INT, Signal::TERM][..],
        ),
        (r#"exec nohup "$0" ask "test prompt""#, &[Signal::HUP]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let (reach, reached) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let provider = fixture_chat(root, 1, move |_| {
            reach.send(()).unwrap();
            released.recv().unwrap();
            json!({"role":"assistant","content":"slow answer"})
        });
        let _server = guard(root);
        let ask = shell(root, script)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        reached.recv_timeout(Duration::from_secs(15)).unwrap();
        for signal in signals {
            rustix::process::kill_process(Pid::from_child(&ask), *signal).unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
        release.send(()).unwrap();
        provider.join().unwrap();
        let output = checked(ask.wait_with_output().unwrap());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "slow answer\n");
    }
}

/// Leaving one signal ignored must not cost the other its stop.
#[test]
fn a_signal_not_ignored_still_interrupts_beside_one_that_is() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let requests = silent_provider(root);
    let server = guard(root);
    let mut ask = shell(root, r#"trap '' INT; exec "$0" ask "test prompt""#)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    rustix::process::kill_process(Pid::from_child(&ask), Signal::INT).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        ask.try_wait().unwrap().is_none(),
        "the ignored signal ended it"
    );
    rustix::process::kill_process(Pid::from_child(&ask), Signal::TERM).unwrap();
    assert_eq!(
        exit_of_signalled(&mut ask).signal(),
        Some(Signal::TERM.as_raw())
    );
    assert_eq!(server.0.list().unwrap()[0].turn, "");
}

/// Bash goes on with a script unless its child died of the SIGINT, so an exit
/// status of 130 would start the next paid turn.
#[test]
fn a_signal_stops_the_script_around_an_ask() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let requests = silent_provider(root);
    let server = guard(root);
    let mut script = shell(root, r#"for i in 1 2 3; do "$0" ask "test prompt"; done"#)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    rustix::process::kill_process_group(Pid::from_child(&script), Signal::INT).unwrap();
    let status = exit_of_signalled(&mut script);
    assert_eq!(status.signal(), Some(Signal::INT.as_raw()), "{status}");
    let sessions = server.0.list().unwrap();
    assert_eq!(sessions.len(), 1, "the script went on to another ask");
    assert_eq!(sessions[0].turn, "");
}

/// A chat provider for `turns` requests; `reply` checks each request's
/// body and returns the delta that answers it, which ends the call, or an
/// `error` for the provider to refuse the request with.
fn fixture_chat(
    root: &Path,
    turns: usize,
    mut reply: impl FnMut(&Value) -> Value + Send + 'static,
) -> std::thread::JoinHandle<()> {
    let fixture = TcpListener::bind("127.0.0.1:0").unwrap();
    fixture.set_nonblocking(true).unwrap();
    fixture_connection(root, &fixture);
    std::thread::spawn(move || {
        for _ in 0..turns {
            let until = Instant::now() + Duration::from_secs(30);
            let (mut socket, _) = loop {
                match fixture.accept() {
                    Ok(connection) => break connection,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < until =>
                    {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(error) => panic!("fixture provider never received a request: {error}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut headers = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                headers.push_str(&line);
                if line == "\r\n" {
                    break;
                }
            }
            assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1"));
            assert!(
                headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer fixture-secret")
            );
            let length = headers
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .unwrap();
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["model"], "fixture-model");
            let delta = reply(&body);
            if delta.get("error").is_some() {
                let status = if delta["error"]["code"] == "rate_limit_exceeded" {
                    "429 Too Many Requests"
                } else {
                    "400 Bad Request"
                };
                let refusal = delta.to_string();
                write!(socket, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{refusal}", refusal.len()).unwrap();
                continue;
            }
            let finish = if delta.get("tool_calls").is_some() {
                "tool_calls"
            } else {
                "stop"
            };
            let first = json!({"choices":[{"index":0,"delta":delta,"finish_reason":null}]});
            let last = json!({"choices":[{"index":0,"delta":{},"finish_reason":finish}]});
            let usage = json!({"choices":[],"usage":{"prompt_tokens":11,"completion_tokens":7}});
            let sse = format!("data: {first}\n\ndata: {last}\n\ndata: {usage}\n\ndata: [DONE]\n\n");
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{sse}", sse.len()).unwrap();
        }
    })
}

#[test]
fn closing_a_session_of_this_machine_reports_workspace_disposition() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let source = root.join("re po");
    fs::create_dir_all(source.join(".git")).unwrap();
    let provider = fixture_chat(root, 1, |body| {
        // check the simulator guidance as serialized for the provider
        let computer = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["function"]["name"] == "computer")
            .expect("local session offers computer");
        // the prompt file wraps its lines and marks commands as code.
        let description = computer["function"]["description"]
            .as_str()
            .unwrap()
            .replace('`', "")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        for guidance in [
            "macOS execution host",
            "explicit UDID of the selected booted simulator",
            "already installed agent-device CLI",
            "report what is missing and do not fall back to host input",
            "--platform ios --udid <UDID> --session <name> --foreground",
            "With agent-device 0.21.46, use a fresh target ref from the open result if available; otherwise run agent-device snapshot -i --session <name> before pressing.",
            "Run agent-device press <ref> --settle --session <name>, then run agent-device snapshot -i --session <name> again to verify",
        ] {
            assert!(
                description.contains(guidance),
                "missing guidance: {guidance}"
            );
        }
        json!({"role":"assistant","content":"answer"})
    });
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    let input = format!("code=dir:{}", source.display());
    checked(run(root, &["ask", "--input", &input, "go"]));
    provider.join().unwrap();
    let id = client.list().unwrap()[0].id.clone();
    let closed = checked(
        command(root)
            .args(["close", "--remote", "local", &id])
            .output()
            .unwrap(),
    );
    let stderr = String::from_utf8_lossy(&closed.stderr);
    assert!(!stderr.contains("volumes pull"), "{stderr}");
    assert!(
        stderr.contains("archive retains conversation history, not the owned workspace"),
        "{stderr}"
    );
    assert!(
        source.join(".git").is_dir(),
        "the source checkout must remain"
    );
}

#[test]
fn close_retries_owned_cleanup_from_a_fresh_client_without_restarting() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let source = root.join("source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("original"), "keep").unwrap();
    let provider = fixture_chat(root, 1, |_| json!({"role":"assistant","content":"answer"}));
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    let input = format!("code=dir:{}", source.display());
    checked(run(root, &["ask", "--input", &input, "go"]));
    provider.join().unwrap();
    let owner = client.list().unwrap().pop().unwrap();
    let id = &owner.id;
    let workspace = Path::new(&owner.cwd);
    fs::write(workspace.join("notes"), "discard").unwrap();
    // closing the session would destroy the export source.
    let handle = &owner.volume.as_ref().unwrap().handle;
    let export = run(root, &["volumes", "export", handle]);
    assert!(!export.status.success());
    assert_eq!(export.stdout, b"");
    let warning = String::from_utf8_lossy(&export.stderr);
    assert!(warning.contains(id), "{warning}");
    assert!(warning.contains("ev close discards"), "{warning}");
    let dependent = client
        .create(&ev_client::Create {
            id: ev_client::new_input_id(),
            cwd: owner.cwd.clone(),
            ..Default::default()
        })
        .unwrap();
    let close = || run(root, &["close", id]);
    let first = close();
    assert!(!first.status.success());
    let pending = client.session(id).unwrap();
    assert_eq!(pending.status, "closed");
    let receipt = pending.archive.unwrap();
    assert!(!receipt.complete && !receipt.keep_workspace);
    assert_eq!(receipt.volume_cleanup.as_deref(), Some("pending"));
    let prefix = journal(root, id);
    let blocked = close();
    assert!(!blocked.status.success());
    let message = String::from_utf8_lossy(&blocked.stderr);
    assert!(message.contains(&dependent.id), "{message}");
    assert!(workspace.join("notes").is_file());
    assert_eq!(journal(root, id), prefix);

    checked(run(root, &["close", &dependent.id]));
    let retry = checked(close());
    assert!(String::from_utf8_lossy(&retry.stderr).contains("not the owned workspace"));
    let complete_journal = journal(root, id);
    let replay = checked(run(root, &["close", "--remote", "local", id]));
    assert_eq!(replay.stderr, retry.stderr);
    assert_eq!(journal(root, id), complete_journal);
    let done = client.session(id).unwrap();
    assert_eq!(done.id, *id);
    assert_eq!(done.incarnation, owner.incarnation);
    assert_eq!(done.controller, pending.controller);
    let receipt = done.archive.unwrap();
    assert!(receipt.complete && !receipt.keep_workspace);
    assert_eq!(receipt.volume_cleanup.as_deref(), Some("reclaimed"));
    assert!(journal(root, id).starts_with(&prefix));
    assert!(!workspace.exists());
    assert!(matches!(
        client.volume(&owner.volume.unwrap().handle),
        Err(ev_client::Error::Refused { status: 404, .. })
    ));
    assert_eq!(fs::read_to_string(source.join("original")).unwrap(), "keep");
}

#[test]
fn close_replay_keeps_an_intentionally_retained_owned_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    checked(run(root, &["sessions"]));
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    let owner = client
        .create_volume_session(&client.volume_session_request(Vec::new()).unwrap(), |_| {
            std::ops::ControlFlow::Continue(())
        })
        .unwrap();
    let id = &owner.id;
    let handle = &owner.volume.unwrap().handle;
    let notes = Path::new(&owner.cwd).join("notes");
    fs::write(&notes, "keep me").unwrap();
    checked(run(root, &["stop"]));

    // seed the historical keep decision while this disposable server is stopped.
    let path = root.join(format!("state/sessions/{id}.jsonl"));
    let last: Value = serde_json::from_str(journal(root, id).lines().last().unwrap()).unwrap();
    let seq = last["seq"].as_u64().unwrap();
    let time = &last["time"];
    let mut file = OpenOptions::new().append(true).open(path).unwrap();
    writeln!(file, "{}", json!({"seq":seq+1,"time":time,"type":"close","close":{"archive":{"expected_turn":"","keep_workspace":true}}})).unwrap();
    writeln!(file, "{}", json!({"seq":seq+2,"time":time,"type":"archive","archive":{"keep_workspace":true,"complete":true}})).unwrap();
    drop(file);
    checked(run(root, &["sessions"]));
    let controller = client.session(id).unwrap().controller;
    let before = journal(root, id);
    let replay = checked(run(root, &["close", "--remote", "local", id]));
    assert_eq!(
        String::from_utf8(replay.stderr).unwrap(),
        expected_close_message(id, "archive does not record removal of the owned workspace")
    );
    assert_eq!(journal(root, id), before);
    let kept = client.session(id).unwrap();
    assert_eq!(kept.incarnation, owner.incarnation);
    assert_eq!(kept.controller, controller);
    let receipt = kept.archive.unwrap();
    assert!(receipt.complete && receipt.keep_workspace && receipt.volume_cleanup.is_none());
    assert_eq!(client.volume(handle).unwrap().handle, *handle);
    assert_eq!(fs::read_to_string(notes).unwrap(), "keep me");
}

#[test]
fn ask_with_only_an_id_continues_the_session_and_with_inputs_retries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    fs::create_dir(root.join("src")).unwrap();
    let provider = fixture_chat(root, 4, move |body| {
        let said: Vec<_> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .filter_map(|message| message["content"].as_str())
            .collect();
        // a continued session's model call carries its earlier turn.
        if said.contains(&"second") {
            assert!(said.contains(&"first"), "{said:?}");
        }
        json!({"role":"assistant","content":"answer"})
    });
    let server = guard(root);
    let client = &server.0;
    let ask = |args: &[&str]| run(root, &[&["ask"], args].concat());
    checked(ask(&["first"]));
    let sessions = client.list().unwrap();
    let id = sessions[0].id.clone();

    let answer = checked(ask(&["--id", &id[..8], "--effort", "high", "second"]));
    assert_eq!(String::from_utf8_lossy(&answer.stdout).trim(), "answer");
    assert!(
        String::from_utf8_lossy(&answer.stderr).contains(&format!("ev: session {id}")),
        "the line names the whole id, whatever prefix was given"
    );
    assert_eq!(client.list().unwrap().len(), 1, "no second session");
    wait_until("an ask that ended gives control back", || {
        listed(client, &id).controller.is_empty()
    });
    let journal = fs::read_to_string(root.join(format!("state/sessions/{id}.jsonl"))).unwrap();
    assert!(journal.contains(r#""effort":"high""#), "{journal}");
    for args in [
        &["sessions", "--json", id.as_str()][..],
        &["sessions", "--json", "--last", "1"],
    ] {
        let listing = checked(run(root, args));
        let rows: Vec<Value> = serde_json::from_slice(&listing.stdout).unwrap();
        assert_eq!(rows[0]["provider"], "fixture");
        assert_eq!(rows[0]["model"], "fixture-model");
        assert_eq!(rows[0]["effort"], "high");
        assert_eq!(rows[0]["queued"], 0);
        assert_eq!(rows[0]["shells"], 0);
    }

    let missing = ask(&["--id", "0000", "third"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no session \"0000\""));

    // with --input, --id still names the session to create or retry.
    let retried = "0123456789abcdef0123456789abcdef";
    let input = format!("work=dir:{}", root.join("src").display());
    for prompt in ["third", "fourth"] {
        checked(ask(&["--id", retried, "--input", &input, prompt]));
    }
    provider.join().unwrap();
    assert_eq!(client.list().unwrap().len(), 2);
    assert!(
        client
            .list()
            .unwrap()
            .iter()
            .any(|session| session.id == retried)
    );
}

#[test]
fn unattended_unknown_command_does_not_start_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_chat(root, 3, |body| {
        assert_eq!(
            body["messages"].as_array().unwrap().last().unwrap()["content"],
            "projects list"
        );
        json!({"role":"assistant","content":"fixture answer"})
    });
    let server = guard(root);
    let invoke = |args: &[&str]| {
        let mut cmd = command(root);
        cmd.env("EV_PROVIDER", "fixture")
            .env("EV_MODEL", "fixture-model")
            .env_remove("EV_EFFORT")
            .stdin(Stdio::null())
            .args(args);
        bounded(cmd)
    };
    // An already-running synthetic server, so refusal cannot be confused
    // with an unavailable server or real provider credentials.
    checked(invoke(&["__app-server"]));
    assert_eq!(server.0.list().unwrap().len(), 0);
    let refused = invoke(&["projects", "list"]);
    let after = server.0.list().unwrap();
    assert_eq!(
        after.len(),
        0,
        "unattended unknown command created a session: stdout={}, stderr={}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    assert_eq!(refused.status.code(), Some(2));
    assert_eq!(refused.stdout, [] as [u8; 0]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("unknown command \"projects\""), "{stderr}");
    assert!(
        stderr.contains("ev ask") && stderr.contains("ev --"),
        "{stderr}"
    );
    for words in [
        &["projects list"][..],
        &["--", "projects", "list"],
        &["ask", "projects", "list"],
    ] {
        let answer = checked(invoke(words));
        assert_eq!(
            String::from_utf8_lossy(&answer.stdout).trim(),
            "fixture answer"
        );
    }
    provider.join().unwrap();
    assert_eq!(server.0.list().unwrap().len(), 3);
}

#[test]
fn words_near_no_command_or_escaped_are_prompts() {
    for (input, prompt) in [
        (&["fix"][..], "fix"),
        (&["--", "sessoins"], "sessoins"),
        (&["ask", "sessoins"], "sessoins"),
        (&["clos e"], "clos e"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let provider = fixture_chat(root, 1, move |body| {
            assert_eq!(
                body["messages"].as_array().unwrap().last().unwrap()["content"],
                prompt
            );
            json!({"role":"assistant","content":"answer"})
        });
        let server = guard(root);
        let answer = checked(run(root, input));
        provider.join().unwrap();
        // the id is what lets a script come back to this session.
        let sessions = server.0.list().unwrap();
        assert!(
            String::from_utf8_lossy(&answer.stderr)
                .contains(&format!("ev: session {}", sessions[0].id)),
            "{input:?}"
        );
    }
}

#[test]
fn listing_named_assistants_never_opens_a_chapter_or_prints_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let server = guard(root);
    let list = || {
        let result = checked(run(root, &["assistants", "--json"]));
        serde_json::from_slice::<Value>(&result.stdout).unwrap()
    };
    assert_eq!(list(), json!([]));
    let id = ev_client::new_assistant_id();
    server
        .0
        .create_assistant(&ev_protocol::assistants::CreateAssistant {
            id: id.clone(),
            name: "Release notes".into(),
            instructions: "private fixture instructions".into(),
            project: Some(root.to_str().unwrap().into()),
        })
        .unwrap();
    assert_eq!(
        list(),
        json!([{"id":id, "name":"Release notes", "current":null}])
    );
    let plain = checked(run(root, &["assistants"]));
    assert_eq!(
        String::from_utf8(plain.stdout).unwrap(),
        format!("{id}\t-\tno-chapter\tRelease notes\n")
    );
    assert!(server.0.assistant_catalog().unwrap()[0].current.is_none());
    let chapter = server.0.open_assistant(&id).unwrap();
    assert_eq!(
        list(),
        json!([{
            "id":id, "name":"Release notes",
            "current":{"id":chapter.id, "chapter":1, "status":"idle"}
        }])
    );
    let plain = checked(run(root, &["assistants"]));
    assert_eq!(
        String::from_utf8(plain.stdout).unwrap(),
        format!("{id}\t{}\tidle\tRelease notes\n", chapter.id)
    );
    assert_eq!(server.0.list().unwrap(), [] as [ev_client::SessionInfo; 0]);
    assert_eq!(run(root, &["assistants", "extra"]).status.code(), Some(2));
}

#[test]
fn closing_the_assistant_never_opens_a_chapter() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let server = guard(root);
    checked(run(root, &["sessions"]));
    let refused = run(root, &["close", "assistant"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("the assistant stays open"));
    assert_eq!(server.0.list().unwrap(), [] as [ev_client::SessionInfo; 0]);
}

#[test]
fn closing_an_assistant_chapter_leaves_the_controller_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let server = guard(root);
    checked(run(root, &["sessions"]));
    let default = server.0.assistant().unwrap();
    let id = ev_client::new_assistant_id();
    server
        .0
        .create_assistant(&ev_protocol::assistants::CreateAssistant {
            id: id.clone(),
            name: "Notes".into(),
            instructions: String::new(),
            project: None,
        })
        .unwrap();
    let named = server.0.open_assistant(&id).unwrap();
    let owner = human(root);
    for chapter in [default, named] {
        owner.claim(&chapter.id).unwrap();
        let before = journal(root, &chapter.id);
        let refused = run(root, &["close", &chapter.id]);
        assert!(!refused.status.success());
        assert!(String::from_utf8_lossy(&refused.stderr).contains("the assistant stays open"));
        let delete = run(root, &["sessions", "delete", &chapter.id, "--yes"]);
        assert!(!delete.status.success());
        assert!(String::from_utf8_lossy(&delete.stderr).contains("the assistant stays open"));
        assert_eq!(owner.session(&chapter.id).unwrap().controller, "human");
        assert_eq!(journal(root, &chapter.id), before);
    }
}

#[test]
fn showing_the_assistant_does_not_create_its_first_chapter() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let server = guard(root);
    let result = run(root, &["show", "assistant"]);
    assert!(
        server.0.list().unwrap().is_empty(),
        "a transcript read created the assistant's first chapter"
    );
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("no open assistant chapter"));
}

#[test]
fn the_assistant_goes_on_in_one_session_that_stays_open() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "fixture answer", 2);
    let server = guard(root);
    for _ in 0..2 {
        let mut ask = command(root);
        ask.stdin(Stdio::null()).args([
            "assistant",
            "--provider",
            "fixture",
            "--model",
            "fixture-model",
            "test prompt",
        ]);
        let answer = checked(bounded(ask));
        assert_eq!(
            String::from_utf8(answer.stdout).unwrap().trim(),
            "fixture answer"
        );
    }
    provider.join().unwrap();
    let sessions = server.0.list().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].assistant.as_ref().unwrap().chapter, 1);
    let listed = checked(run(root, &["sessions", "--json", "assistant"]));
    let rows: Vec<Value> = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(rows[0]["id"], sessions[0].id);
    assert_eq!(rows[0]["assistant"], json!({"chapter": 1}));
    let shown = checked(run(root, &["show", "assistant"]));
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout).trim(),
        "fixture answer"
    );
    let after_show = server.0.list().unwrap();
    assert_eq!(after_show.len(), 1);
    assert_eq!(after_show[0].id, sessions[0].id);
    let refused = command(root).args(["close", "assistant"]).output().unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("the assistant stays open"));
    assert_eq!(server.0.list().unwrap()[0].status, "idle");
    checked(command(root).arg("stop").output().unwrap());
}

#[test]
fn scratch_cli_starts_server_runs_streamed_turn_and_stops_without_losing_session() {
    for input in [
        &[
            "ask",
            "--provider",
            "fixture",
            "--model",
            "fixture-model",
            "test prompt",
        ][..],
        &["--", "test", "prompt"][..],
        &[
            "--provider",
            "fixture",
            "--model",
            "fixture-model",
            "test prompt",
        ][..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let provider = fixture_provider(root, "fixture answer", 1);
        let server = guard(root);
        let client = &server.0;
        let mut ask = command(root);
        ask.env_remove("EV_PROVIDER")
            .env_remove("EV_MODEL")
            .env_remove("EV_EFFORT")
            .stdin(Stdio::null())
            .args(input);
        let answer = checked(bounded(ask));
        assert_eq!(
            String::from_utf8(answer.stdout).unwrap().trim(),
            "fixture answer"
        );
        provider.join().unwrap();
        let sessions = client.list().unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].status, "idle");
        let listed = checked(
            command(root)
                .args(["sessions", "--status", "idle", "--top-level"])
                .output()
                .unwrap(),
        );
        assert!(String::from_utf8_lossy(&listed.stdout).contains(&sessions[0].id));
        checked(command(root).arg("stop").output().unwrap());
        assert!(
            root.join("state/sessions")
                .read_dir()
                .unwrap()
                .next()
                .is_some()
        );
        assert!(!root.join("state/ev.sock").exists());
    }
}
#[test]
fn decide_questions_are_checked_before_any_server() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("state"), "").unwrap();
    let long = "x".repeat(2000);
    for (args, expected) in [
        (&["decide"][..], "decide requires a question"),
        (&["decide", &long], "decide takes a question of at most"),
        (&["decide", "--bogus", "q"], "unknown option --bogus"),
        // help is no yes.
        (
            &["decide", "--help"],
            "decide answers a question, not --help",
        ),
    ] {
        let output = command(dir.path()).args(args).output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
        assert!(output.stdout.is_empty(), "{stderr}");
    }
    // nothing to locate the server with is a failure, and 1 would say no.
    let output = command(dir.path())
        .env_remove("HOME")
        .args(["decide", "q"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn decide_without_an_answer_from_jev_fails_rather_than_saying_no() {
    // the fixture has no Decisions credentials, so Jev cannot answer.
    for (calls, expected) in [
        // a call to the tool it was not offered fails.
        (
            true,
            "Jev could not decide: error: this tool was not offered",
        ),
        (false, "the session never asked Jev"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let mut turn = 0;
        let provider = fixture_chat(root, if calls { 2 } else { 1 }, move |body| {
            turn += 1;
            let prompt = body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|message| message["role"] == "user")
                .and_then(|message| message["content"].as_str())
                .unwrap()
                .to_owned();
            assert!(prompt.contains("\n\nIs it ready?\n\n"), "{prompt}");
            if !calls || turn > 1 {
                return json!({"role":"assistant","content":"fixture summary"});
            }
            // the agent copies the question the prompt gives it.
            let questions: Value = prompt
                .lines()
                .find(|line| line.starts_with("[{"))
                .map(|line| serde_json::from_str(line).unwrap())
                .unwrap();
            let arguments = json!({"state":"fixture evidence","questions":questions});
            json!({"role":"assistant","tool_calls":[{"index":0,"id":"call","type":"function",
                "function":{"name":"decide","arguments":arguments.to_string()}}]})
        });
        let _server = guard(root);
        let mut decide = command(root);
        decide
            .stdin(Stdio::null())
            .args([
                "decide",
                "--provider",
                "fixture",
                "--model",
                "fixture-model",
            ])
            .arg("Is it ready?");
        let output = bounded(decide);
        provider.join().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(3), "{stderr}");
        assert!(output.stdout.is_empty(), "{stderr}");
        assert!(stderr.contains(expected), "{stderr}");
        assert!(stderr.contains("fixture summary"), "{stderr}");
        assert!(stderr.contains("needs the Decisions role"), "{stderr}");
        checked(command(root).arg("stop").output().unwrap());
    }
}

#[test]
#[allow(clippy::too_many_lines)] // keep the isolated server lifecycle and its assertions together.
fn ordinary_fork_inherits_context_submits_once_and_archives_independently() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "fixture answer", 2);
    checked(bounded({
        let mut c = command(root);
        c.env("EV_ROUTINES", "off").args([
            "ask",
            "--provider",
            "fixture",
            "--model",
            "fixture-model",
            "test prompt",
        ]);
        c
    }));
    let client = Client::new(Endpoint::Socket(root.join("state/ev.sock")), "fork-test");
    let _guard = ServerGuard(client.clone());
    let source = client.list().unwrap().remove(0);
    let path = root
        .join("state/sessions")
        .join(format!("{}.jsonl", source.id));
    let original = fs::read(&path).unwrap();
    let events: Vec<Value> = String::from_utf8(original.clone())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let boundary = events
        .iter()
        .rev()
        .find(|event| event["type"] == "message" && event["message"]["role"] == "assistant")
        .unwrap()["seq"]
        .as_u64()
        .unwrap();
    let target = ev_client::new_input_id();
    let fork = client.fork(&source.id, &target, boundary).unwrap();
    let after_fork = fs::read(&path).unwrap();
    assert!(
        after_fork.starts_with(&original),
        "fork must preserve origin history"
    );
    let receipt: Value = serde_json::from_slice(&after_fork[original.len()..]).unwrap();
    assert_eq!(receipt["type"], "fork.created");
    assert_eq!(receipt["fork_created"]["session"], target);
    assert_eq!(receipt["fork_created"]["seq"], boundary);
    assert_eq!(fork.cwd, source.cwd);
    assert_eq!(fork.status, "idle");
    client.claim(&target).unwrap();
    let input = ev_protocol::Input {
        id: ev_client::new_input_id(),
        text: "continue only in the fork".into(),
        mode: "queue".into(),
        ..Default::default()
    };
    client.submit(&target, &input, None).unwrap();
    client.submit(&target, &input, None).unwrap();
    provider.join().unwrap(); // both real provider requests included the inherited user message.
    let fork_path = root.join("state/sessions").join(format!("{target}.jsonl"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let fork_events: Vec<Value> = loop {
        let events: Vec<Value> = fs::read_to_string(&fork_path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let input_seq = events
            .iter()
            .find(|event| event["type"] == "input" && event["input"]["id"] == input.id)
            .unwrap()["seq"]
            .as_u64()
            .unwrap();
        if events
            .iter()
            .any(|event| event["type"] == "turn.end" && event["seq"].as_u64().unwrap() > input_seq)
        {
            break events;
        }
        assert!(Instant::now() < deadline, "fork turn did not complete");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        fork_events
            .iter()
            .filter(|event| event["type"] == "input" && event["input"]["id"] == input.id)
            .count(),
        1
    );
    assert!(
        fs::read(&path).unwrap() == after_fork,
        "fork work must not change origin history"
    );
    for key in ["cwd", "settings", "instructions", "skills", "discovery"] {
        assert_eq!(
            fork_events[0]["session"][key], events[0]["session"][key],
            "{key}"
        );
    }
    client.close(&target, &Close::default()).unwrap();
    assert_eq!(
        client
            .list()
            .unwrap()
            .iter()
            .find(|session| session.id == target)
            .unwrap()
            .status,
        "closed"
    );
    assert!(
        fs::read(&path).unwrap() == after_fork,
        "fork work must not change origin history"
    );
}

#[test]
fn desktop_sdk_roundtrips_files_and_session_metadata() {
    use ev_client::Create;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    fs::create_dir(root.join("work")).unwrap();
    checked(run(root, &["sessions"]));
    let client = Client::new(
        Endpoint::Socket(root.join("state/ev.sock")),
        "desktop-inspector",
    );
    let _guard = ServerGuard(client.clone());
    let cwd = root.join("work");
    fs::write(cwd.join("note.txt"), "before\n").unwrap();
    let session = client
        .create(&Create {
            id: ev_client::new_input_id(),
            cwd: cwd.to_str().unwrap().into(),
            ..Create::default()
        })
        .unwrap();
    client.claim(&session.id).unwrap();
    client
        .set_meta(
            &session.id,
            &ev_protocol::command::Meta {
                title: Some("SDK title".into()),
                ..ev_protocol::command::Meta::default()
            },
        )
        .unwrap();
    assert_eq!(
        client
            .list()
            .unwrap()
            .into_iter()
            .find(|s| s.id == session.id)
            .unwrap()
            .display_title(),
        "SDK title"
    );
    desktop_files(&client, &session.id);
    desktop_watch_and_provider_settings(&client);
    client.close(&session.id, &Close::default()).unwrap();
    assert_eq!(
        client
            .list()
            .unwrap()
            .into_iter()
            .find(|s| s.id == session.id)
            .unwrap()
            .status,
        "closed"
    );
    checked(command(root).arg("stop").output().unwrap());
}

fn desktop_files(client: &Client, session: &str) {
    let old = client.file(session, "note.txt").unwrap();
    assert_eq!(old.content, "before\n");
    let saved = client
        .save_file(
            session,
            &ev_protocol::FileContent {
                content: "after\n".into(),
                ..old.clone()
            },
        )
        .unwrap();
    assert_ne!(saved.version, old.version);
    assert!(
        client.save_file(session, &old).is_err(),
        "stale file revision must be refused"
    );
    assert_eq!(client.file(session, "note.txt").unwrap().content, "after\n");
    assert!(
        client
            .files(session, "")
            .unwrap()
            .entries
            .iter()
            .any(|entry| entry.name == "note.txt")
    );
    assert!(
        client
            .all_files(session)
            .unwrap()
            .files
            .contains(&"note.txt".to_owned())
    );
    // native file reads use server-account access; listings stay confined
    assert_eq!(
        client
            .file(session, "../home/settings.json")
            .unwrap()
            .content,
        r#"{"tailscale":false}"#
    );
    assert!(client.files(session, "../home").is_err());
}

fn desktop_watch_and_provider_settings(client: &Client) {
    use std::ops::ControlFlow;
    let mut snapshot = false;
    client
        .follow_notifications_until(&AtomicBool::new(false), |signal| {
            snapshot = matches!(signal, ev_client::NotifySignal::Snapshot(_));
            ControlFlow::Break(())
        })
        .unwrap();
    assert!(snapshot);
    client.read_notifications(&[], true).unwrap();
    let settings = client.provider_settings().unwrap();
    let mut defaults = settings.effective;
    defaults.dictation.enabled = !defaults.dictation.enabled;
    let changed = client
        .put_provider_defaults(&settings.revision, &defaults)
        .unwrap();
    assert_eq!(
        changed.effective.dictation.enabled,
        defaults.dictation.enabled
    );
    assert!(
        client
            .put_provider_defaults(&settings.revision, &defaults)
            .is_err(),
        "stale settings cannot overwrite a newer revision"
    );
}

/// A second client of the server under `root`, standing in for a person.
fn human(root: &Path) -> Client {
    Client::new(Endpoint::Socket(root.join("state/ev.sock")), "human")
}

/// Starts the server under `root`, with an idle session the person controls.
fn human_session(root: &Path) -> String {
    checked(command(root).arg("sessions").output().unwrap());
    let client = human(root);
    let session = client
        .create(&ev_client::Create {
            id: ev_client::new_input_id(),
            cwd: root.canonicalize().unwrap().display().to_string(),
            ..ev_client::Create::default()
        })
        .unwrap();
    client.claim(&session.id).unwrap();
    session.id
}

fn submit(client: &Client, session: &str, prompt: &str) {
    client
        .submit(
            session,
            &ev_protocol::Input {
                id: ev_client::new_input_id(),
                text: prompt.into(),
                mode: "queue".into(),
                ..ev_protocol::Input::default()
            },
            None,
        )
        .unwrap();
}

fn listed(client: &Client, session: &str) -> ev_client::SessionInfo {
    let sessions = client.list().unwrap();
    sessions
        .into_iter()
        .find(|listed| listed.id == session)
        .unwrap()
}

#[track_caller]
fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < until, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn journal(root: &Path, session: &str) -> String {
    fs::read_to_string(root.join(format!("state/sessions/{session}.jsonl"))).unwrap()
}

/// The exit status of a process told to end, which must not keep it long, or
/// none if it did and has been killed.
fn bounded_exit(child: &mut Child) -> Option<ExitStatus> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if Instant::now() >= until {
            child.kill().unwrap();
            child.wait().unwrap();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[track_caller]
fn exit_of_signalled(child: &mut Child) -> ExitStatus {
    bounded_exit(child).expect("a signalled process did not exit")
}

fn tool_call(name: &str, arguments: &Value) -> Value {
    json!({"role":"assistant","tool_calls":[{"index":0,"id":"call","type":"function",
        "function":{"name":name,"arguments":arguments.to_string()}}]})
}

fn last_message(body: &Value) -> Value {
    body["messages"].as_array().unwrap().last().unwrap().clone()
}

/// A read-only ask refuses effects itself: nothing waits for a person, so
/// nothing is reported as unattended, and no later ask widens the mode.
#[test]
fn an_open_pipe_is_rejected_as_soon_as_its_message_exceeds_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _guard = guard(root);
    for (args, bytes) in [
        (vec!["ask", "--json"], ev_protocol::MAX_INPUT_TEXT + 1),
        (
            vec!["ask", "--json", "--stdin", "why"],
            ev_protocol::MAX_INPUT_TEXT - 4,
        ),
    ] {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let mut child = command(root)
            .args(args)
            .stdin(reader)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let message = format!("{}{}", "é".repeat(bytes / 2), "x".repeat(bytes % 2));
        writer.write_all(message.as_bytes()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut exited = false;
        while Instant::now() < deadline {
            if child.try_wait().unwrap().is_some() {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(writer);
        let output = child.wait_with_output().unwrap();
        assert!(
            exited,
            "ev waited for the producer to close an oversized pipe"
        );
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout.as_slice(), b"");
        assert!(String::from_utf8_lossy(&output.stderr).contains("1 MiB"));
        assert!(!root.join("state/ev.sock").exists());
    }
}

#[test]
fn an_oversized_piped_prompt_cannot_create_or_take_control_of_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _guard = guard(root);
    let id = human_session(root);
    let client = human(root);
    let journal_before = journal(root, &id);
    let input = root.join("prompt");
    fs::write(&input, vec![b'x'; ev_protocol::MAX_INPUT_TEXT + 1]).unwrap();
    for args in [
        vec!["ask", "--json", "--id", &id, "--effort", "high"],
        vec!["ask", "--json"],
        vec![],
    ] {
        let mut ev = command(root);
        ev.args(&args).stdin(fs::File::open(&input).unwrap());
        let output = bounded(ev);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            listed(&client, &id).controller,
            "human",
            "{args:?}: {stderr}"
        );
        assert_eq!(client.list().unwrap().len(), 1, "{args:?}: {stderr}");
        assert_eq!(journal(root, &id), journal_before, "{args:?}");
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert_eq!(output.stdout.as_slice(), b"");
        assert!(stderr.contains("1 MiB"), "{stderr}");
    }
}

#[test]
fn ask_with_an_id_refuses_a_running_session_before_claiming_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let requests = silent_provider(root);
    let id = human_session(root);
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    submit(&client, &id, "first");
    requests.recv_timeout(Duration::from_secs(15)).unwrap();

    let refused = run(
        root,
        &["ask", "--id", &id, "--effort", "high", "refused-prompt"],
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("status is running"), "{stderr}");
    assert!(stderr.contains(&format!("ev resume {id}")), "{stderr}");
    assert_eq!(listed(&client, &id).controller, "human");
    assert!(!journal(root, &id).contains("refused-prompt"));
    assert!(!journal(root, &id).contains(r#""effort":"high""#));
}

#[test]
fn a_signal_ends_an_ask_whatever_became_of_stderr() {
    for full in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let requests = silent_provider(root);
        let _guard = guard(root);
        let (reader, mut writer) = std::io::pipe().unwrap();
        let mut ask = command(root)
            .args(["ask", "test prompt"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(writer.try_clone().unwrap())
            .spawn()
            .unwrap();
        requests.recv_timeout(Duration::from_secs(15)).unwrap();
        let mut held = None;
        if full {
            held = Some(reader);
            // ends with the reader, once the write blocked for good.
            std::thread::spawn(move || while writer.write_all(&[0; 4096]).is_ok() {});
            std::thread::sleep(Duration::from_millis(200));
        } else {
            drop((reader, writer));
        }
        rustix::process::kill_process(Pid::from_child(&ask), Signal::TERM).unwrap();
        assert_eq!(
            exit_of_signalled(&mut ask).signal(),
            Some(Signal::TERM.as_raw()),
            "full: {full}"
        );
        drop(held);
    }
}

#[test]
fn a_closed_stderr_changes_no_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_chat(root, 3, |_| json!({"role":"assistant","content":"answer"}));
    let _guard = guard(root);
    for (input, code, answer) in [
        (&["ask", "test prompt"][..], 0, "answer\n"),
        (&["test prompt"], 0, "answer\n"),
        // the fixture has no Decisions credentials, so this is a failure.
        (&["decide", "Is it ready?"], 3, ""),
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = command(root)
            .args(input)
            .stdin(Stdio::null())
            .stderr(writer)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{input:?}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), answer, "{input:?}");
    }
    provider.join().unwrap();
}

/// `ev ask FLAGS` waiting on a subagent with its own turn over.
fn ask_waiting_on_a_subagent(root: &Path, flags: &[&str]) -> RunningAsk {
    local_home(root);
    fixture_chat(root, 4, |body| {
        let last = last_message(body);
        let said = last["content"].as_str().unwrap_or_default();
        if last["role"] != "user" {
            json!({"role":"assistant","content":"parent answer"})
        } else if said.contains("CHILD") {
            tool_call("shell", &json!({"command":"sleep 30"}))
        } else if said.contains("person") {
            json!({"role":"assistant","content":"person answer"})
        } else {
            tool_call("subagent", &json!({"task":"CHILD task"}))
        }
    });
    let ask = RunningAsk::spawn(root, &[flags, &["delegate"]].concat());
    wait_until("the parent turn to end with its child running", || {
        let sessions = ask.server.0.list().unwrap();
        sessions.len() == 2
            && sessions
                .iter()
                .all(|listed| (listed.id == ask.session) == listed.turn.is_empty())
    });
    ask
}

#[test]
fn a_signal_in_the_delegation_wait_says_what_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let mut ask = ask_waiting_on_a_subagent(dir.path(), &[]);
    rustix::process::kill_process(Pid::from_child(&ask.child), Signal::TERM).unwrap();
    let (status, said) = ask.finish();
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()));
    assert!(said.contains("subagents still running: 1"), "{said}");
    assert!(
        said.contains(&format!("ev resume {}", ask.session)),
        "{said}"
    );
}

/// A hint without the ask's --remote finds no such session.
#[test]
fn a_signal_says_how_to_close_the_session_where_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    fixture_chat(root, 1, |_| {
        tool_call("shell", &json!({"command":"sleep 20"}))
    });
    let mut ask = RunningAsk::spawn(root, &["--remote", "local", "test prompt"]);
    wait_until("the shell to run", || {
        listed(&ask.server.0, &ask.session).shells == 1
    });
    rustix::process::kill_process(Pid::from_child(&ask.child), Signal::TERM).unwrap();
    let (_, said) = ask.finish();
    assert!(
        said.contains(&format!("ev close --remote local {} ends", ask.session)),
        "{said}"
    );
}

/// A script's stdout is for the answer it asked for, not a person's.
#[test]
fn another_clients_input_ends_the_ask_it_interrupts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut ask = ask_waiting_on_a_subagent(root, &[]);
    let client = human(root);
    client.claim(&ask.session).unwrap();
    submit(&client, &ask.session, "from a person");
    let (status, said) = ask.finish();
    assert_eq!(status.code(), Some(1));
    assert!(said.contains("another input"), "{said}");
    assert!(
        said.contains(&format!("ev resume {}", ask.session)),
        "{said}"
    );
    let mut answer = String::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut answer)
        .unwrap();
    assert_eq!(answer.trim(), "parent answer");
}

#[test]
fn a_refused_provider_leaves_control_where_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "answer", 1);
    let id = human_session(root);
    let client = human(root);
    let _guard = ServerGuard(client.clone());

    let refused = command(root)
        .args(["ask", "--id", &id, "--provider", "nope", "hi"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("unknown provider \"nope\""), "{stderr}");
    assert_eq!(listed(&client, &id).controller, "human");

    // an accepted change still takes control from the person.
    checked(run(
        root,
        &["ask", "--id", &id, "--effort", "high", "test prompt"],
    ));
    provider.join().unwrap();
    assert!(journal(root, &id).contains(r#""effort":"high""#));
}

/// A replacement would drop the flags of the server it replaces and lock out
/// whatever supervises that server.
#[test]
fn a_following_client_does_not_replace_a_lost_server() {
    for signal in [Signal::KILL, Signal::TERM] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let requests = silent_provider(root);
        let mut server = command(root)
            .arg("serve")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let inspector = human(root);
        wait_until("the server to start", || inspector.info().is_ok());
        let mut ask = RunningAsk::start(root, &requests);
        rustix::process::kill_process(Pid::from_child(&server), signal).unwrap();
        exit_of_signalled(&mut server);
        // a restart would take about 300 ms; the ask gives up only after 30 s.
        std::thread::sleep(Duration::from_secs(2));
        assert!(inspector.info().is_err(), "a client restarted the server");
        // any other command starts one, and the ask learns what became of its turn.
        checked(command(root).arg("sessions").output().unwrap());
        let (status, stderr) = ask.finish();
        assert_eq!(status.code(), Some(1), "{stderr}");
        assert_eq!(stderr.matches("lost the server").count(), 1, "{stderr}");
        assert!(stderr.contains("turn interrupted"), "{stderr}");
        assert!(
            stderr.contains(&format!("ev resume {}", ask.session)),
            "{stderr}"
        );
    }
}

/// What `ev ask --json` wrote to stdout: one object and its newline, no more.
#[track_caller]
fn json_result(stdout: &[u8]) -> Value {
    let text = std::str::from_utf8(stdout).unwrap();
    let object = text
        .strip_suffix('\n')
        .unwrap_or_else(|| panic!("no final newline: {text:?}"));
    assert!(!object.contains('\n'), "more than one line: {text:?}");
    let result: Value = serde_json::from_str(object).unwrap_or_else(|error| {
        panic!("not JSON: {error}: {text:?}");
    });
    assert!(result.is_object(), "{text:?}");
    result
}

/// The ends of the turns in the journal of `session`, in order.
fn turn_ends(root: &Path, session: &str) -> Vec<Value> {
    journal(root, session)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["type"] == "turn.end")
        .map(|event| event["turn_end"].clone())
        .collect()
}

/// The usage of `ends` together, as the protocol serializes it.
fn usage_of(ends: &[Value]) -> Value {
    let mut total = ev_protocol::Usage::default();
    for end in ends {
        total.add(serde_json::from_value(end["usage"].clone()).unwrap());
    }
    serde_json::to_value(total).unwrap()
}

#[test]
fn ask_can_append_piped_context_to_an_instruction_as_one_message() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _guard = guard(root);
    let (sent, received) = mpsc::channel();
    let provider = fixture_chat(root, 2, move |body| {
        let users: Vec<_> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect();
        sent.send(users).unwrap();
        json!({"role":"assistant","content":"two lines"})
    });
    let path = root.join("context");
    fs::write(&path, "  first line\n\tsecond café\n").unwrap();
    let mut ev = command(root);
    ev.args(["ask", "--json", "--stdin", "Explain", "this", "diff"])
        .stdin(fs::File::open(&path).unwrap());
    let output = checked(bounded(ev));
    let result = json_result(&output.stdout);
    let combined = "Explain this diff\n\n  first line\n\tsecond café";
    assert_eq!(received.recv().unwrap(), [combined]);
    assert_eq!(result["answer"], "two lines");

    fs::write(&path, "  another question\n").unwrap();
    let mut ev = command(root);
    ev.args(["ask", "--json", "--id", "last", "--stdin"])
        .stdin(fs::File::open(path).unwrap());
    let continued = json_result(&checked(bounded(ev)).stdout);
    assert_eq!(continued["session"], result["session"]);
    assert_ne!(continued["turn"], result["turn"]);
    assert_eq!(received.recv().unwrap(), [combined, "another question"]);
    provider.join().unwrap();
}

#[test]
fn ask_with_argv_reads_context_only_when_requested() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _guard = guard(root);
    let (sent, received) = mpsc::channel();
    let provider = fixture_chat(root, 3, move |body| {
        let user = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .rfind(|m| m["role"] == "user")
            .unwrap();
        sent.send(user["content"].as_str().unwrap().to_owned())
            .unwrap();
        json!({"role":"assistant","content":"ok"})
    });
    for (args, expected) in [
        (vec!["ask", "standalone"], "standalone"),
        (vec!["ask", "--stdin=false", "standalone"], "standalone"),
        (vec!["ask", "--", "--stdin"], "--stdin"),
    ] {
        let (reader, mut writer) = std::io::pipe().unwrap();
        writer.write_all(b"unused context").unwrap();
        let mut ev = command(root);
        ev.args(args).stdin(reader);
        let output = checked(bounded(ev));
        assert_eq!(output.stdout, b"ok\n");
        assert_eq!(received.recv().unwrap(), expected);
        drop(writer);
    }
    provider.join().unwrap();
}

/// The journal of `session` as events, in order.
fn journal_events(root: &Path, session: &str) -> Vec<Value> {
    journal(root, session)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

/// Where `session`'s journal switches Plan mode, and where it holds the
/// user message `prompt`.
fn plan_and_prompt(root: &Path, session: &str, prompt: &str) -> (Vec<usize>, usize) {
    let events = journal_events(root, session);
    let plans = events
        .iter()
        .enumerate()
        .filter(|(_, event)| event["type"] == "planning")
        .map(|(at, _)| at)
        .collect();
    let input = events
        .iter()
        .position(|event| {
            event["type"] == "message"
                && event["message"]["role"] == "user"
                && event["message"]["text"] == prompt
        })
        .unwrap_or_else(|| panic!("no input {prompt:?} in {events:?}"));
    (plans, input)
}

#[test]
fn ask_plan_enters_plan_mode_before_its_input_and_prompts_stay_literal() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let server = guard(root);
    let (sent, received) = mpsc::channel();
    let provider = fixture_chat(root, 4, move |body| {
        let users: Vec<_> = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|message| message["role"] == "user")
            .map(|message| message["content"].as_str().unwrap().to_owned())
            .collect();
        sent.send(users).unwrap();
        json!({"role":"assistant","content":"ok"})
    });
    let planned = |users: &[String]| {
        users
            .iter()
            .any(|text| text.starts_with("Planning mode is on."))
    };

    // without the flag, positional and piped words are the prompt, /plan and all.
    checked(run(root, &["ask", "--", "/plan Fix issue"]));
    let users = received.recv().unwrap();
    assert_eq!(users.last().unwrap(), "/plan Fix issue");
    assert!(!planned(&users), "{users:?}");
    let literal = server.0.list().unwrap()[0].id.clone();
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(b"/plan piped words\n").unwrap();
    drop(writer);
    let mut ev = command(root);
    ev.arg("ask").stdin(reader);
    checked(bounded(ev));
    let users = received.recv().unwrap();
    assert_eq!(users.last().unwrap(), "/plan piped words");
    assert!(!planned(&users), "{users:?}");
    for session in server.0.list().unwrap() {
        let events = journal_events(root, &session.id);
        assert!(
            !events.iter().any(|event| event["type"] == "planning"),
            "{events:?}"
        );
    }

    // with it, the new session is in Plan mode before its input arrives,
    // and the first turn's model call carries the planning guidance.
    let output = checked(run(root, &["ask", "--json", "--plan", "--", "Fix issue"]));
    let result = json_result(&output.stdout);
    let session = result["session"].as_str().unwrap();
    let users = received.recv().unwrap();
    assert!(users.iter().any(|text| text == "Fix issue"), "{users:?}");
    assert!(planned(&users), "{users:?}");
    let (plans, input) = plan_and_prompt(root, session, "Fix issue");
    assert_eq!(plans.len(), 1);
    assert!(plans[0] < input, "Plan mode after the input");
    let events = journal_events(root, session);
    assert_eq!(events[plans[0]]["planning"]["enabled"], true);

    // an idle session continued with --id switches the same way.
    checked(run(
        root,
        &["ask", "--id", &literal, "--plan", "--", "Fix it"],
    ));
    let users = received.recv().unwrap();
    assert!(users.iter().any(|text| text == "Fix it"), "{users:?}");
    assert!(planned(&users), "{users:?}");
    let (plans, input) = plan_and_prompt(root, &literal, "Fix it");
    assert_eq!(plans.len(), 1);
    assert!(plans[0] < input, "Plan mode after the input");
    provider.join().unwrap();
}

#[test]
fn invalid_piped_context_is_refused_before_claiming_an_idle_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _guard = guard(root);
    let id = human_session(root);
    let prior = journal(root, &id);
    let path = root.join("context");
    for (body, diagnostic) in [
        (Vec::new(), "nonempty"),
        (" \u{3000}\n".as_bytes().to_vec(), "nonempty"),
        (vec![0xff], "UTF-8"),
        (vec![b'x'; ev_protocol::MAX_INPUT_TEXT - 1], "1 MiB"),
    ] {
        fs::write(&path, body).unwrap();
        let mut ev = command(root);
        ev.args(["ask", "--stdin", "--json", "--id", &id, "why"])
            .stdin(fs::File::open(&path).unwrap());
        let output = bounded(ev);
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(output.stdout.as_slice(), b"");
        assert!(String::from_utf8_lossy(&output.stderr).contains(diagnostic));
        assert_eq!(listed(&human(root), &id).controller, "human");
        assert_eq!(journal(root, &id), prior);
    }
}

#[test]
fn ask_json_prints_one_object_for_a_finished_turn() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "fixture answer", 1);
    let server = guard(root);
    let output = checked(run(root, &["ask", "--json", "test prompt"]));
    provider.join().unwrap();
    let id = server.0.list().unwrap().remove(0).id;
    let ends = turn_ends(root, &id);
    assert_eq!(ends.len(), 1);
    let result = json_result(&output.stdout);
    assert_eq!(
        result,
        json!({
            "session": id,
            "turn": ends[0]["id"],
            "status": "done",
            "answer": "fixture answer",
            "usage": usage_of(&ends),
        })
    );
    // the fixture's counts, under the protocol's names.
    assert_eq!(result["usage"]["input_tokens"], 11);
    assert_eq!(result["usage"]["output_tokens"], 7);
    // the session line stays where scripts already read it.
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        format!("ev: session {id}\n")
    );
}

#[test]
fn ask_json_names_a_failed_turn_and_its_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_chat(root, 1, |_| json!({"error":{"message":"fixture refused"}}));
    let server = guard(root);
    let output = run(root, &["ask", "--json", "test prompt"]);
    provider.join().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let id = server.0.list().unwrap().remove(0).id;
    let ends = turn_ends(root, &id);
    let result = json_result(&output.stdout);
    let error = result["error"].as_str().unwrap();
    assert!(error.contains("fixture refused"), "{error}");
    // the turn ended, so its answer is known: it said nothing.
    assert_eq!(
        result,
        json!({
            "session": id,
            "turn": ends[0]["id"],
            "status": "error",
            "answer": "",
            "usage": usage_of(&ends),
            "error": error,
        })
    );
    // the failure is still said where a person reads it.
    assert_eq!(stderr, format!("ev: session {id}\nev: {error}\n"));
}

/// A connection with no key ends the turn before any request, and the
/// failure names the connection and its repair.
#[test]
fn ask_json_names_the_connection_that_lacks_a_key() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    // nothing listens here: a turn that sent a request would fail another way.
    private_json(
        &root.join("home/providers.json"),
        &json!({
            "connections":[{"id":"keyless","name":"Keyless","adapter":"chat","base_url":"http://127.0.0.1:1/v1","models":["fixture-model"]}],
            "defaults":{"work":{"connection":"keyless","model":"fixture-model"}}
        }),
    );
    let server = guard(root);
    let output = run(root, &["ask", "--json", "test prompt"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    let id = server.0.list().unwrap().remove(0).id;
    let ends = turn_ends(root, &id);
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0]["reason"], "credentials");
    assert_eq!(ends[0]["connection"], "keyless");
    let error = "turn error: connection keyless has no API key; save one in the viewer's settings or with PUT /v1/providers/keyless/credentials";
    // the object has the fields it had for any failed turn.
    assert_eq!(
        json_result(&output.stdout),
        json!({
            "session": id,
            "turn": ends[0]["id"],
            "status": "error",
            "answer": "",
            "usage": usage_of(&ends),
            "error": error,
        })
    );
    assert_eq!(stderr, format!("ev: session {id}\nev: {error}\n"));
}

/// A subagent's result starts another turn of the same ask, so its answer
/// is more than one message.
#[test]
fn ask_json_joins_the_final_messages_plain_ask_prints() {
    let mut plain = String::new();
    for json in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        // the child ends only once the parent's first turn has: a result that
        // reached a working parent would arrive inside that turn.
        let released = root.join("released");
        let wait = format!("until [ -e '{}' ]; do sleep 0.05; done", released.display());
        fixture_chat(root, 5, move |body| {
            let messages = body["messages"].as_array().unwrap();
            let said = |role: &str, text: &str| {
                messages.iter().any(|message| {
                    message["role"] == role
                        && message["content"]
                            .as_str()
                            .is_some_and(|content| content.contains(text))
                })
            };
            let answered = last_message(body)["role"] == "tool";
            let content = if said("user", "CHILD") {
                if !answered {
                    return tool_call("shell", &json!({"command": wait}));
                }
                "child answer"
            } else if !answered && !said("assistant", "first answer") {
                return tool_call("subagent", &json!({"task":"CHILD task"}));
            } else if answered {
                "first answer"
            } else {
                "second answer"
            };
            json!({"role":"assistant","content":content})
        });
        let flags: &[&str] = if json { &["--json"] } else { &[] };
        let mut ask = RunningAsk::spawn(root, &[flags, &["delegate"]].concat());
        wait_until("the parent turn to end with its child running", || {
            let sessions = ask.server.0.list().unwrap();
            sessions.len() == 2
                && sessions
                    .iter()
                    .all(|listed| (listed.id == ask.session) == listed.turn.is_empty())
        });
        fs::write(&released, "").unwrap();
        let (status, stderr) = ask.finish();
        assert!(status.success(), "{stderr}");
        let mut stdout = String::new();
        ask.child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .unwrap();
        if !json {
            assert_eq!(stdout, "first answer\nsecond answer\n");
            plain = stdout;
            continue;
        }
        let ends = turn_ends(root, &ask.session);
        assert_eq!(ends.len(), 2);
        let result = json_result(stdout.as_bytes());
        assert_eq!(
            result,
            json!({
                "session": ask.session,
                "turn": ends[1]["id"],
                "status": "done",
                "answer": plain.strip_suffix('\n').unwrap(),
                "usage": usage_of(&ends),
            })
        );
        // three model calls over the two turns.
        assert_eq!(result["usage"]["input_tokens"], 33);
    }
}

#[test]
fn ask_json_with_an_id_reports_the_turn_it_ran() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let mut answers = ["first answer", "second answer"].into_iter();
    let provider = fixture_chat(
        root,
        2,
        move |_| json!({"role":"assistant","content":answers.next().unwrap()}),
    );
    let _server = guard(root);
    let first = json_result(&checked(run(root, &["ask", "--json", "first"])).stdout);
    let id = first["session"].as_str().unwrap();
    let second = checked(run(root, &["ask", "--id", &id[..8], "--json", "second"]));
    provider.join().unwrap();
    let ends = turn_ends(root, id);
    assert_eq!(ends.len(), 2);
    // the whole id, whatever prefix was given, and none of the earlier turn.
    assert_eq!(
        json_result(&second.stdout),
        json!({
            "session": id,
            "turn": ends[1]["id"],
            "status": "done",
            "answer": "second answer",
            "usage": usage_of(&ends[1..]),
        })
    );
}

#[test]
fn scripting_detach_and_wait_match_ask() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let (release, held) = mpsc::channel();
    let (started, running) = mpsc::channel();
    let mut first = true;
    let provider = fixture_chat(root, 2, move |_| {
        if !std::mem::take(&mut first) {
            started.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(15)).unwrap();
        }
        json!({"role":"assistant","content":"answer"})
    });
    let server = guard(root);
    let plain = json_result(&checked(run(root, &["ask", "--json", "first"])).stdout);
    let id = plain["session"].as_str().unwrap();
    let detached = json_result(
        &checked(run(
            root,
            &["ask", "--id", id, "--detach", "--json", "second"],
        ))
        .stdout,
    );
    assert_eq!(detached["session"], id);
    assert_ne!(detached["turn"], plain["turn"]);
    let turn = detached["turn"].as_str().unwrap();
    running.recv_timeout(Duration::from_secs(15)).unwrap();
    assert_eq!(listed(&server.0, id).turn, turn);
    release.send(()).unwrap();
    let waited = json_result(
        &checked(run(
            root,
            &["wait", "--json", "--turn", turn, "--timeout", "10", id],
        ))
        .stdout,
    );
    assert_eq!(waited["turn"], turn);
    assert_eq!(waited["session"], plain["session"]);
    for field in ["status", "answer", "usage"] {
        assert_eq!(waited[field], plain[field]);
    }
    assert_eq!(
        waited,
        json_result(&checked(run(root, &["wait", "--json", "last"])).stdout)
    );
    provider.join().unwrap();
}

#[test]
fn scripting_question_reply_releases_only_its_own_control() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let mut first = true;
    let provider = fixture_chat(root, 3, move |_| {
        if std::mem::take(&mut first) {
            return tool_call(
                "ask_async",
                &json!({"questions":[{"question":"Which build?"}]}),
            );
        }
        json!({"role":"assistant","content":"done"})
    });
    let server = guard(root);
    let ask = json_result(&checked(run(root, &["ask", "--json", "choose"])).stdout);
    let id = ask["session"].as_str().unwrap();
    let cards: Value =
        serde_json::from_slice(&checked(run(root, &["questions", "list", id])).stdout).unwrap();
    let target = root.join("target.json");
    let answers = root.join("answers.json");
    private_json(&target, &cards[0]["target"]);
    private_json(&answers, &json!([{"text":"Release"}]));
    let args = [
        "questions",
        "reply",
        "--target",
        target.to_str().unwrap(),
        "--answers",
        answers.to_str().unwrap(),
        "--operation-id",
        "0123456789abcdef0123456789abcdef",
        "--take-control",
    ];
    let human = human(root);
    human.claim(id).unwrap();
    let refusal = run(root, &args[..args.len() - 1]);
    assert_eq!(refusal.status.code(), Some(1));
    assert_eq!(listed(&server.0, id).controller, "human");
    let receipt = checked(run(root, &args));
    assert_eq!(listed(&server.0, id).controller, "");
    provider.join().unwrap();
    human.claim(id).unwrap();
    assert_eq!(checked(run(root, &args)).stdout, receipt.stdout);
    assert_eq!(listed(&server.0, id).controller, "human");
}

#[test]
fn scripting_wait_returns_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_chat(root, 1, |_| {
        tool_call(
            "ask",
            &json!({"questions":[{"question":"Which one?","options":[{"title":"a"},{"title":"b"}]}]}),
        )
    });
    let _guard = guard(root);
    let detached =
        json_result(&checked(run(root, &["ask", "--detach", "--json", "choose"])).stdout);
    let id = detached["session"].as_str().unwrap();
    let turn = detached["turn"].as_str().unwrap();
    let output = run(
        root,
        &["wait", "--json", "--turn", turn, "--timeout", "10", id],
    );
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    let result = json_result(&output.stdout);
    assert_eq!(result["status"], "question");
    assert_eq!(result["turn"], turn);
    assert!(result["question"].to_string().contains("Which one?"));
    assert!(String::from_utf8_lossy(&output.stderr).contains(&format!("ev resume {id}")));
    for args in [
        vec!["sessions", "--json", "--status", "question", &id[..8]],
        vec!["sessions", "--json", "--status", "question"],
    ] {
        let listing: Vec<Value> =
            serde_json::from_slice(&checked(run(root, &args)).stdout).unwrap();
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0]["id"], id);
        assert_eq!(listing[0]["turn"], turn);
        assert_eq!(listing[0]["question"], result["question"]);
        assert_eq!(listing[0].get("started"), Some(&Value::Null));
        assert!(listing[0]["updated"].is_string());
    }
    provider.join().unwrap();
}

#[test]
fn scripting_interrupt_ends_ask_and_idle_interrupt_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let requests = silent_provider(dir.path());
    let mut ask = RunningAsk::spawn(dir.path(), &["--json", "test prompt"]);
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    let id = ask.session.clone();
    let interrupted = checked(run(dir.path(), &["interrupt", "--json", &id]));
    let interrupted = json_result(&interrupted.stdout);
    let (status, stderr) = ask.finish();
    assert_eq!(status.code(), Some(1), "{stderr}");
    let mut stdout = Vec::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let result = json_result(&stdout);
    assert_eq!(result["status"], "interrupted");
    assert_eq!(interrupted["turn"], result["turn"]);
    let idle = json_result(&checked(run(dir.path(), &["interrupt", "--json", "last"])).stdout);
    assert_eq!(idle, json!({"session":id,"status":"idle"}));
    let stop = run(dir.path(), &["stop", &id]);
    assert_eq!(stop.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&stop.stderr).contains(&format!("ev interrupt {id}")));
}

#[test]
fn scripting_wait_times_out_without_taking_control() {
    let dir = tempfile::tempdir().unwrap();
    let requests = silent_provider(dir.path());
    let mut ask = RunningAsk::start(dir.path(), &requests);
    let before = listed(&ask.server.0, &ask.session);
    let output = run(
        dir.path(),
        &["wait", "--timeout", "0.1", "--json", &ask.session],
    );
    assert_eq!(output.status.code(), Some(5), "{output:?}");
    let result = json_result(&output.stdout);
    assert_eq!(result["status"], "timeout");
    assert_eq!(result["turn"], before.turn);
    assert!(String::from_utf8_lossy(&output.stderr).contains("still running"));
    let after = listed(&ask.server.0, &ask.session);
    assert_eq!(after.turn, before.turn);
    assert_eq!(after.controller, before.controller);
    ask.child.kill().unwrap();
    ask.finish();
}

fn spawn_waiter(root: &Path, client: &ev_client::Client, before: &ev_client::SessionInfo) -> Child {
    let mut child = command(root)
        .args([
            "wait",
            "--json",
            "--timeout",
            "15",
            "--turn",
            &before.turn,
            &before.id,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("wait subscribes before steer", || {
        child.try_wait().unwrap().is_some() || listed(client, &before.id).watchers > before.watchers
    });
    child
}

#[test]
fn ask_and_wait_report_provider_retry_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let (started, running) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let mut first = true;
    let provider = fixture_chat(root, 2, move |_| {
        if std::mem::take(&mut first) {
            started.send(()).unwrap();
            held.recv_timeout(Duration::from_secs(15)).unwrap();
            json!({"error":{"code":"rate_limit_exceeded","message":"private provider body fixture-secret"}})
        } else {
            json!({"role":"assistant","content":"the answer"})
        }
    });
    let mut ask = RunningAsk::spawn(root, &["--json", "test prompt"]);
    running.recv_timeout(Duration::from_secs(15)).unwrap();
    let before = listed(&ask.server.0, &ask.session);
    let waiter = spawn_waiter(root, &ask.server.0, &before);
    release.send(()).unwrap();
    let (status, stderr) = ask.finish();
    assert!(status.success(), "{stderr}");
    let mut stdout = Vec::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let output = checked(waiter.wait_with_output().unwrap());
    assert_eq!(json_result(&stdout), json_result(&output.stdout));
    assert_eq!(json_result(&stdout)["answer"], "the answer");
    for stderr in [stderr, String::from_utf8(output.stderr).unwrap()] {
        let lines: Vec<_> = stderr
            .lines()
            .filter(|line| line.contains("429 rate limited"))
            .collect();
        assert_eq!(lines.len(), 1, "{stderr}");
        assert!(
            lines[0].starts_with("ev: 429 rate limited, attempt 2 of "),
            "{stderr}"
        );
        assert!(lines[0].ends_with(" in 2 s"), "{stderr}");
        assert!(!stderr.contains("private provider body"), "{stderr}");
        assert!(!stderr.contains("fixture-secret"), "{stderr}");
    }
    let events = journal_events(root, &ask.session);
    let call = events
        .iter()
        .find_map(|event| event["message"].get("call"))
        .expect("model call recorded in the journal");
    assert_eq!(call["retries"], 1, "{call}");
    assert!(call["retry_wait_ms"].as_u64().unwrap() >= 2_000, "{call}");
    provider.join().unwrap();
}

#[test]
fn steer_takes_control_without_ending_the_waiting_ask() {
    for json in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let (release, held) = mpsc::channel();
        let (started, running) = mpsc::channel();
        let mut first = true;
        let provider =
            fixture_chat(root, 2, move |body| {
                if std::mem::take(&mut first) {
                    started.send(()).unwrap();
                    held.recv_timeout(Duration::from_secs(35)).unwrap();
                    return tool_call("shell", &json!({"command":"pwd"}));
                }
                let expected = if json {
                    "second instruction\n\ncontext"
                } else {
                    "second instruction"
                };
                assert!(
                    body["messages"].as_array().unwrap().iter().any(|message| {
                        message["role"] == "user" && message["content"] == expected
                    }),
                    "{body}"
                );
                json!({"role":"assistant","content":"final answer"})
            });
        let mut flags = vec!["first instruction"];
        if json {
            flags.insert(0, "--json");
        }
        let mut ask = RunningAsk::spawn(root, &flags);
        running.recv_timeout(Duration::from_secs(15)).unwrap();
        let before = listed(&ask.server.0, &ask.session);
        assert_ne!(before.turn, "");
        let waiter = spawn_waiter(root, &ask.server.0, &before);
        let steered = if json {
            let (reader, mut writer) = std::io::pipe().unwrap();
            writer.write_all(b"context\n").unwrap();
            drop(writer);
            let mut ev = command(root);
            ev.stdin(reader)
                .args(["steer", "--stdin", "--json", "last", "second instruction"]);
            checked(bounded(ev))
        } else {
            checked(run(
                root,
                &["steer", &ask.session[..8], "second instruction"],
            ))
        };
        if json {
            assert_eq!(
                json_result(&steered.stdout),
                json!({"session":ask.session,"turn":before.turn})
            );
        } else {
            assert_eq!(
                String::from_utf8_lossy(&steered.stdout),
                format!("ev: steered {}\n", ask.session)
            );
        }
        let after = listed(&ask.server.0, &ask.session);
        assert_ne!(before.controller, "");
        assert_eq!(after.controller, "");
        assert_eq!(before.turn, after.turn);
        assert!(ask.child.try_wait().unwrap().is_none());
        release.send(()).unwrap();
        let (status, stderr) = ask.finish();
        assert!(status.success(), "{stderr}");
        provider.join().unwrap();
        let mut stdout = Vec::new();
        ask.child
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut stdout)
            .unwrap();
        let ends = turn_ends(root, &ask.session);
        assert_eq!(ends.len(), 1);
        let output = checked(waiter.wait_with_output().unwrap());
        assert_eq!(
            json_result(&output.stdout),
            json!({
                "session":ask.session,"turn":before.turn,"status":"done",
                "answer":"final answer","usage":usage_of(&ends),
            })
        );
        if json {
            assert_eq!(
                json_result(&stdout),
                json!({
                    "session":ask.session,"turn":before.turn,"status":"done",
                    "answer":"final answer","usage":usage_of(&ends),
                })
            );
        } else {
            assert_eq!(stdout, b"final answer\n");
        }
    }
}

#[test]
fn steer_on_an_idle_session_suggests_ask() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let id = "0123456789abcdef0123456789abcdef";
    local_home(root);
    let (listener, info, sessions) = fixture_server(root, id);
    let row = serde_json::from_str::<Vec<Value>>(&sessions)
        .unwrap()
        .remove(0);
    let server = close_fixture(
        listener,
        info,
        vec![(format!("GET /v1/sessions/{id}"), "200 OK", row)],
        None,
    );
    let output = run(root, &["steer", id, "second instruction"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("idle")
            && stderr.contains(&format!("ev ask --id {id} \"second instruction\"")),
        "{stderr}"
    );
    drop(std::os::unix::net::UnixStream::connect(root.join("state/ev.sock")).unwrap());
    assert_eq!(server.join().unwrap(), 0);
}

/// The session exists, so the refusal is an object a script can act on.
#[test]
fn ask_json_names_a_session_that_is_not_idle() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let requests = silent_provider(root);
    let id = human_session(root);
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    submit(&client, &id, "first");
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    let refused = run(root, &["ask", "--json", "--id", &id, "second"]);
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    let error = format!(
        "the session's status is running; ev ask --id needs it idle; ev resume {id} shows it"
    );
    assert_eq!(
        json_result(&refused.stdout),
        json!({"session": id, "status": "busy", "error": error})
    );
    assert_eq!(stderr, format!("ev: {error}\n"));
    assert_eq!(listed(&client, &id).controller, "human");
}

/// A refusal that is no turn's end has ev's own word, and the session.
#[test]
fn ask_json_names_a_change_the_server_refused() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let _requests = silent_provider(root);
    let id = human_session(root);
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    let refused = run(
        root,
        &["ask", "--json", "--id", &id, "--provider", "nope", "hi"],
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert_eq!(refused.status.code(), Some(1), "{stderr}");
    let result = json_result(&refused.stdout);
    let error = result["error"].as_str().unwrap();
    assert!(error.contains("unknown provider \"nope\""), "{error}");
    assert_eq!(
        result,
        json!({"session": id, "status": "failed", "error": error})
    );
    assert_eq!(stderr, format!("ev: {error}\n"));
}

/// The answer that follows is another input's, so the object ends with
/// what this one had.
#[test]
fn ask_json_names_an_input_that_took_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut ask = ask_waiting_on_a_subagent(root, &["--json"]);
    let client = human(root);
    client.claim(&ask.session).unwrap();
    submit(&client, &ask.session, "from a person");
    let (status, stderr) = ask.finish();
    assert_eq!(status.code(), Some(1), "{stderr}");
    let mut stdout = Vec::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    // the person's turn may have ended since; the ask's own is the first.
    let ends = turn_ends(root, &ask.session);
    let error = format!(
        "another input reached the session; ev resume {} shows it",
        ask.session
    );
    assert_eq!(
        json_result(&stdout),
        json!({
            "session": ask.session,
            "turn": ends[0]["id"],
            "status": "superseded",
            "answer": "parent answer",
            "usage": usage_of(&ends[..1]),
            "error": error,
        })
    );
    assert!(stderr.ends_with(&format!("ev: {error}\n")), "{stderr}");
}

/// With no session there is nothing for an object to name.
#[test]
fn ask_json_fails_plainly_before_a_session_exists() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _server = guard(root);
    for (args, code, said) in [
        (&["ask", "--json"][..], 2, "ask requires a prompt"),
        (
            &["ask", "--json=maybe", "hi"],
            2,
            "--json requires true or false",
        ),
        (
            &["ask", "--json", "--id", "0000", "hi"],
            1,
            "no session \"0000\"",
        ),
        (
            &["ask", "--json", "--cwd", "missing", "hi"],
            1,
            "--cwd missing",
        ),
    ] {
        let output = run(root, args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{args:?}: {stderr}");
        assert!(stderr.contains(said), "{args:?}: {stderr}");
        assert_eq!(String::from_utf8_lossy(&output.stdout), "", "{args:?}");
    }
}

/// What scripts already parse: the answer alone on stdout, and the session
/// and a failure on stderr.
#[test]
fn ask_without_json_writes_what_it_always_did() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let mut replies = [
        json!({"role":"assistant","content":"fixture answer"}),
        json!({"error":{"message":"fixture refused"}}),
    ]
    .into_iter();
    let provider = fixture_chat(root, 2, move |_| replies.next().unwrap());
    let server = guard(root);
    // the session an ask named first, which the server must know.
    let session = |output: &Output| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let id = stderr.lines().next().unwrap_or_default();
        let id = id.strip_prefix("ev: session ").unwrap().to_owned();
        assert!(
            server
                .0
                .list()
                .unwrap()
                .iter()
                .any(|listed| listed.id == id)
        );
        id
    };

    // the flag turned off is the flag left out.
    let done = run(root, &["ask", "--json=false", "test prompt"]);
    let id = session(&done);
    assert_eq!(done.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&done.stdout), "fixture answer\n");
    assert_eq!(
        String::from_utf8_lossy(&done.stderr),
        format!("ev: session {id}\n")
    );

    let failed = run(root, &["ask", "test prompt"]);
    provider.join().unwrap();
    let id = session(&failed);
    let end = turn_ends(root, &id).remove(0);
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&failed.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&failed.stderr),
        format!(
            "ev: session {id}\nev: turn error: {}\n",
            end["error"].as_str().unwrap()
        )
    );
}

#[test]
fn a_signalled_ask_json_still_prints_its_object() {
    let dir = tempfile::tempdir().unwrap();
    let requests = silent_provider(dir.path());
    let mut ask = RunningAsk::spawn(dir.path(), &["--json", "test prompt"]);
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    rustix::process::kill_process(Pid::from_child(&ask.child), Signal::TERM).unwrap();
    let (status, stderr) = ask.finish();
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()), "{stderr}");
    let mut stdout = Vec::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let result = json_result(&stdout);
    assert_eq!(result["session"], ask.session.as_str());
    assert_eq!(result["status"], "signal");
    let error = result["error"].as_str().unwrap();
    assert!(
        error.contains(&format!("ev resume {}", ask.session)),
        "{error}"
    );
    assert_eq!(stderr, format!("ev: {error}\n"));
}

/// The socket of the state under `root` for a server that is not ev's, and
/// what it answers the info and sessions routes with: the build of this
/// ev, and `session` idle.
fn fixture_server(
    root: &Path,
    session: &str,
) -> (std::os::unix::net::UnixListener, String, String) {
    fs::create_dir(root.join("state")).unwrap();
    let listener = std::os::unix::net::UnixListener::bind(root.join("state/ev.sock")).unwrap();
    // its own build, or ev would replace the server with one of its own.
    let version = checked(run(root, &["version"])).stdout;
    let build = String::from_utf8(version).unwrap();
    let build = build.trim().strip_prefix("ev ").unwrap();
    let info = json!({"api": ev_protocol::API, "build": build, "capabilities":[ev_protocol::SESSION_INPUTS_CAPABILITY]}).to_string();
    let sessions = json!([{
        "id": session, "cwd": "/", "status": "idle", "updated": "2026-11-13T00:00:00Z",
        "incarnation": "selected",
    }])
    .to_string();
    (listener, info, sessions)
}

/// Serves the scripted session requests in order, ignoring build checks.
fn close_fixture(
    listener: std::os::unix::net::UnixListener,
    info: String,
    replies: Vec<(String, &'static str, Value)>,
    hold_receipt: Option<mpsc::Receiver<()>>,
) -> std::thread::JoinHandle<usize> {
    std::thread::spawn(move || {
        let mut replies = replies.into_iter();
        for socket in listener.incoming() {
            let mut reader = BufReader::new(socket.unwrap());
            let mut request = String::new();
            if reader.read_line(&mut request).unwrap() == 0 {
                break; // the executable has exited
            }
            let mut size = 0;
            for header in (&mut reader)
                .lines()
                .map_while(Result::ok)
                .take_while(|h| !h.is_empty())
            {
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    size = value.trim().parse().unwrap();
                }
            }
            std::io::copy(&mut (&mut reader).take(size), &mut std::io::sink()).unwrap();
            let (status, body) = if request.starts_with("GET /v1/info ") {
                ("200 OK", info.clone())
            } else {
                let (expected, status, body) = replies.next().expect("unexpected session request");
                assert_eq!(request.trim_end(), format!("{expected} HTTP/1.1"));
                if replies.len() == 0
                    && let Some(finished) = &hold_receipt
                {
                    // keep the last GET unanswered until close exits; a slow client
                    // instead receives the valid receipt and fails the output check.
                    let start = Instant::now();
                    if finished.recv_timeout(Duration::from_secs(8)).is_ok() {
                        eprintln!("held receipt GET to close exit: {:?}", start.elapsed());
                        continue;
                    }
                }
                (status, body.to_string())
            };
            write!(
                reader.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        replies.len()
    })
}

fn expected_close_message(id: &str, disposition: &str) -> String {
    if disposition.is_empty() {
        format!("ev: closed {id}\n")
    } else {
        format!("ev: closed {id}\nev: {disposition}\n")
    }
}

#[test]
fn close_never_retries_retired_cleanup_by_id_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let id = "0123456789abcdef0123456789abcdef";
    let (listener, info, sessions) = fixture_server(root, id);
    let mut row = serde_json::from_str::<Vec<Value>>(&sessions)
        .unwrap()
        .remove(0);
    row["status"] = json!("closed");
    row["volume"] = json!({"handle":id});
    row["archive"] = json!({"complete":false,"keep_workspace":false,"volume_cleanup":"retired"});
    let route = format!("/v1/sessions/{id}");
    let replies = vec![
        (format!("GET {route}"), "200 OK", row),
        (
            format!("DELETE {route}/incarnations/selected/archive/workspace"),
            "404 Not Found",
            json!({"error":"unknown route"}),
        ),
    ];
    let server = close_fixture(listener, info, replies, None);
    let output = run(root, &["close", id]);
    drop(std::os::unix::net::UnixStream::connect(root.join("state/ev.sock")).unwrap());
    assert_eq!(server.join().unwrap(), 0);
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(
        message.contains("could not confirm workspace cleanup"),
        "{message}"
    );
    assert!(!message.contains("ev: closed"));
}

#[test]
fn close_replay_requires_the_same_complete_receipt() {
    let id = "0123456789abcdef0123456789abcdef";
    for case in [
        "replaced",
        "wrong id",
        "open",
        "missing",
        "incomplete",
        "changed choice",
        "absent",
        "conflicting phase",
        "no selected receipt",
        "changed volume",
        "missing volume",
        "removed without a volume",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let (listener, info, sessions) = fixture_server(root, id);
        let mut row = serde_json::from_str::<Vec<Value>>(&sessions)
            .unwrap()
            .remove(0);
        row["status"] = json!("closed");
        row["volume"] = json!({"handle":id});
        row["archive"] = json!({"complete":true,"keep_workspace":true});
        if case == "no selected receipt" {
            row["archive"] = Value::Null;
        }
        if case == "conflicting phase" {
            row["archive"]["volume_cleanup"] = json!("reclaimed");
        }
        // a receipt for a removed workspace, so only the volume can be wrong.
        if case.ends_with("volume") {
            row["archive"] =
                json!({"complete":true,"keep_workspace":false,"volume_cleanup":"reclaimed"});
        }
        if case == "removed without a volume" {
            row["volume"] = Value::Null;
        }
        let mut exact = row.clone();
        match case {
            "replaced" => exact["incarnation"] = json!("replacement"),
            "wrong id" => exact["id"] = json!("fedcba9876543210fedcba9876543210"),
            "open" => exact["status"] = json!("idle"),
            "missing" => exact["archive"] = Value::Null,
            "incomplete" => exact["archive"]["complete"] = json!(false),
            "changed choice" => exact["archive"]["keep_workspace"] = json!(false),
            "changed volume" => {
                exact["volume"]["handle"] = json!("fedcba9876543210fedcba9876543210");
            }
            "missing volume" => exact["volume"] = Value::Null,
            _ => {}
        }
        let get = format!("GET /v1/sessions/{id}");
        let mut replies = vec![(get.clone(), "200 OK", row)];
        if case != "no selected receipt" {
            replies.push(if case == "absent" {
                (get, "404 Not Found", json!({"error":"not found"}))
            } else {
                (get, "200 OK", exact)
            });
        }
        let server = close_fixture(listener, info, replies, None);
        let output = run(root, &["close", "--remote", "local", id]);
        drop(std::os::unix::net::UnixStream::connect(root.join("state/ev.sock")).unwrap());
        assert_eq!(server.join().unwrap(), 0, "{case}");
        assert!(!output.status.success(), "{case}");
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("ev: closed"),
            "{case}"
        );
    }
}

#[test]
fn close_reports_only_the_exact_archived_workspace_disposition() {
    const GONE: &str = "archive retains conversation history, not the owned workspace";
    const HISTORICAL: &str = "archive does not record removal of the owned workspace";
    const PENDING: &str = "owned workspace cleanup is incomplete";
    const UNKNOWN: &str = "owned workspace cleanup could not be verified";
    let id = "0123456789abcdef0123456789abcdef";
    for (case, phase, complete, expected) in [
        ("historical", None, true, HISTORICAL),
        ("kept", None, true, HISTORICAL),
        ("reclaimed", Some("reclaimed"), true, GONE),
        ("absent", Some("absent"), true, GONE),
        ("pending", Some("pending"), false, PENDING),
        ("retired", Some("retired"), false, PENDING),
        ("unfinished", Some("reclaimed"), false, UNKNOWN),
        ("future", Some("future"), true, UNKNOWN),
        ("missing", None, false, UNKNOWN),
        ("replaced", Some("reclaimed"), true, UNKNOWN),
        ("wrong status", Some("reclaimed"), true, UNKNOWN),
        ("wrong id", Some("reclaimed"), true, UNKNOWN),
        ("held receipt", Some("reclaimed"), true, UNKNOWN),
        ("not found", None, false, UNKNOWN),
        ("existing directory", None, true, ""),
        ("refused", Some("pending"), false, ""),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let (listener, info, sessions) = fixture_server(root, id);
        let owned = case != "existing directory";
        let mut row = serde_json::from_str::<Vec<Value>>(&sessions)
            .unwrap()
            .remove(0);
        if owned {
            row["volume"] = json!({"handle":id});
        }
        let mut closed = row.clone();
        closed["status"] = json!("closed");
        if case != "missing" {
            closed["archive"] = json!({"complete":complete,"keep_workspace":case == "kept"});
            if let Some(phase) = phase {
                closed["archive"]["volume_cleanup"] = json!(phase);
            }
        }
        match case {
            "replaced" => closed["incarnation"] = json!("replacement"),
            "wrong status" => closed["status"] = json!("idle"),
            "wrong id" => closed["id"] = json!("fedcba9876543210fedcba9876543210"),
            _ => {}
        }
        let replay = matches!(case, "historical" | "kept");
        if replay {
            row = closed.clone();
        }
        let route = format!("/v1/sessions/{id}");
        let mut replies = vec![(format!("GET {route}"), "200 OK", row)];
        let (status, body) = if case == "refused" {
            (
                "503 Service Unavailable",
                json!({"code":"unavailable","reason":"archive_closed","error":"Session closed; archive cleanup incomplete"}),
            )
        } else {
            ("200 OK", json!({}))
        };
        if !replay {
            replies.push((format!("POST {route}/commands"), "200 OK", json!({"seq":1})));
            replies.push((format!("PUT {route}/archive"), status, body));
        }
        if owned && case != "refused" {
            let (status, body) = if case == "not found" {
                ("404 Not Found", json!({"error":"not found"}))
            } else {
                ("200 OK", closed)
            };
            replies.push((format!("GET {route}"), status, body));
        }
        let (finished, hold) = mpsc::channel();
        let server = close_fixture(
            listener,
            info,
            replies,
            (case == "held receipt").then_some(hold),
        );
        let output = run(root, &["close", id]);
        if case == "held receipt" {
            finished.send(()).unwrap();
        }
        drop(std::os::unix::net::UnixStream::connect(root.join("state/ev.sock")).unwrap());
        let remaining = server.join().unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        if case == "refused" {
            assert!(!output.status.success());
            assert!(stderr.contains("archive cleanup incomplete"), "{stderr}");
            assert!(!stderr.contains("ev: closed"));
        } else {
            assert!(output.status.success(), "{case}: {stderr}");
            assert_eq!(stderr, expected_close_message(id, expected), "{case}");
        }
        assert_eq!(remaining, 0, "{case}");
    }
}

/// A server on the socket of the state under `root` that lists `session`
/// as idle and never answers a command; it reports the type of each one it
/// holds.
fn holding_server(root: &Path, session: &str) -> mpsc::Receiver<String> {
    let (listener, info, sessions) = fixture_server(root, session);
    let exact = format!("GET /v1/sessions/{session} ");
    let row = serde_json::from_str::<Vec<Value>>(&sessions)
        .unwrap()
        .remove(0)
        .to_string();
    let mut busy: Vec<Value> = serde_json::from_str(&sessions).unwrap();
    busy[0]["status"] = json!("running");
    busy[0]["turn"] = json!("other-turn");
    let busy = serde_json::to_string(&busy).unwrap();
    let (held, commands) = mpsc::channel();
    std::thread::spawn(move || {
        let mut kept = Vec::new();
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let body = if request.starts_with("GET /v1/info ") {
                &info
            } else if request.starts_with(&exact) {
                &row
            } else if request.starts_with("GET /v1/sessions ") {
                if kept.is_empty() { &sessions } else { &busy }
            } else {
                let mut size = 0;
                let mut header = String::new();
                while header != "\r\n" {
                    header.clear();
                    reader.read_line(&mut header).unwrap();
                    let (name, value) = header.split_once(':').unwrap_or_default();
                    if name.eq_ignore_ascii_case("content-length") {
                        size = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; size];
                reader.read_exact(&mut body).unwrap();
                let command: Value = serde_json::from_slice(&body).unwrap();
                kept.push(socket);
                let _ = held.send(command["type"].as_str().unwrap().to_owned());
                continue;
            };
            let mut header = String::new();
            while header != "\r\n" {
                header.clear();
                reader.read_line(&mut header).unwrap();
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    commands
}

/// The session is known, so a signal while its settings change is still
/// on its way must leave the object, not an empty stdout. Plain ask owes
/// nothing there, and ends as the signal ends any process.
#[test]
fn a_signal_before_the_turn_leaves_ask_json_its_object() {
    for json in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let id = "0123456789abcdef0123456789abcdef";
        let commands = holding_server(root, id);
        let flags: &[&str] = if json { &["--json"] } else { &[] };
        let mut ask = command(root)
            .arg("ask")
            .args(flags)
            .args(["--id", id, "--effort", "high", "hi"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        commands.recv_timeout(Duration::from_secs(15)).unwrap();
        rustix::process::kill_process(Pid::from_child(&ask), Signal::TERM).unwrap();
        let status = exit_of_signalled(&mut ask);
        let output = ask.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(status.signal(), Some(Signal::TERM.as_raw()), "{stderr}");
        if !json {
            assert_eq!(String::from_utf8_lossy(&output.stdout), "");
            assert_eq!(stderr, "");
            continue;
        }
        let error = format!("input was not submitted; ev resume {id} continues the session");
        assert_eq!(
            json_result(&output.stdout),
            json!({"session": id, "status": "signal", "error": error})
        );
        assert_eq!(stderr, format!("ev: {error}\n"));
    }
}

/// A signal during replay cannot interrupt work that started after selection.
#[test]
fn a_signal_during_replay_does_not_interrupt_other_work() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let id = "0123456789abcdef0123456789abcdef";
    let commands = holding_server(root, id);
    let mut ask = command(root)
        .args(["ask", "--json", "--id", id, "hi"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    commands.recv_timeout(Duration::from_secs(15)).unwrap();
    rustix::process::kill_process(Pid::from_child(&ask), Signal::INT).unwrap();
    let status = exit_of_signalled(&mut ask);
    let output = ask.wait_with_output().unwrap();
    assert_eq!(status.signal(), Some(Signal::INT.as_raw()));
    assert!(
        json_result(&output.stdout)["error"]
            .as_str()
            .unwrap()
            .contains("input was not submitted")
    );
    assert!(
        commands.try_iter().all(|sent| sent == "control.release"),
        "the watcher sent another command"
    );
}

/// The object goes out first, so a stderr that takes nothing more does
/// not cost a script its result.
#[test]
fn a_signalled_ask_json_prints_its_object_past_a_full_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let requests = silent_provider(root);
    let _guard = guard(root);
    let (reader, mut writer) = std::io::pipe().unwrap();
    let mut ask = command(root)
        .args(["ask", "--json", "test prompt"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(writer.try_clone().unwrap())
        .spawn()
        .unwrap();
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    // ends with the reader, once the write blocked for good.
    std::thread::spawn(move || while writer.write_all(&[0; 4096]).is_ok() {});
    std::thread::sleep(Duration::from_millis(200));
    rustix::process::kill_process(Pid::from_child(&ask), Signal::TERM).unwrap();
    assert_eq!(
        exit_of_signalled(&mut ask).signal(),
        Some(Signal::TERM.as_raw())
    );
    let mut stdout = Vec::new();
    ask.stdout.take().unwrap().read_to_end(&mut stdout).unwrap();
    assert_eq!(json_result(&stdout)["status"], "signal");
    drop(reader);
}

/// What the turns before the signal left is the watcher's to print too.
#[test]
fn a_signal_in_the_delegation_wait_keeps_the_answer_in_the_object() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut ask = ask_waiting_on_a_subagent(root, &["--json"]);
    rustix::process::kill_process(Pid::from_child(&ask.child), Signal::TERM).unwrap();
    let (status, stderr) = ask.finish();
    assert_eq!(status.signal(), Some(Signal::TERM.as_raw()), "{stderr}");
    let mut stdout = Vec::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let ends = turn_ends(root, &ask.session);
    assert_eq!(ends.len(), 1);
    // a line of the child's activity can come after the signal's own lines.
    let said = stderr.find("ev: no turn is running").unwrap();
    let own: Vec<_> = stderr[said..]
        .lines()
        .take_while(|line| line.starts_with("ev: "))
        .collect();
    let own = own.join("\n");
    let error = own.strip_prefix("ev: ").unwrap();
    assert!(error.contains("subagents still running: 1"), "{error}");
    assert_eq!(
        json_result(&stdout),
        json!({
            "session": ask.session,
            "turn": ends[0]["id"],
            "status": "signal",
            "answer": "parent answer",
            "usage": usage_of(&ends),
            "error": error,
        })
    );
}

/// `ev ask --json` in a turn, with the server it follows killed.
fn ask_json_without_its_server(root: &Path) -> RunningAsk {
    let requests = silent_provider(root);
    let mut server = command(root)
        .arg("serve")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let inspector = human(root);
    wait_until("the server to start", || inspector.info().is_ok());
    let ask = RunningAsk::spawn(root, &["--json", "test prompt"]);
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    rustix::process::kill_process(Pid::from_child(&server), Signal::KILL).unwrap();
    exit_of_signalled(&mut server);
    ask
}

/// The server that comes back ends the turn it lost, and the object says so.
#[test]
fn ask_json_reports_a_turn_cut_by_a_lost_server() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut ask = ask_json_without_its_server(root);
    // the ask starts no server; this does, and its recovery ends the turn.
    checked(command(root).arg("sessions").output().unwrap());
    let (status, stderr) = ask.finish();
    assert_eq!(status.code(), Some(1), "{stderr}");
    let mut stdout = Vec::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let ends = turn_ends(root, &ask.session);
    // the outage is why the message names the way back.
    let error = format!(
        "turn interrupted: {}; ev resume {} continues the session",
        ends[0]["error"].as_str().unwrap(),
        ask.session
    );
    assert_eq!(
        json_result(&stdout),
        json!({
            "session": ask.session,
            "turn": ends[0]["id"],
            "status": "interrupted",
            "answer": "",
            "usage": usage_of(&ends),
            "error": error,
        })
    );
    assert!(stderr.ends_with(&format!("ev: {error}\n")), "{stderr}");
}

/// With no server coming back, no turn's end is known: only the session
/// and the loss.
#[test]
#[ignore = "waits out the 30 s bound; a_server_that_stays_gone_ends_the_turn_within_the_bound covers the status"]
fn ask_json_names_a_server_that_stayed_gone() {
    let dir = tempfile::tempdir().unwrap();
    let mut ask = ask_json_without_its_server(dir.path());
    let until = Instant::now() + Duration::from_secs(45);
    while ask.child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < until, "the ask never gave up");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (status, stderr) = ask.finish();
    assert_eq!(status.code(), Some(1), "{stderr}");
    let mut stdout = Vec::new();
    ask.child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let result = json_result(&stdout);
    let error = result["error"].as_str().unwrap();
    assert!(error.contains("stayed unreachable for 30s"), "{error}");
    assert_eq!(
        result,
        json!({"session": ask.session, "status": "lost", "error": error})
    );
    assert!(stderr.ends_with(&format!("ev: {error}\n")), "{stderr}");
}

/// A forwarder from `listener` to `target` that, once `cut` is set, closes
/// what it carries and whatever arrives, as a lost network looks to a client.
fn cuttable_proxy(listener: TcpListener, target: SocketAddr, cut: Arc<AtomicBool>) {
    let carried = Arc::new(Mutex::new(Vec::<TcpStream>::new()));
    let closer = carried.clone();
    let watched = cut.clone();
    std::thread::spawn(move || {
        loop {
            if watched.load(Ordering::Relaxed) {
                for stream in closer.lock().unwrap().drain(..) {
                    let _ = stream.shutdown(Shutdown::Both);
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    std::thread::spawn(move || {
        for client in listener.incoming().map(Result::unwrap) {
            if cut.load(Ordering::Relaxed) {
                continue;
            }
            let server = TcpStream::connect(target).unwrap();
            let mut pipes = carried.lock().unwrap();
            for (mut from, mut to) in [
                (client.try_clone().unwrap(), server.try_clone().unwrap()),
                (server.try_clone().unwrap(), client.try_clone().unwrap()),
            ] {
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut from, &mut to);
                    let _ = to.shutdown(Shutdown::Write);
                });
            }
            pipes.extend([client, server]);
        }
    });
}

#[test]
fn pair_requires_opt_in_to_write_a_qr_to_a_pipe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let state = root.join("state");
    fs::create_dir(&state).unwrap();
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(state.join("server-token"))
        .unwrap();
    let token = "synthetic-pair-token+&=%";
    writeln!(file, "{token}").unwrap();
    let server = guard(root);
    let mut serve = command(root)
        .args(["serve", "--listen", "127.0.0.1:0"])
        .spawn()
        .unwrap();
    wait_until("the local server to answer", || server.0.info().is_ok());

    let args = ["pair", "--address", "phone.test:7448"];
    let refused = run(root, &args);
    assert!(
        !refused.status.success(),
        "pair wrote to a pipe without opt-in"
    );
    assert_eq!(refused.stdout, [] as [u8; 0]);
    let stderr = String::from_utf8(refused.stderr).unwrap();
    assert!(stderr.contains("--allow-redirected-qr"));
    assert!(!stderr.contains(token));

    let output = checked(run(root, &[&args[..], &["--allow-redirected-qr"]].concat()));
    let qr = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(qr.contains('▀') && qr.contains('▄'));
    assert!(!qr.contains("http://phone.test:7448"));
    assert!(!qr.contains("Keep this code private"));
    assert!(
        stderr
            .contains("Scanning this code will send this server's token to http://phone.test:7448")
    );
    assert!(stderr.contains("Keep this code private"));
    assert!(stderr.contains("Plain HTTP is unencrypted off a tailnet"));
    assert!(!stderr.contains(token));
    assert!(!qr.contains(token));
    server.0.shutdown().unwrap();
    assert!(serve.wait().unwrap().success());
}

#[test]
fn serve_keeps_tcp_up_when_discovery_settings_cannot_be_read() {
    for malformed in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("home")).unwrap();
        let settings = root.join("home/settings.json");
        if malformed {
            fs::write(&settings, "{").unwrap();
        } else {
            fs::create_dir(&settings).unwrap();
        }
        let server = guard(root);
        let mut serve = command(root)
            .args(["serve", "--listen", "0.0.0.0:0", "--tailscale=false"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_until("the local server to answer", || {
            if serve.try_wait().unwrap().is_some() {
                let mut stderr = String::new();
                serve
                    .stderr
                    .take()
                    .unwrap()
                    .read_to_string(&mut stderr)
                    .unwrap();
                panic!("serve exited during startup: {stderr}");
            }
            server.0.info().is_ok()
        });
        let target = server.0.local_pairing_for_override().unwrap().unwrap();
        let (_, port) = target.address.rsplit_once(':').unwrap();
        let remote =
            Client::remote(&format!("http://127.0.0.1:{port}"), &target.token, "test").unwrap();
        assert_eq!(remote.info().unwrap().api, ev_protocol::API);
        server.0.shutdown().unwrap();
        let output = checked(serve.wait_with_output().unwrap());
        assert!(String::from_utf8_lossy(&output.stderr).contains("mDNS advertisement disabled"));
    }
}

#[test]
fn pair_uses_the_running_listener_and_saved_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let server = guard(root);
    let mut serve = command(root)
        .args(["serve", "--listen", "127.0.0.1:0"])
        .spawn()
        .unwrap();
    wait_until("the local server to answer", || server.0.info().is_ok());
    let target = server.0.local_pairing().unwrap().unwrap();
    assert!(target.address.starts_with("http://127.0.0.1:"));
    assert!(!target.address.ends_with(":0"));
    assert_eq!(target.token, "");
    let token = fs::read_to_string(root.join("state/server-token")).unwrap();

    let refused = run(root, &["pair"]);
    assert!(!refused.status.success());
    assert_eq!(refused.stdout, [] as [u8; 0]);
    let error = String::from_utf8(refused.stderr).unwrap();
    assert!(error.contains("listens on loopback only"));
    assert!(error.contains("ev serve --listen"));

    let local = checked(run(
        root,
        &[
            "pair",
            "--address",
            "phone.test:7448",
            "--allow-redirected-qr",
        ],
    ));
    server.0.shutdown().unwrap();
    assert!(serve.wait().unwrap().success());

    // a saved profile does not need either server online.
    private_json(
        &root.join("state/remotes.json"),
        &json!({"remotes": {"box": {"url": "http:phone.test:7448", "token": token.trim()}}}),
    );
    let remote = checked(run(
        root,
        &["pair", "--remote", "box", "--allow-redirected-qr"],
    ));
    assert_eq!(local.stdout, remote.stdout);
    let stderr = String::from_utf8(remote.stderr).unwrap();
    assert!(stderr.contains("http://phone.test:7448"));
    let conflict = run(
        root,
        &["pair", "--remote", "box", "--address", "other.test:7448"],
    );
    assert!(!conflict.status.success());
    assert_eq!(conflict.stdout, [] as [u8; 0]);
    assert!(
        String::from_utf8_lossy(&conflict.stderr)
            .contains("--address cannot be used with --remote")
    );
}

/// A network cut says nothing of the server behind it, whose turn may finish
/// meanwhile; giving up would lose the answer and fail the script.
#[test]
#[ignore = "waits out the 30 s bound; server_lost_gives_up_only_with_a_bound covers the rule"]
fn a_remote_ask_outlasts_a_network_cut_past_the_local_bound() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let (reach, reached) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let provider = fixture_chat(root, 1, move |_| {
        reach.send(()).unwrap();
        released.recv().unwrap();
        json!({"role":"assistant","content":"answer"})
    });
    let address = {
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap()
    };
    let server = guard(root);
    let mut serve = command(root)
        .args(["serve", "--listen", &address.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the local server to answer", || server.0.info().is_ok());
    let token = fs::read_to_string(root.join("state/server-token")).unwrap();
    let cut = Arc::new(AtomicBool::new(false));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    cuttable_proxy(listener, address, cut.clone());
    let mut add = command(root)
        .args(["remote", "add", "r1", "--url", &url, "--token-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    add.stdin
        .take()
        .unwrap()
        .write_all(token.as_bytes())
        .unwrap();
    checked(add.wait_with_output().unwrap());

    let ask = command(root)
        .args(["ask", "--remote", "r1", "test prompt"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    reached.recv_timeout(Duration::from_secs(15)).unwrap();
    cut.store(true, Ordering::Relaxed);
    release.send(()).unwrap();
    provider.join().unwrap();
    // past the 30 a local server gets, and the 5 between retries.
    std::thread::sleep(Duration::from_secs(36));
    cut.store(false, Ordering::Relaxed);
    let output = checked(ask.wait_with_output().unwrap());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "answer\n");
    server.0.shutdown().unwrap();
    serve.wait().unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn vm_run_names_a_malformed_config_file() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("vm.json");
    fs::write(&config, "{bad").unwrap();
    let output = command(root.path())
        .args(["vm", "run", "--state"])
        .arg(root.path().join("vm"))
        .arg("--config")
        .arg(&config)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(&*config.to_string_lossy()), "{stderr}");
}

#[test]
fn sessions_delete_needs_a_closed_session_and_consent() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    fs::create_dir(root.join("work")).unwrap();
    checked(run(root, &["sessions"]));
    let client = Client::new(Endpoint::Socket(root.join("state/ev.sock")), "inspector");
    let _guard = ServerGuard(client.clone());
    let session = client
        .create(&ev_client::Create {
            id: ev_client::new_input_id(),
            cwd: root.join("work").to_str().unwrap().into(),
            ..ev_client::Create::default()
        })
        .unwrap();
    let delete = |extra: &[&str]| {
        let mut args = vec!["sessions", "delete", session.id.as_str()];
        args.extend_from_slice(extra);
        run(root, &args)
    };
    let stderr = |output: &Output| String::from_utf8_lossy(&output.stderr).into_owned();
    // an open session is refused, naming what to do.
    let open = delete(&["--yes"]);
    assert!(!open.status.success());
    assert!(stderr(&open).contains("ev close"), "{}", stderr(&open));
    checked(run(root, &["close", &session.id]));
    // without a terminal, consent must be explicit.
    let unconfirmed = delete(&[]);
    assert!(!unconfirmed.status.success());
    assert!(
        stderr(&unconfirmed).contains("--yes"),
        "{}",
        stderr(&unconfirmed)
    );
    assert!(client.list().unwrap().iter().any(|s| s.id == session.id));
    let deleted = checked(delete(&["--yes"]));
    assert!(
        stderr(&deleted).contains(&format!("deleted {}", session.id)),
        "{}",
        stderr(&deleted)
    );
    assert!(!client.list().unwrap().iter().any(|s| s.id == session.id));
    // last is refused: a destructive verb names its session.
    let last = run(root, &["sessions", "delete", "last", "--yes"]);
    assert!(!last.status.success());
    assert!(stderr(&last).contains("not last"), "{}", stderr(&last));
    let assistant = run(root, &["sessions", "delete", "assistant", "--yes"]);
    assert!(!assistant.status.success());
    assert_eq!(client.list().unwrap(), [] as [ev_client::SessionInfo; 0]);
    assert!(stderr(&assistant).contains("not assistant"));
}

/// `ev show ARGS` with no stdin, which must end in time.
fn show(root: &Path, args: &[&str]) -> Output {
    run(root, &[&["show"], args].concat())
}

#[test]
fn show_refuses_input_status_from_a_replacement_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let id = "0123456789abcdef0123456789abcdef";
    let input = "f".repeat(32);
    let (listener, info, sessions) = fixture_server(root, id);
    let row = serde_json::from_str::<Vec<Value>>(&sessions)
        .unwrap()
        .remove(0);
    let route = format!("GET /v1/sessions/{id}");
    let replies = vec![
        (route.clone(), "200 OK", row),
        (
            format!("{route}/inputs/{input}"),
            "200 OK",
            json!({"id":input, "seq":5, "status":"queued", "incarnation":"other", "lineage":"new"}),
        ),
    ];
    let server = close_fixture(listener, info, replies, None);
    let seen = show(root, &["--input-status", &input, id]);
    drop(std::os::unix::net::UnixStream::connect(root.join("state/ev.sock")).unwrap());
    assert_eq!(server.join().unwrap(), 0);
    assert_eq!(seen.status.code(), Some(1));
    assert_eq!(seen.stdout, b"");
    assert!(String::from_utf8_lossy(&seen.stderr).contains("incarnation changed"));
}

#[test]
fn show_reads_an_input_receipt_even_after_close() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "done", 1);
    let server = guard(root);
    let asked = json_result(&checked(run(root, &["ask", "--json", "test prompt"])).stdout);
    provider.join().unwrap();
    let id = asked["session"].as_str().unwrap();
    let input = asked["turn"].as_str().unwrap();
    let receipt = server.0.input_status(id, input).unwrap();
    for closed in [false, true] {
        if closed {
            checked(run(root, &["close", id]));
        }
        let before = journal(root, id);
        let seen = checked(show(root, &["--input-status", input, "--json", id]));
        assert_eq!(json_result(&seen.stdout), json!(receipt));
        assert_eq!(journal(root, id), before);
    }
    let unknown = show(root, &["--input-status", &"0".repeat(32), id]);
    assert_eq!(unknown.status.code(), Some(1));
    assert_eq!(unknown.stdout, b"");
    let error = String::from_utf8_lossy(&unknown.stderr);
    assert!(error.contains("no such input"), "{error}");
}

/// A session's answer is read back as the ask that ran it wrote it: the
/// text on stdout, and with `--json` the object, byte for byte.
#[test]
fn show_prints_what_ask_printed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let mut answers = ["  first answer\n", "second answer"].into_iter();
    let provider = fixture_chat(
        root,
        2,
        move |_| json!({"role":"assistant","content":answers.next().unwrap()}),
    );
    let server = guard(root);
    let asked = checked(run(root, &["ask", "first"]));
    assert_eq!(String::from_utf8_lossy(&asked.stdout), "first answer\n");
    let id = server.0.list().unwrap().remove(0).id;
    let before = journal(root, &id);
    // the whole id, a prefix of it, and the default spelled out.
    for args in [&[id.as_str()][..], &[&id[..8]], &["--answer", &id]] {
        let shown = checked(show(root, args));
        assert_eq!(shown.stdout, asked.stdout, "{args:?}");
        assert_eq!(String::from_utf8_lossy(&shown.stderr), "", "{args:?}");
    }
    assert_eq!(
        journal(root, &id),
        before,
        "reading the session wrote to it"
    );

    let asked = checked(run(root, &["ask", "--json", "--id", &id, "second"]));
    provider.join().unwrap();
    let shown = checked(show(root, &["--json", &id]));
    assert_eq!(shown.stdout, asked.stdout);
    assert_eq!(json_result(&shown.stdout)["answer"], "second answer");
    // the answer is the last turn's, not the session's.
    let shown = checked(show(root, &[&id]));
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "second answer\n");
}

#[test]
fn show_names_a_session_it_cannot_find() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let _server = guard(root);
    let missing = show(root, &["0000"]);
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert_eq!(missing.status.code(), Some(1), "{stderr}");
    assert_eq!(stderr, "ev: no session \"0000\"\n");
    assert_eq!(String::from_utf8_lossy(&missing.stdout), "");
}

/// With no turn that ended there is no answer: stdout stays empty, so a
/// script cannot take a failure's text for one.
#[test]
fn show_fails_without_a_turn_that_ended() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let requests = silent_provider(root);
    let id = human_session(root);
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    let none = |running: &str| {
        for flags in [&[][..], &["--json"]] {
            let shown = show(root, &[flags, &[&id]].concat());
            let stderr = String::from_utf8_lossy(&shown.stderr);
            assert_eq!(shown.status.code(), Some(1), "{flags:?}: {stderr}");
            assert_eq!(
                stderr,
                format!("ev: session {id} has no turn that ended{running}\n"),
                "{flags:?}"
            );
            assert_eq!(String::from_utf8_lossy(&shown.stdout), "", "{flags:?}");
        }
    };
    none("");
    submit(&client, &id, "test prompt");
    requests.recv_timeout(Duration::from_secs(15)).unwrap();
    none("; one is running");
}

/// A closed session takes no more input; its answer is still to be read.
#[test]
fn show_and_wait_read_a_closed_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "fixture answer", 1);
    let server = guard(root);
    let asked = checked(run(root, &["ask", "test prompt"]));
    provider.join().unwrap();
    let id = server.0.list().unwrap().remove(0).id;
    checked(run(root, &["close", &id]));
    assert_eq!(listed(&server.0, &id).status, "closed");
    let before = journal(root, &id);

    // show can start a missing server to read history.
    checked(run(root, &["stop"]));
    assert!(server.0.info().is_err());
    let shown = checked(show(root, &[&id]));
    assert_eq!(shown.stdout, asked.stdout);
    assert_eq!(String::from_utf8_lossy(&shown.stderr), "");
    let ends = turn_ends(root, &id);
    let answer = json_result(&checked(show(root, &["--json", &id])).stdout);
    assert_eq!(
        answer,
        json!({
            "session": id,
            "turn": ends[0]["id"],
            "status": "done",
            "answer": "fixture answer",
            "usage": usage_of(&ends),
        })
    );
    let waited = checked(run(root, &["wait", "--json", &id]));
    assert_eq!(json_result(&waited.stdout), answer);
    let missing = run(root, &["wait", "--turn", "missing", &id]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no such turn missing"));
    let shown = checked(show(root, &["--transcript", &id]));
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout),
        "> test prompt\nfixture answer\n"
    );
    assert_eq!(
        journal(root, &id),
        before,
        "reading the session wrote to it"
    );
}

/// While a later turn runs, the answer is the last ended turn's, and the
/// session stays as it was: the person's to control, with no input added.
#[test]
fn show_leaves_a_running_session_as_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let (reach, reached) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let mut first = true;
    let provider = fixture_chat(root, 2, move |_| {
        if std::mem::take(&mut first) {
            return json!({"role":"assistant","content":"first answer"});
        }
        reach.send(()).unwrap();
        released.recv().unwrap();
        json!({"role":"assistant","content":"second answer"})
    });
    let id = human_session(root);
    let client = human(root);
    let _guard = ServerGuard(client.clone());
    submit(&client, &id, "first");
    wait_until("the first turn to end", || turn_ends(root, &id).len() == 1);
    submit(&client, &id, "second");
    reached.recv_timeout(Duration::from_secs(15)).unwrap();
    let inputs = |journal: &str| journal.matches(r#""type":"input""#).count();
    assert_eq!(inputs(&journal(root, &id)), 2);

    let shown = checked(show(root, &[&id]));
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "first answer\n");
    assert_eq!(
        String::from_utf8_lossy(&shown.stderr),
        "ev: the session is still working; this is the answer of its last turn that ended\n"
    );
    let ends = turn_ends(root, &id);
    assert_eq!(
        json_result(&checked(show(root, &["--json", &id])).stdout),
        json!({
            "session": id,
            "turn": ends[0]["id"],
            "status": "done",
            "answer": "first answer",
            "usage": usage_of(&ends),
            "running": true,
        })
    );
    let session = listed(&client, &id);
    assert_eq!(session.controller, "human");
    assert_eq!(session.status, "running");
    assert_eq!(inputs(&journal(root, &id)), 2);

    release.send(()).unwrap();
    provider.join().unwrap();
    wait_until("the second turn to end", || turn_ends(root, &id).len() == 2);
    let result = json_result(&checked(show(root, &["--json", &id])).stdout);
    assert_eq!(result["answer"], "second answer");
    assert_eq!(result.get("running"), None);
}

/// The id and the journal of a session whose one turn said "fixture answer".
fn finished_journal() -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "fixture answer", 1);
    let server = guard(root);
    checked(run(root, &["ask", "test prompt"]));
    provider.join().unwrap();
    let id = server.0.list().unwrap().remove(0).id;
    let journal = journal(root, &id);
    (id, journal)
}

/// The frame a server ends the replay of a session's events with.
const LIVE: &str = r#"{"time":"2026-11-13T00:00:00Z","type":"live","live":{}}"#;

// Model the owner-side filtering and ranking performed by the page route.
fn fixture_session_page(target: &str, sessions: &str) -> String {
    let limit: usize = target
        .split('?')
        .nth(1)
        .unwrap()
        .split('&')
        .find_map(|part| part.strip_prefix("limit="))
        .unwrap()
        .parse()
        .unwrap();
    let mut rows: Vec<Value> = serde_json::from_str(sessions).unwrap();
    if target.contains("status=idle%2Cquestion") {
        rows.retain(|row| matches!(row["status"].as_str(), Some("idle" | "question")));
    }
    if target.contains("top_level=true") {
        rows.retain(|row| row.get("parent").is_none_or(Value::is_null));
    }
    rows.sort_by(|a, b| {
        let updated = |row: &Value| {
            chrono::DateTime::parse_from_rfc3339(row["updated"].as_str().unwrap()).unwrap()
        };
        updated(b)
            .cmp(&updated(a))
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    rows.truncate(limit);
    json!({"sessions": rows}).to_string()
}

/// answers the catalog routes until the caller has read this machine the requested times.
fn serve_catalog(
    listener: std::os::unix::net::UnixListener,
    info: String,
    machines: String,
    mut remaining: usize,
    mut sessions: impl FnMut() -> String + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let mut reader = BufReader::new(socket.unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            for line in (&mut reader).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let target = request.split_whitespace().nth(1).unwrap();
            let body = match target.split('?').next().unwrap() {
                "/v1/info" => info.clone(),
                "/v1/machines" => machines.clone(),
                "/v1/sessions" => {
                    remaining -= 1;
                    sessions()
                }
                "/v1/session-page" => {
                    remaining -= 1;
                    fixture_session_page(target, &sessions())
                }
                _ => panic!("unexpected request: {request}"),
            };
            write!(
                reader.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            if remaining == 0 {
                break;
            }
        }
    })
}

#[test]
fn sessions_last_includes_a_newer_row_from_another_machine() {
    use std::os::unix::net::UnixListener;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (local, info, older) = fixture_server(root, "older");
    let path = root.join("peer.sock");
    let peer = UnixListener::bind(&path).unwrap();
    let machines = json!([{"name":"ssh:peer","unix":path}]).to_string();
    let row = |id, updated| json!({"id":id,"cwd":"/","status":"idle","updated":updated});
    let mut local_rows: Vec<Value> = serde_json::from_str(&older).unwrap();
    let tie = "2026-11-13T00:00:00.001Z";
    local_rows.extend([row("z", tie), row("a", tie)]);
    let older = serde_json::to_string(&local_rows).unwrap();
    let newer = json!([
        row("a", "2026-11-12T23:00:00.001-01:00"),
        row("newer", "2026-11-13T00:00:00.002Z")
    ])
    .to_string();
    let local = serve_catalog(local, info.clone(), machines, 3, move || older.clone());
    let peer = serve_catalog(peer, info, "[]".into(), 3, move || newer.clone());
    let wanted = [
        ("newer", "ssh:peer"),
        ("a", "local"),
        ("z", "local"),
        ("a", "ssh:peer"),
        ("older", "local"),
    ];
    for (limit, count) in [("1", 1), ("0003", 3), ("184467440737095516160", 5)] {
        let output = checked(run(root, &["sessions", "--last", limit]));
        let text = String::from_utf8(output.stdout).unwrap();
        let rows: Vec<_> = text
            .lines()
            .skip(1)
            .map(|line| {
                let mut fields = line.split('\t');
                (fields.next().unwrap(), fields.next().unwrap())
            })
            .collect();
        assert_eq!(rows, wanted[..count]);
    }
    local.join().unwrap();
    peer.join().unwrap();
}

fn serve_short_pages(
    listener: std::os::unix::net::UnixListener,
    info: String,
    machines: String,
    case: &'static str,
    target: bool,
    stop: Arc<AtomicBool>,
) -> std::thread::JoinHandle<Vec<String>> {
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let mut first_count = 0;
        let mut requests = Vec::new();
        while !stop.load(Ordering::Acquire) {
            let socket = match listener.accept() {
                Ok((socket, _)) => socket,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("accept: {error}"),
            };
            socket.set_nonblocking(false).unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap().to_owned();
            while line != "\r\n" {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            }
            let row = |id, updated| json!({"id":id,"cwd":"/","status":"idle","updated":updated});
            let (status, body) = match path.as_str() {
                "/v1/info" => ("200 OK", info.clone()),
                "/v1/machines" => ("200 OK", machines.clone()),
                "/v1/session-page?limit=2" if target => {
                    first_count += 1;
                    let id = if case == "changed" && first_count == 1 { "old" } else { "first" };
                    ("200 OK", json!({"sessions":[row(id,"2026-11-15T00:00:00Z")],"next_cursor":"next"}).to_string())
                }
                "/v1/session-page?limit=2&cursor=next" if target && (case == "repeat" || case == "changed" && first_count == 1) =>
                    ("409 Conflict", r#"{"code":"conflict","reason":"session_page_changed","error":"session listing changed; restart paging"}"#.into()),
                "/v1/session-page?limit=2&cursor=next" if target && case == "oversized" =>
                    ("500 Internal Server Error", r#"{"code":"internal","reason":"session_page_row_too_large","error":"session row exceeds page byte limit"}"#.into()),
                "/v1/session-page?limit=2&cursor=next" if target && case == "other_error" =>
                    ("500 Internal Server Error", r#"{"code":"internal","error":"other failure"}"#.into()),
                "/v1/session-page?limit=2&cursor=next" if target =>
                    ("200 OK", json!({"sessions":[row("second","2026-11-13T00:00:00Z")]}).to_string()),
                "/v1/session-page?limit=2" =>
                    ("200 OK", json!({"sessions":[row("local","2026-11-14T00:00:00Z")]}).to_string()),
                _ => panic!("unexpected request: {path}"),
            };
            requests.push(path);
            write!(
                reader.get_mut(),
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        requests
    })
}

#[test]
fn sessions_last_follows_short_pages() {
    use std::os::unix::net::UnixListener;
    for cross in [false, true] {
        for case in ["stable", "changed", "oversized", "repeat", "other_error"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let (local, info, _) = fixture_server(root, "unused");
            let peer_path = root.join("peer.sock");
            let peer = cross.then(|| UnixListener::bind(&peer_path).unwrap());
            let machines = if cross {
                json!([{"name":"ssh:peer","unix":peer_path}]).to_string()
            } else {
                "[]".into()
            };
            let stop = Arc::new(AtomicBool::new(false));
            let local_worker =
                serve_short_pages(local, info.clone(), machines, case, !cross, stop.clone());
            let peer_worker = peer
                .map(|peer| serve_short_pages(peer, info, "[]".into(), case, true, stop.clone()));
            let output = run(root, &["sessions", "--last", "2"]);
            stop.store(true, Ordering::Release);
            let local_paths = local_worker.join().unwrap();
            let peer_paths = peer_worker.map(|worker| worker.join().unwrap());
            let stdout = String::from_utf8(output.stdout).unwrap();
            let stderr = String::from_utf8(output.stderr).unwrap();
            let exit = output.status.code();
            let failure = matches!(case, "repeat" | "other_error");
            assert_eq!(
                exit,
                Some(i32::from(failure && !cross)),
                "case={case} cross={cross}: {stderr}"
            );
            let ids: Vec<_> = stdout
                .lines()
                .skip(1)
                .map(|line| line.split('\t').next().unwrap())
                .collect();
            let expected = match (case, cross) {
                ("repeat" | "other_error", false) => vec![],
                ("repeat" | "other_error", true) => vec!["local"],
                ("oversized", false) => vec!["first"],
                (_, true) => vec!["first", "local"],
                _ => vec!["first", "second"],
            };
            assert_eq!(ids, expected, "case={case} cross={cross}");
            if case == "oversized" {
                let machine = if cross { "ssh:peer" } else { "local" };
                assert!(
                    stderr.contains(&format!("ev: {machine}: incomplete session listing")),
                    "{stderr}"
                );
            } else if failure {
                let message = if case == "repeat" {
                    "session listing changed; restart paging"
                } else {
                    "other failure"
                };
                let prefix = if cross { "ev: ssh:peer: " } else { "ev: " };
                assert_eq!(stderr, format!("{prefix}{message}\n"));
            } else {
                assert!(stderr.is_empty(), "{stderr}");
            }
            let paths = peer_paths.as_ref().unwrap_or(&local_paths);
            assert_eq!(
                paths
                    .iter()
                    .filter(|path| path.as_str() == "/v1/session-page?limit=2")
                    .count(),
                if matches!(case, "changed" | "repeat") {
                    2
                } else {
                    1
                }
            );
        }
    }
}

#[test]
fn a_failed_peer_is_named_while_a_newer_catalog_is_still_held() {
    use std::os::unix::net::UnixListener;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let (local, info, older) = fixture_server(root, "older");
    let path = root.join("held.sock");
    let peer = UnixListener::bind(&path).unwrap();
    let machines = json!([
        {"name":"ssh:offline","unix":root.join("absent.sock")},
        {"name":"ssh:held","unix":path}
    ])
    .to_string();
    let local = serve_catalog(local, info.clone(), machines, 2, move || older.clone());
    let (requested, waiting) = mpsc::channel();
    let (release, gate) = mpsc::channel();
    let peer = serve_catalog(peer, info, "[]".into(), 2, move || {
        requested.send(()).unwrap();
        gate.recv_timeout(Duration::from_secs(20)).unwrap();
        json!([{"id":"newest","cwd":"/other","title":"work","status":"running",
            "updated":"2026-11-14T00:00:00Z"}])
        .to_string()
    });
    let stdout = root.join("stdout");
    let stderr = root.join("stderr");
    let header = "ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE\n";
    let local_row = "older\tlocal\t-\tidle\t11-13 00:00\t/\t\n";
    let peer_row = "newest\tssh:held\t-\trunning\t11-14 00:00\t/other\twork\n";
    for (args, early, final_rows) in [
        (
            vec!["sessions"],
            local_row,
            format!("{local_row}{peer_row}"),
        ),
        (vec!["sessions", "--last", "1"], "", peer_row.into()),
    ] {
        let mut child = command(root)
            .env("TZ", "UTC")
            .args(args)
            .stdout(fs::File::create(&stdout).unwrap())
            .stderr(fs::File::create(&stderr).unwrap())
            .spawn()
            .unwrap();
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        // the ordered visitor has processed the local listing when it warns for the next peer.
        wait_until("the failed peer warning", || {
            fs::read_to_string(&stderr)
                .unwrap()
                .contains("ev: ssh:offline:")
        });
        let before = fs::read_to_string(&stdout).unwrap();
        release.send(()).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(before, format!("{header}{early}"));
        assert_eq!(
            fs::read_to_string(&stdout).unwrap(),
            format!("{header}{final_rows}")
        );
        assert_eq!(fs::read_to_string(&stderr).unwrap().lines().count(), 1);
    }
    local.join().unwrap();
    peer.join().unwrap();
}

fn listing_fixture_responses(
    listener: std::os::unix::net::UnixListener,
    info: String,
    sessions: String,
) -> mpsc::Receiver<String> {
    let (asked, requests) = mpsc::channel();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let target = line.split_whitespace().nth(1).unwrap();
            let body = match target.split('?').next().unwrap() {
                "/v1/info" => info.clone(),
                "/v1/machines" => "[]".into(),
                "/v1/sessions" => {
                    asked.send(target.to_owned()).unwrap();
                    sessions.clone()
                }
                "/v1/session-page" => {
                    asked.send(target.to_owned()).unwrap();
                    fixture_session_page(target, &sessions)
                }
                _ => panic!("unexpected request: {line}"),
            };
            while line != "\r\n" {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    requests
}

#[test]
fn session_listing_applies_advisory_filters_and_unicode_search() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let id = "0123456789abcdef0123456789abcdef";
    let (listener, info, sessions) = fixture_server(root, id);
    let mut rows: Vec<Value> = serde_json::from_str(&sessions).unwrap();
    rows[0]["title"] = json!("Résumé review ΟΣΤ Straße\nprivate second line");
    let mut checkout = rows[0].clone();
    checkout["id"] = json!("matching-directory");
    checkout["title"] = json!("maintenance");
    checkout["cwd"] = json!("/repos/résumé review");
    let mut unrelated = rows[0].clone();
    unrelated["id"] = json!("other-work");
    unrelated["title"] = json!("more review\nrésumé review");
    let mut child = rows[0].clone();
    child["id"] = json!("child");
    child["parent"] = json!({"session":id,"call":"child"});
    let mut running = rows[0].clone();
    running["id"] = json!("wrong-status");
    running["status"] = json!("running");
    rows.extend([checkout, unrelated, child, running]);
    let sessions = serde_json::to_string(&rows).unwrap();
    let requests = listing_fixture_responses(listener, info, sessions);
    let header = "ID\tMACHINE\tPARENT\tSTATUS\tUPDATED\tDIRECTORY\tTITLE";
    for (search, last, sends_last, expected) in [
        (
            None,
            None,
            false,
            vec![id, "matching-directory", "other-work"],
        ),
        (
            Some("RÉSUMÉ REVIEW"),
            None,
            false,
            vec![id, "matching-directory"],
        ),
        (Some("ΟΣ"), None, false, vec![id]),
        (Some("ος"), None, false, vec![id]),
        (Some("STRASSE"), None, false, vec![id]),
        (Some("some other title"), None, false, Vec::new()),
        (None, Some("1"), true, vec![id]),
        (Some("  "), Some("1"), true, vec![id]),
        (
            Some("maintenance"),
            Some("1"),
            false,
            vec!["matching-directory"],
        ),
        (
            None,
            Some("65"),
            true,
            vec![id, "matching-directory", "other-work"],
        ),
    ] {
        let mut args = vec!["sessions", "--status", "idle,question", "--top-level"];
        if let Some(query) = search {
            args.extend(["--search", query]);
        }
        if let Some(n) = last {
            args.extend(["--last", n]);
        }
        let output = checked(run(root, &args));
        let stdout = String::from_utf8(output.stdout).unwrap();
        let mut lines = stdout.lines();
        assert_eq!(lines.next(), Some(header));
        let visible: Vec<_> = lines.map(|line| line.split_once('\t').unwrap().0).collect();
        assert_eq!(visible, expected);
        assert_eq!(
            requests.try_recv().unwrap(),
            if sends_last {
                format!(
                    "/v1/session-page?limit={}&status=idle%2Cquestion&top_level=true",
                    last.unwrap()
                )
            } else {
                "/v1/sessions?status=idle%2Cquestion&top_level=true".into()
            }
        );
    }
}

/// A server on the socket of the state under `root` that lists `session`
/// as idle and answers for its events with `status` and `events`; it
/// keeps the request line of all it is asked.
fn replaying_server(
    root: &Path,
    session: &str,
    status: &'static str,
    events: String,
    api: u32,
) -> Arc<Mutex<Vec<String>>> {
    let (listener, _, sessions) = fixture_server(root, session);
    // Reading history must leave a different build serving its clients.
    let info = json!({"api":api, "build":"other-build"}).to_string();
    let exact = format!("GET /v1/sessions/{session}");
    let row = serde_json::from_str::<Vec<Value>>(&sessions)
        .unwrap()
        .remove(0)
        .to_string();
    let route = format!("{exact}/events?");
    let asked = Arc::new(Mutex::new(Vec::new()));
    let requests = asked.clone();
    std::thread::spawn(move || {
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let request = request.trim_end().trim_end_matches(" HTTP/1.1");
            let (status, body) = match request {
                "GET /v1/info" => ("200 OK", info.as_str()),
                "GET /v1/machines" => ("200 OK", r#"[{"name":"here","self":true}]"#),
                "GET /v1/sessions" => ("200 OK", sessions.as_str()),
                request if request == exact => ("200 OK", row.as_str()),
                request if request.starts_with(&route) => (status, events.as_str()),
                _ => (
                    "404 Not Found",
                    r#"{"error":"the fixture has no such route"}"#,
                ),
            };
            requests.lock().unwrap().push(request.to_owned());
            let mut header = String::new();
            while header != "\r\n" {
                header.clear();
                reader.read_line(&mut header).unwrap();
            }
            let lineage = if request.starts_with(&route) && status == "200 OK" {
                "X-Ev-Lineage: fixture\r\n"
            } else {
                ""
            };
            write!(socket, "HTTP/1.1 {status}\r\n{lineage}Content-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    asked
}

#[test]
fn session_listing_reuses_a_compatible_server_without_testing_for_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let id = "0123456789abcdef0123456789abcdef";
    let asked = replaying_server(root, id, "200 OK", LIVE.to_owned(), ev_protocol::API);
    let output = checked(run(root, &["sessions"]));
    assert!(String::from_utf8_lossy(&output.stdout).contains(id));
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "GET /v1/info",
            "GET /v1/info",
            "GET /v1/machines",
            "GET /v1/sessions"
        ]
    );
    asked.lock().unwrap().clear();
    checked(run(root, &["sessions", "--remote", "local"]));
    assert_eq!(*asked.lock().unwrap(), ["GET /v1/info", "GET /v1/sessions"]);
}

/// Showing a session asks the server for its events and nothing more: no
/// command claims the session or sends it input.
#[test]
fn show_only_reads_the_events() {
    let (id, journal) = finished_journal();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let asked = replaying_server(
        root,
        &id,
        "200 OK",
        format!("{journal}{LIVE}\n"),
        ev_protocol::API,
    );
    let shown = checked(show(root, &[&id]));
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "fixture answer\n");
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "GET /v1/info".to_owned(),
            format!("GET /v1/sessions/{id}"),
            format!("GET /v1/sessions/{id}/events?after=0"),
        ]
    );
    asked.lock().unwrap().clear();
    let shown = checked(show(
        root,
        &["--remote", "here", "--transcript", "--last", "5", &id],
    ));
    assert!(String::from_utf8_lossy(&shown.stdout).contains("fixture answer"));
    assert_eq!(
        *asked.lock().unwrap(),
        [
            "GET /v1/info".to_owned(),
            "GET /v1/machines".to_owned(),
            format!("GET /v1/sessions/{id}"),
            format!("GET /v1/sessions/{id}/events?after=0"),
        ]
    );
}

#[test]
fn show_refuses_an_incompatible_server_without_replacing_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let id = "0123456789abcdef0123456789abcdef";
    let asked = replaying_server(root, id, "200 OK", LIVE.to_owned(), ev_protocol::API + 1);
    let shown = show(root, &["--transcript", "--last", "5", id]);
    assert_eq!(shown.status.code(), Some(1));
    assert_eq!(shown.stdout, b"");
    assert!(String::from_utf8_lossy(&shown.stderr).contains("local server speaks API"));
    assert_eq!(*asked.lock().unwrap(), ["GET /v1/info"]);
}

#[test]
fn show_rejects_invalid_views_and_turn_limits_before_contacting_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let id = "0123456789abcdef0123456789abcdef";
    let asked = replaying_server(root, id, "200 OK", LIVE.to_owned(), ev_protocol::API);
    for (args, expected) in [
        (&[id, "--last", "1"][..], "--last requires --transcript"),
        (&[id, "--plain"], "--plain requires --transcript"),
        (
            &[id, "--transcript", "--plain", "--json"],
            "--plain and --json",
        ),
        (
            &[id, "--answer", "--last=2"],
            "--last requires --transcript",
        ),
        (
            &[id, "--transcript=false", "--last=3"],
            "--last requires --transcript",
        ),
        (&[id, "--answer", "--transcript", "--last=2"], "two views"),
        (&[id, "--input-status", "abc"], "32 lowercase"),
        (&[id, "--input-status", id, "--answer"], "one view"),
        (&[id, "--input-status", id, "--transcript"], "one view"),
        (&[id, "--input-status", id, "--plain"], "--plain requires"),
        (&[id, "--input-status", id, "--last=1"], "--last requires"),
        (&[id, "--transcript", "--last"], "--last requires a value"),
        (&["--transcript", "--last=1"], "show requires one session"),
    ] {
        let shown = show(root, args);
        assert_eq!(shown.status.code(), Some(2), "{args:?}");
        assert!(String::from_utf8_lossy(&shown.stderr).contains(expected));
        assert_eq!(shown.stdout, b"");
    }
    for invalid in ["", "000", "-1", "+2", "1.5", "2x", " 3", "２"] {
        let shown = show(root, &[id, "--transcript", "--last", invalid]);
        assert_eq!(shown.status.code(), Some(2), "{invalid:?}");
        assert!(
            String::from_utf8_lossy(&shown.stderr).contains("--last requires a positive integer")
        );
        assert_eq!(shown.stdout, b"");
    }
    assert!(asked.lock().unwrap().is_empty());
}

/// A follow retries a lost stream for good. A command that runs once
/// fails at the first loss, and prints no answer it has not read whole.
#[test]
fn show_fails_when_the_events_do_not_come_whole() {
    let (id, journal) = finished_journal();
    let next = journal.lines().count() + 1;
    let after = |event: Value| format!("{journal}{event}\n{LIVE}\n");
    for (status, events, expected) in [
        // the stream ends before the server said the replay is whole.
        (
            "200 OK",
            journal.clone(),
            "lost the session's events".to_owned(),
        ),
        // half an event, as a cut connection leaves.
        (
            "200 OK",
            journal[..journal.len() / 2].to_owned(),
            "lost the session's events".to_owned(),
        ),
        (
            "409 Conflict",
            r#"{"code":"cursor","error":"the log is shorter"}"#.to_owned(),
            "the session's history was reset".to_owned(),
        ),
        // an event of a shape this ev does not read.
        (
            "200 OK",
            after(json!({"seq": next, "type": 7})),
            format!("cannot read event {next}"),
        ),
        // an event the fold refuses: the end of a turn that never began.
        (
            "200 OK",
            after(json!({
                "seq": next, "time": "2026-11-13T00:00:00Z", "type": "turn.end",
                "turn_end": {"id": "none", "status": "done"},
            })),
            format!("cannot fold session history: event {next}"),
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        local_home(root);
        let asked = replaying_server(root, &id, status, events, ev_protocol::API);
        for flags in [&[][..], &["--transcript", "--last", "1"]] {
            let shown = show(root, &[flags, &[&id]].concat());
            let stderr = String::from_utf8_lossy(&shown.stderr);
            assert_eq!(shown.status.code(), Some(1), "{expected}: {stderr}");
            assert!(stderr.starts_with(&format!("ev: {expected}")), "{stderr}");
            assert!(shown.stdout.is_empty(), "{expected}");
        }
        let asked = asked.lock().unwrap();
        let streams = asked.iter().filter(|asked| asked.contains("/events?"));
        assert_eq!(streams.count(), 2, "{expected}: {asked:?}");
    }
}

/// The transcript is every turn in order: what it was asked, a line for
/// each tool it called, and its answer; with `--json`, the object of
/// `ev ask --json` for each turn, with its input and tools.
#[test]
fn show_transcript_lists_each_turn_with_its_tool_calls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let mut replies = [
        tool_call("shell", &json!({"command":"true"})),
        json!({"role":"assistant","content":"first answer"}),
        tool_call("no-such-tool", &json!({})),
        json!({"role":"assistant","content":"second answer"}),
    ]
    .into_iter();
    let provider = fixture_chat(root, 4, move |_| replies.next().unwrap());
    let server = guard(root);
    let first = "run it\nthen say so";
    checked(run(root, &["ask", first]));
    let id = server.0.list().unwrap().remove(0).id;
    checked(run(root, &["ask", "--id", &id, "again"]));
    provider.join().unwrap();
    let before = journal(root, &id);

    let shown = checked(show(root, &["--transcript", &id]));
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout),
        "> run it\n> then say so\ntool shell: done\nfirst answer\n\n\
         > again\ntool no-such-tool: failed\nsecond answer\n"
    );
    assert_eq!(String::from_utf8_lossy(&shown.stderr), "");
    let last = checked(show(root, &["--transcript", "--last", "1", &id]));
    assert_eq!(
        last.stdout,
        b"> again\ntool no-such-tool: failed\nsecond answer\n"
    );
    assert_eq!(last.stderr, b"");

    let shown = checked(show(root, &["--transcript", "--json", &id]));
    let text = std::str::from_utf8(&shown.stdout).unwrap();
    assert_eq!(text.matches('\n').count(), 1, "{text:?}");
    let ends = turn_ends(root, &id);
    let full: Value = serde_json::from_str(text).unwrap();
    assert_eq!(
        full,
        json!([
            {
                "session": id, "turn": ends[0]["id"], "status": "done",
                "answer": "first answer", "usage": usage_of(&ends[..1]),
                "input": first, "tools": [{"name": "shell", "status": "done"}],
            },
            {
                "session": id, "turn": ends[1]["id"], "status": "done",
                "answer": "second answer", "usage": usage_of(&ends[1..]),
                "input": "again", "tools": [{"name": "no-such-tool", "status": "failed"}],
            },
        ])
    );
    let last = checked(show(
        root,
        &["--last=01", "--transcript", "--json", "--", "last"],
    ));
    assert_eq!(
        serde_json::from_slice::<Value>(&last.stdout).unwrap(),
        json!([full[1]])
    );
    let huge = "9".repeat(100);
    let all = checked(show(
        root,
        &["--transcript", "--json", "--last", &huge, &id[..8]],
    ));
    assert_eq!(all.stdout, shown.stdout);
    // the last object, less what the transcript adds, is the answer's.
    let answer = json_result(&checked(show(root, &["--json", &id])).stdout);
    assert_eq!(answer["turn"], ends[1]["id"]);
    assert_eq!(answer["usage"], usage_of(&ends[1..]));
    assert_eq!(
        journal(root, &id),
        before,
        "reading the session wrote to it"
    );
}

/// A subagent's result starts another turn, so between the two the session
/// still works though no turn runs.
#[test]
fn show_counts_a_subagents_coming_result_as_running() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut ask = ask_waiting_on_a_subagent(root, &[]);
    assert_eq!(listed(&ask.server.0, &ask.session).turn, "");
    let result = json_result(&checked(show(root, &["--json", &ask.session])).stdout);
    assert_eq!(result["answer"], "parent answer");
    assert_eq!(result["running"], true);
    // the call returned when the child started; its outcome is the child's.
    let shown = checked(show(root, &["--transcript", &ask.session]));
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout),
        "> delegate\ntool subagent: running\nparent answer\n"
    );
    rustix::process::kill_process(Pid::from_child(&ask.child), Signal::TERM).unwrap();
    ask.finish();
}

/// A transcript larger than the output buffer fails while it is written,
/// a smaller one only at the final flush: either way a reader that left
/// is no failure, and a full disk is.
#[test]
fn show_transcript_ends_quietly_on_a_closed_stdout_and_fails_on_a_full_one() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let mut answers = ["x".repeat(256 * 1024), "short".to_owned()].into_iter();
    let provider = fixture_chat(
        root,
        2,
        move |_| json!({"role":"assistant","content":answers.next().unwrap()}),
    );
    let _server = guard(root);
    let ask = || {
        // run reads stdout only once ev exits, and a long answer fills a pipe.
        let mut ask = command(root);
        let asked = ask.args(["ask", "--json", "go"]).stdin(Stdio::null());
        json_result(&checked(asked.output().unwrap()).stdout)["session"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let sessions = [ask(), ask()];
    provider.join().unwrap();
    for id in &sessions {
        for json in [&["--json"][..], &[]] {
            let show = |stdout: Stdio| {
                command(root)
                    .args([&["show", "--transcript"], json, &[id]].concat())
                    .stdin(Stdio::null())
                    .stdout(stdout)
                    .stderr(Stdio::piped())
                    .output()
                    .unwrap()
            };
            let (reader, writer) = std::io::pipe().unwrap();
            drop(reader);
            let output = show(writer.into());
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(0), "{json:?}: {stderr}");
            assert_eq!(stderr, "", "{json:?}");
            #[cfg(target_os = "linux")]
            {
                let full = OpenOptions::new().write(true).open("/dev/full").unwrap();
                let output = show(full.into());
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert_eq!(output.status.code(), Some(1), "{json:?}: {stderr}");
                assert!(
                    stderr.starts_with("ev: No space left"),
                    "{json:?}: {stderr}"
                );
            }
        }
    }
}

/// `--remote` names the server that holds the session, as for other verbs.
#[test]
fn show_and_steer_select_the_named_remote() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_provider(root, "fixture answer", 1);
    let address = {
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        free.local_addr().unwrap()
    };
    let server = guard(root);
    let mut serve = command(root)
        .args(["serve", "--listen", &address.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the local server to answer", || server.0.info().is_ok());
    let token = fs::read_to_string(root.join("state/server-token")).unwrap();
    let url = format!("http://{address}");
    let mut add = command(root)
        .args(["remote", "add", "r1", "--url", &url, "--token-stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    add.stdin
        .take()
        .unwrap()
        .write_all(token.as_bytes())
        .unwrap();
    checked(add.wait_with_output().unwrap());

    let asked = checked(run(root, &["ask", "--remote", "r1", "test prompt"]));
    provider.join().unwrap();
    let id = server.0.list().unwrap().remove(0).id;
    let shown = checked(show(root, &["--remote", "r1", &id[..8]]));
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "fixture answer\n");
    assert_eq!(shown.stdout, asked.stdout);
    let turns = turn_ends(root, &id);
    let input = turns[0]["id"].as_str().unwrap();
    let seen = checked(show(
        root,
        &["--remote", "r1", "--input-status", input, &id],
    ));
    assert_eq!(json_result(&seen.stdout)["turn"], input);
    let idle = run(root, &["steer", "--remote", "r1", &id, "next step"]);
    assert_eq!(idle.status.code(), Some(1));
    let advice = String::from_utf8_lossy(&idle.stderr);
    assert!(
        advice.contains(&format!("ev ask --remote r1 --id {id} \"next step\"")),
        "{advice}"
    );
    // a remote that is not configured is not this machine by default.
    let unknown = show(root, &["--remote", "r2", &id]);
    assert_eq!(unknown.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&unknown.stdout), "");
    server.0.shutdown().unwrap();
    serve.wait().unwrap();
}

/// A turn that failed is shown as its ask reported it: the same object,
/// the same line on stderr, the same exit status.
#[test]
fn show_fails_as_the_ask_of_a_failed_turn_did() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let provider = fixture_chat(root, 1, |_| json!({"error":{"message":"fixture refused"}}));
    let server = guard(root);
    let asked = run(root, &["ask", "--json", "test prompt"]);
    provider.join().unwrap();
    assert_eq!(asked.status.code(), Some(1));
    let id = server.0.list().unwrap().remove(0).id;
    let error = json_result(&asked.stdout)["error"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(error.contains("fixture refused"), "{error}");

    let shown = show(root, &["--json", &id]);
    assert_eq!(shown.status.code(), Some(1));
    assert_eq!(shown.stdout, asked.stdout);
    assert_eq!(
        String::from_utf8_lossy(&shown.stderr),
        format!("ev: {error}\n")
    );
    // the turn said nothing, and its failure is no answer.
    let shown = show(root, &[&id]);
    assert_eq!(shown.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "");
    assert_eq!(
        String::from_utf8_lossy(&shown.stderr),
        format!("ev: {error}\n")
    );
    // the transcript records the turn, whatever came of it.
    let shown = checked(show(root, &["--transcript", &id]));
    assert_eq!(
        String::from_utf8_lossy(&shown.stdout),
        format!("> test prompt\n{error}\n")
    );
}

/// A server on the socket of the state under `root` whose timing route
/// answers with `readings` in turn, starting again after the last.
fn timing_server(root: &Path, readings: Vec<String>) {
    let (listener, _, _) = fixture_server(root, "unused");
    // a monitor must leave the compatible server whose counters it reads in place.
    let info = json!({"api":ev_protocol::API,"build":"other-build"}).to_string();
    std::thread::spawn(move || {
        let mut next = 0;
        for socket in listener.incoming() {
            let mut socket = socket.unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            let body = if request.starts_with("GET /v1/info ") {
                &info
            } else if request.starts_with("GET /v1/server/timing ") {
                next += 1;
                &readings[(next - 1) % readings.len()]
            } else {
                panic!("unexpected request {request}");
            };
            let mut header = String::new();
            while header != "\r\n" {
                header.clear();
                reader.read_line(&mut header).unwrap();
            }
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    });
}

/// Without a terminal, ev top prints one view of the time between two
/// readings, as --once does: the busy session's shares of that time and
/// its worst sync; nothing for an idle session; and an empty worst sync
/// for a row without one, as a server that predates it sends.
#[test]
fn top_shows_each_busy_session_from_the_difference_of_two_readings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    local_home(root);
    let busy = "0123456789abcdef0123456789abcdef";
    let reading = |busy_model: u64, older_tools: u64| {
        json!({
            "turn": {"model_ns": busy_model, "tools_ns": older_tools},
            "sessions": [
                {"id": busy, "turn": {"model_ns": busy_model, "journal_ns": busy_model / 3},
                 "worst_sync_ns": 4_200_000},
                {"id": "idle", "turn": {"model_ns": 7}, "worst_sync_ns": 1_000},
                {"id": "older", "turn": {"tools_ns": older_tools}},
            ],
        })
        .to_string()
    };
    timing_server(root, vec![reading(1_000, 10), reading(76_000, 30)]);
    for flags in [&["--once"][..], &[]] {
        let output = checked(run(
            root,
            &[&["top", "--interval", "0.05"][..], flags].concat(),
        ));
        let view = String::from_utf8(output.stdout).unwrap();
        let line = |id: &str| view.lines().find(|line| line.starts_with(id));
        let cells = |line: &str| {
            line.split_whitespace()
                .skip(1)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        // rows show the first 12 characters of an id.
        let row = cells(line(&busy[..12]).expect(&view));
        // 75 us of model and 25 us of journal since the first reading.
        assert_eq!(
            row,
            ["75.0%", "0.0%", "0.0%", "25.0%", "0.0%", "0.0%", "4.2ms"],
            "{view}"
        );
        assert!(line("idle").is_none(), "{view}");
        let row = cells(line("older").expect(&view));
        assert_eq!(
            row,
            ["0.0%", "100.0%", "0.0%", "0.0%", "0.0%", "0.0%"],
            "{view}"
        );
        assert!(view.starts_with("ev top: 2 busy sessions over "), "{view}");
    }
}

/// A directory holding `sum.lisp`, which totals the `rows.json` beside it.
fn lisp_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("rows.json"), r#"[{"n":2},{"n":5}]"#).unwrap();
    fs::write(
        dir.path().join("sum.lisp"),
        "(defn total (rows)\n  (sum row rows (get row \"n\")))\n(total (json (get (call \"read_file\" {\"path\": \"rows.json\"}) \"data\" \"content\")))\n",
    )
    .unwrap();
    dir
}

#[track_caller]
fn fails(output: &Output, code: i32, message: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{stderr}");
    assert!(stderr.contains(message), "{stderr}");
}

#[test]
fn lisp_shows_local_call_arguments_without_starting_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let listed = checked(run(root, &["lisp", "tools"]));
    let names = String::from_utf8(listed.stdout).unwrap();
    assert!(names.lines().any(|name| name == "read_file"));
    assert!(!names.lines().any(|name| name == "plan"));
    for name in names.lines() {
        let schema = json_result(&checked(run(root, &["lisp", "tools", name])).stdout);
        assert_eq!(schema["type"], "object");
        if name == "read_file" {
            assert_eq!(schema["required"], json!(["path"]));
            assert_eq!(schema["properties"]["line_count"]["type"], "integer");
            // the 2,000-line page limit applies to direct calls only.
            assert!(schema["properties"]["line_count"].get("maximum").is_none());
        }
        if name == "experiment" {
            assert_eq!(schema["properties"]["yield_ms"]["minimum"], 100);
        }
        if name == "shell" {
            assert_eq!(schema["then"]["properties"]["yield_ms"]["minimum"], 100);
        }
    }
    for name in ["plan", "unknown"] {
        fails(&run(root, &["lisp", "tools", name]), 2, "ev lisp tools");
    }
    fails(&run(root, &["lisp", "tools", "a", "b"]), 2, "ev lisp tools");
    assert!(!root.join("state").exists());
}

#[test]
fn lisp_reads_a_larger_window_than_a_direct_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("data"), "line\n".repeat(2500)).unwrap();
    let code = r#"(get (call "read_file" {"path":"data" "line_count":2500}) "data" "end_line")"#;
    assert_eq!(
        checked(run(root, &["lisp", "run", "-e", code])).stdout,
        b"2500\n"
    );
}

#[test]
fn lisp_runs_a_program_against_local_tools_or_a_recording_of_them() {
    let dir = lisp_fixture();
    let root = dir.path();
    let stdout = |output: Output| String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        stdout(checked(run(
            root,
            &["lisp", "run", "-f", "sum.lisp", "--record", "sum.jsonl"]
        ))),
        "7\n"
    );
    // the recording answers for the file once it is gone, and no tool runs.
    fs::remove_file(root.join("rows.json")).unwrap();
    assert_eq!(
        stdout(checked(run(
            root,
            &["lisp", "run", "-f", "sum.lisp", "--replay", "sum.jsonl"]
        ))),
        "7\n"
    );
    fails(
        &run(root, &["lisp", "run", "-f", "sum.lisp"]),
        1,
        "ev: line 3, column 19: read_file failed",
    );
    // a recording answers only the program it was made from.
    let other = "(call \"read_file\" {\"path\": \"x\"})";
    fails(
        &run(root, &["lisp", "run", "-e", other, "--replay", "sum.jsonl"]),
        1,
        "the recording diverges at event 1",
    );
    fails(
        &run(root, &["lisp", "run", "-e", "1", "--replay", "sum.jsonl"]),
        1,
        "sum.jsonl has 1 more events",
    );
    assert_eq!(
        stdout(checked(run(root, &["lisp", "check", "-f", "sum.lisp"]))),
        "ok\n"
    );
    fails(
        &run(root, &["lisp", "check", "-e", "(len 1 2)"]),
        1,
        "ev: line 1, column 1: (len value); got 2 arguments",
    );
    // a program reaches this machine's tools, never a session's.
    fails(
        &run(root, &["lisp", "run", "-e", "(call \"subagent\" {})"]),
        1,
        "code mode cannot call subagent",
    );
    assert!(!root.join("state").exists());
}

#[test]
fn lisp_keeps_the_files_a_recording_must_not_empty() {
    let dir = lisp_fixture();
    let root = dir.path();
    let program = fs::read_to_string(root.join("sum.lisp")).unwrap();
    // the recording is created before the run, so it must not be the program.
    fails(
        &run(
            root,
            &["lisp", "run", "-f", "sum.lisp", "--record", "./sum.lisp"],
        ),
        2,
        "--record ./sum.lisp would overwrite the program",
    );
    fails(
        &run(
            root,
            &["lisp", "debug", "-f", "sum.lisp", "--record", "sum.lisp"],
        ),
        2,
        "would overwrite the program",
    );
    // another name for the program's file is the program's file.
    fs::hard_link(root.join("sum.lisp"), root.join("link.jsonl")).unwrap();
    fails(
        &run(
            root,
            &["lisp", "run", "-f", "sum.lisp", "--record", "link.jsonl"],
        ),
        2,
        "--record link.jsonl would overwrite the program",
    );
    // and so is the file that standard input reads.
    let mut ev = command(root);
    ev.stdin(fs::File::open(root.join("sum.lisp")).unwrap())
        .args(["lisp", "run", "-f", "-", "--record", "sum.lisp"]);
    fails(&bounded(ev), 2, "would overwrite the program");
    assert_eq!(fs::read_to_string(root.join("sum.lisp")).unwrap(), program);
    // a recording that cannot be written fails before the program runs.
    fails(
        &run(
            root,
            &[
                "lisp",
                "debug",
                "-e",
                "(call \"write_file\" {\"path\": \"made.txt\", \"content\": \"x\"})",
                "--record",
                "missing/dir/out.jsonl",
            ],
        ),
        1,
        "missing/dir/out.jsonl",
    );
    assert!(!root.join("made.txt").exists());
    // a run that cannot start leaves the recording that was there.
    fs::write(root.join("kept.jsonl"), "{\"recording\":1}\n").unwrap();
    for command in ["run", "debug"] {
        fails(
            &run(
                root,
                &[
                    "lisp",
                    command,
                    "-e",
                    "1",
                    "--cwd",
                    "missing",
                    "--record",
                    "kept.jsonl",
                ],
            ),
            1,
            "missing",
        );
        assert_eq!(
            fs::read_to_string(root.join("kept.jsonl")).unwrap(),
            "{\"recording\":1}\n"
        );
    }
    // a recording can go where nothing is kept, which cannot be emptied.
    checked(run(
        root,
        &["lisp", "run", "-f", "sum.lisp", "--record", "/dev/null"],
    ));
}

#[test]
fn lisp_refuses_input_that_would_hide_a_changed_program() {
    let dir = lisp_fixture();
    let root = dir.path();
    fails(
        &run(root, &["lisp", "run", "-e", "1", "-e", "2"]),
        2,
        "-e is given twice",
    );
    // a program is read only as far as a program may be long.
    fs::write(root.join("long.lisp"), "\n".repeat(70_000)).unwrap();
    fails(
        &run(root, &["lisp", "check", "-f", "long.lisp"]),
        1,
        "long.lisp: source exceeds 65536 bytes",
    );
    // a recording from a program that went on to a second read.
    let two = "(do (call \"read_file\" {\"path\": \"rows.json\"}) (call \"read_file\" {\"path\": \"sum.lisp\"}) 1)";
    checked(run(
        root,
        &["lisp", "run", "-e", two, "--record", "two.jsonl"],
    ));
    let changed = "(do (call \"read_file\" {\"path\": \"rows.json\"}) (/ 1 0))";
    fails(
        &run(
            root,
            &["lisp", "run", "-e", changed, "--replay", "two.jsonl"],
        ),
        1,
        "division by zero; two.jsonl has 1 more events",
    );
    // a session's goal tools are refused as a session refuses them.
    fails(
        &run(root, &["lisp", "run", "-e", "(call \"get_goal\" {})"]),
        1,
        "code mode cannot call get_goal",
    );
}

#[test]
fn lisp_debugs_what_its_run_was_answered_whatever_became_of_the_file() {
    let dir = lisp_fixture();
    let root = dir.path();
    // a recording of another program, which this program puts in place of
    // its own while it runs.
    checked(run(
        root,
        &["lisp", "run", "-e", "(+ 1 2)", "--record", "other.jsonl"],
    ));
    let other = fs::read_to_string(root.join("other.jsonl")).unwrap();
    let source = format!(
        "(do (call \"write_file\" {{\"path\": \"own.jsonl\", \"content\": {}}}) 7)",
        serde_json::to_string(&other).unwrap()
    );
    let session = checked(run(
        root,
        &[
            "lisp",
            "debug",
            "-e",
            &source,
            "--record",
            "own.jsonl",
            "-ex",
            "run",
            "-ex",
            "quit",
        ],
    ));
    let stdout = String::from_utf8(session.stdout).unwrap();
    let stderr = String::from_utf8(session.stderr).unwrap();
    assert!(stdout.contains("the program finished: 7"), "{stdout}");
    assert!(stderr.contains("(1 recorded)"), "{stderr}");
    assert!(!stderr.contains("does not repeat"), "{stderr}");
}

#[test]
fn lisp_debugs_a_recorded_program_from_piped_commands() {
    let dir = lisp_fixture();
    let root = dir.path();
    checked(run(
        root,
        &["lisp", "run", "-f", "sum.lisp", "--record", "sum.jsonl"],
    ));
    // commands come from each -ex, then from standard input, empty here.
    let session = checked(run(
        root,
        &[
            "lisp",
            "debug",
            "-f",
            "sum.lisp",
            "--replay",
            "sum.jsonl",
            "-ex",
            "break total",
            "-ex",
            "run",
            "-ex",
            "bt",
            "-ex",
            "reverse-step",
        ],
    ));
    assert_eq!(
        String::from_utf8(session.stdout).unwrap(),
        "(ev-lisp) break total\nbreakpoint 1 at line 2, column 3\n(ev-lisp) run\nbreakpoint 1\ntick 11, line 2, column 3, in total\n2\t  (sum row rows (get row \"n\")))\n\t  ^^^^^^^^^^^^^^^^^^^^^^^^^^^^\n(ev-lisp) bt\n#0  total (rows=[{\"n\":2},{\"n\":5}]), line 3\n#1  the program\n(ev-lisp) reverse-step\ntick 9, line 3, column 1\n3\t(total (json (get (call \"read_file\" {\"path\": \"rows.json\"}) \"data\" \"content\")))\n\t^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^\n"
    );
    // without a recording the program runs once against the tools first.
    let live = checked(run(
        root,
        &["lisp", "debug", "-f", "sum.lisp", "-ex", "continue"],
    ));
    assert_eq!(
        String::from_utf8(live.stdout).unwrap(),
        "(ev-lisp) continue\ntick 28: the program finished: 7\n"
    );
    for (args, message) in [
        (&["lisp", "frob"][..], "unknown ev lisp command frob"),
        (
            &["lisp", "run"],
            "give the program with -f FILE or -e SOURCE",
        ),
        (
            &["lisp", "run", "-e", "1", "--ex", "c"],
            "unknown argument --ex",
        ),
        (
            &["lisp", "run", "-e", "1", "--record", "a", "--replay", "b"],
            "--record and --replay exclude each other",
        ),
        (
            &["lisp", "debug", "-f", "-"],
            "the debugger reads its commands from standard input",
        ),
    ] {
        fails(&run(root, args), 2, message);
    }
    assert!(!root.join("state").exists());
}

#[test]
fn lisp_recordings_are_private_even_when_replacing_an_output() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = lisp_fixture();
    let root = dir.path();
    for mode in ["run", "debug"] {
        let path = root.join("output.jsonl");
        for replace in [false, true] {
            if replace {
                fs::write(&path, "not a recording").unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            }
            let mut args = vec!["lisp", mode, "-f", "sum.lisp", "--record", "output.jsonl"];
            if mode == "debug" {
                args.extend(["-ex", "quit"]);
            }
            checked(run(root, &args));
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600,
                "{mode}, replace={replace}"
            );
            let replay = checked(run(
                root,
                &["lisp", "run", "-f", "sum.lisp", "--replay", "output.jsonl"],
            ));
            assert_eq!(replay.stdout, b"7\n");
        }
        fs::remove_file(path).unwrap();
    }
}

#[test]
#[allow(unsafe_code)]
fn lisp_repeated_signals_stop_the_shell_without_a_late_write() {
    let mut failures = Vec::new();
    for mode in ["run", "debug"] {
        for signal in [libc::SIGINT, libc::SIGTERM] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let source = r#"(call "shell" {"command":"trap '' TERM; (sleep 1; touch late) & echo $$ > pid.tmp; mv pid.tmp pid; wait" "yield_ms":10000})"#;
            let mut ev = command(root)
                .args(["lisp", mode, "-e", source])
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            let shell = loop {
                if let Ok(pid) = fs::read_to_string(root.join("pid")) {
                    break pid.trim().parse::<i32>().unwrap();
                }
                assert!(
                    ev.try_wait().unwrap().is_none(),
                    "{mode} exited before starting the shell"
                );
                if Instant::now() >= deadline {
                    ev.kill().unwrap();
                    ev.wait().unwrap();
                    panic!("{mode} did not start the shell");
                }
                std::thread::sleep(Duration::from_millis(5));
            };
            let pid = i32::try_from(ev.id()).unwrap();
            // SAFETY: these are the fixture's child and shell group.
            unsafe {
                assert_eq!(libc::getpgid(shell), shell);
                assert_ne!(pid, shell);
                assert_eq!(libc::kill(pid, signal), 0);
                std::thread::sleep(Duration::from_millis(20));
                if ev.try_wait().unwrap().is_none() {
                    let _ = libc::kill(pid, signal);
                }
            }
            let status = exit_of_signalled(&mut ev);
            // SAFETY: probe the fixture shell, then clean up if the test failed.
            let alive = unsafe { libc::kill(shell, 0) == 0 };
            std::thread::sleep(Duration::from_millis(1050));
            let late = root.join("late").exists();
            if alive {
                // SAFETY: the group was created by this fixture.
                unsafe { libc::kill(-shell, libc::SIGKILL) };
            }
            if status.signal() != Some(signal) || alive || late {
                failures.push(format!(
                    "{mode} {signal}: {status}, shell alive={alive}, late write={late}"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

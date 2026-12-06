//! The binary, end to end, against a scratch `EV_STATE` it never shares.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use ev_desk::instance::{Identity, Instance, Request, Role};
use ev_desk::paths::Env;

/// A short scratch root: the instance socket must fit `sun_path`.
struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new() -> Self {
        let real = std::fs::canonicalize("/tmp").expect("/tmp");
        Self(
            tempfile::Builder::new()
                .prefix("evd")
                .tempdir_in(real)
                .expect("temp dir"),
        )
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn vars(&self) -> [(&'static str, PathBuf); 4] {
        [
            ("HOME", self.path("home")),
            ("EV_STATE", self.path("state")),
            ("EV_HOME", self.path("ev")),
            ("CODEX_HOME", self.path("codex")),
        ]
    }

    /// The viewer, with only this scratch's environment.
    fn run(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ev-view"));
        command
            .args(args)
            .env_clear()
            .envs(self.vars())
            .stdin(Stdio::null());
        command.output().expect("run ev-view")
    }

    /// The viewer as Launch Services starts it for `ev open` and `ev desk`:
    /// the scratch paths, the caller's PATH and its login-path choice.
    fn run_as_launched(&self, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ev-view"));
        command
            .args(args)
            .env_clear()
            .envs(self.vars())
            .env("EV_LOGIN_PATH", "0")
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null());
        command.output().expect("run ev-view")
    }

    fn identity(&self) -> Identity {
        let map: HashMap<OsString, OsString> = self
            .vars()
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        let env = Env::from_map(&map, || Ok(PathBuf::from("/"))).expect("env");
        Identity::from_env(&env).expect("identity")
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../ev-protocol/tests/fixtures")
        .join(name)
}

#[test]
fn an_unknown_command_prints_usage_and_exits_2() {
    let scratch = Scratch::new();
    let output = scratch.run(&["bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        text(&output.stderr).starts_with("usage: ev-view"),
        "{output:?}"
    );
    assert_eq!(output.stdout.len(), 0);
}

#[test]
fn a_bad_dump_prints_its_own_usage_and_exits_2() {
    let scratch = Scratch::new();
    let output = scratch.run(&["dump", "--bogus"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = text(&output.stderr);
    assert!(stderr.contains("unexpected dump option"), "{stderr}");
    assert!(stderr.contains("usage: ev-view dump"), "{stderr}");
    let help = scratch.run(&["dump", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(text(&help.stdout).starts_with("usage: ev-view dump"));
}

#[test]
fn dump_prints_a_journal() {
    let scratch = Scratch::new();
    let journal = fixture("shell.jsonl");
    let output = scratch.run(&["dump", journal.to_str().expect("utf-8 path")]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output.stderr));
    let golden = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/shell.txt"),
    )
    .expect("golden");
    assert_eq!(text(&output.stdout), golden);
    let missing = scratch.run(&["dump", "/definitely/not/here.jsonl"]);
    assert_eq!(missing.status.code(), Some(1));
    assert!(text(&missing.stderr).starts_with("ev-view: open /definitely/not/here.jsonl"));
}

#[test]
fn sessions_without_a_server_fails_cleanly_and_quickly() {
    let scratch = Scratch::new();
    let start = Instant::now();
    let output = scratch.run(&["sessions"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(stderr.starts_with("ev-view: local ev server: "), "{stderr}");
    assert!(start.elapsed() < Duration::from_secs(15));
    // a live dump needs the same server.
    let live = scratch.run(&["dump", "--live", "abc"]);
    assert_eq!(live.status.code(), Some(1));
    assert!(text(&live.stderr).contains("local ev server"));
}

#[test]
fn a_second_launch_hands_its_request_to_the_owner_and_exits_0() {
    let scratch = Scratch::new();
    let Role::Owner(mut owner) = Instance::acquire(&scratch.identity()).expect("acquire") else {
        panic!("expected to own the instance");
    };
    let requests = owner.requests().expect("requests");
    let id = "0123456789abcdef0123456789abcdef";
    let cases: [(&[&str], Request); 4] = [
        (&[], Request::Activate),
        (&["settings"], Request::Settings),
        (
            &["open", "abc"],
            Request::Open {
                session: "abc".into(),
            },
        ),
        (
            &["open", "--local", id],
            Request::OpenLocal { session: id.into() },
        ),
    ];
    for (args, expected) in cases {
        let output = scratch.run(args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&output.stderr)
        );
        let got = requests
            .recv_timeout(Duration::from_secs(5))
            .expect("a request");
        assert_eq!(got, expected, "{args:?}");
    }
}

// without the feature no case is registered; with it the next test runs
#[cfg(not(feature = "perf"))]
#[test]
fn no_perf_cases_without_the_feature() {
    let scratch = Scratch::new();
    let output = scratch.run(&["perf"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("no perf cases are registered"));
}

// `--list` exits 0 and names only cases that are registered, while a
// prefix that matches nothing is a usage error (exit 2), so this fails if
// the case is not wired in.
#[cfg(feature = "perf")]
#[test]
fn perf_registers_the_live_slot_case() {
    let scratch = Scratch::new();
    let output = scratch.run(&["perf", "--list", "live.slot.load"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let listed = text(&output.stdout);
    assert!(
        listed.lines().any(|name| name == "live.slot.load"),
        "{listed:?}"
    );
}

/// A newly launched app hands off to the owner if another launch already
/// won the lock, using the same environment the CLI passes to it.
#[test]
fn every_window_form_is_accepted_with_the_environment_ev_adds() {
    let scratch = Scratch::new();
    let Role::Owner(mut owner) = Instance::acquire(&scratch.identity()).expect("acquire") else {
        panic!("expected to own the instance");
    };
    let requests = owner.requests().expect("requests");
    let id = "0123456789abcdef0123456789abcdef";
    for args in [
        vec![],
        vec!["settings"],
        vec!["open", "abc"],
        vec!["open", id],
        vec!["open", "--local", id],
    ] {
        let output = scratch.run_as_launched(&args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&output.stderr)
        );
        requests
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| panic!("{args:?}: no request reached the owner"));
    }
}

#[cfg(target_os = "macos")]
#[test]
fn cli_handoff_probes_without_starting_a_server_or_creating_state() {
    let scratch = Scratch::new();
    let target = scratch.path("nested/file with spaces.md");
    let args = [
        "__handoff",
        "__local",
        "file",
        "new",
        target.to_str().unwrap(),
    ];
    assert_eq!(scratch.run(&args).status.code(), Some(3));
    assert!(!scratch.path("state").exists());

    let Role::Owner(mut owner) = Instance::acquire(&scratch.identity()).expect("acquire") else {
        panic!("expected to own the instance");
    };
    let requests = owner.requests().expect("requests");
    assert_eq!(scratch.run(&args).status.code(), Some(0));
    let Request::Editor { target: opened } = requests
        .recv_timeout(Duration::from_secs(5))
        .expect("editor handoff")
    else {
        panic!("expected an editor handoff");
    };
    assert_eq!(opened.path, target.to_str().unwrap());
    assert!(opened.new_window);
    assert!(!scratch.path("state/ev.sock").exists());
    assert!(!scratch.path("state/sessions").exists());

    let bad = scratch.run(&["__handoff", "__local", "file", "reuse", "/"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(requests.try_recv().is_err());
}

#[test]
fn sessions_and_dump_run_without_a_window_under_the_launch_environment() {
    let scratch = Scratch::new();
    let journal = fixture("shell.jsonl");
    let journal = journal.to_str().expect("utf-8 path");
    // dump FILE, with --full before or after, and `--` before the file
    for args in [
        vec!["dump", journal],
        vec!["dump", "--full", journal],
        vec!["dump", journal, "--full"],
        vec!["dump", "--full", "--", journal],
    ] {
        let output = scratch.run_as_launched(&args);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&output.stderr)
        );
        assert!(!output.stdout.is_empty(), "{args:?}");
    }
    // the commands that need the server say so and exit 1; no window opens
    for args in [
        vec!["sessions"],
        vec!["dump", "--live", "abc"],
        vec!["dump", "--full", "--live", "abc"],
        vec!["dump", "abc", "--live"],
        vec!["dump", "--live", "--", "abc"],
    ] {
        let output = scratch.run_as_launched(&args);
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(
            text(&output.stderr).starts_with("ev-view: local ev server: "),
            "{args:?}: {}",
            text(&output.stderr)
        );
    }
}

#[test]
fn forms_the_cli_never_forwards_are_usage_errors_before_any_window() {
    let scratch = Scratch::new();
    let id = "0123456789abcdef0123456789abcdef";
    for args in [
        vec!["open"],
        vec!["open", "--local", "abc"],
        vec!["open", "--local"],
        vec!["open", "-x"],
        vec!["settings", "extra"],
        vec!["sessions", "extra"],
        vec!["showcase", "--sessions", "x"],
        vec!["showcase", "--screenshot", "/tmp/x"],
        // the private executable has no legacy --exec mode
        vec!["--exec"],
        vec!["/some/dir"],
        vec!["open", "--local", id, "extra"],
    ] {
        let output = scratch.run_as_launched(&args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(
            text(&output.stderr).starts_with("usage: ev-view"),
            "{args:?}"
        );
    }
}

/// The command whose window is not built answers, never hangs or
/// panic: the message says what is missing.
#[test]
fn commands_whose_window_is_not_built_exit_2_with_a_message() {
    let scratch = Scratch::new();
    let output = scratch.run(&["sound-test"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        text(&output.stderr).starts_with("ev-view: the window is not built yet"),
        "{}",
        text(&output.stderr)
    );
}

#[cfg(not(target_os = "macos"))]
#[test]
fn dictation_preview_requires_macos() {
    let output = Scratch::new().run(&["dictation-preview"]);
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        text(&output.stderr),
        "ev-view: dictation preview needs macOS\n"
    );
}

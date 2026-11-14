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
        let mut command = Command::new(env!("CARGO_BIN_EXE_ev-desk"));
        command
            .args(args)
            .env_clear()
            .envs(self.vars())
            .stdin(Stdio::null());
        command.output().expect("run ev-desk")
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
        text(&output.stderr).starts_with("usage: ev-desk"),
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
    assert!(stderr.contains("usage: ev-desk dump"), "{stderr}");
    let help = scratch.run(&["dump", "--help"]);
    assert_eq!(help.status.code(), Some(0));
    assert!(text(&help.stdout).starts_with("usage: ev-desk dump"));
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
    assert!(text(&missing.stderr).starts_with("ev-desk: open /definitely/not/here.jsonl"));
}

#[test]
fn sessions_without_a_server_fails_cleanly_and_quickly() {
    let scratch = Scratch::new();
    let start = Instant::now();
    let output = scratch.run(&["sessions"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = text(&output.stderr);
    assert!(stderr.starts_with("ev-desk: local ev server: "), "{stderr}");
    assert!(start.elapsed() < Duration::from_secs(15));
    // a live dump needs the same server.
    let live = scratch.run(&["dump", "--live", "abc"]);
    assert_eq!(live.status.code(), Some(1));
    assert!(text(&live.stderr).contains("local ev server"));
}

#[test]
fn the_window_is_not_built_yet() {
    let scratch = Scratch::new();
    let output = scratch.run(&[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("the window is not built yet"));
    // the instance is released: the state holds no live owner.
    let Role::Owner(_) = Instance::acquire(&scratch.identity()).expect("acquire") else {
        panic!("the exited viewer still owns the instance");
    };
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

#[test]
fn no_perf_cases_without_the_feature() {
    if cfg!(feature = "perf") {
        return;
    }
    let scratch = Scratch::new();
    let output = scratch.run(&["perf"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("no perf cases are registered"));
}

#[cfg(feature = "perf")]
#[test]
fn perf_runs_the_registered_cases_against_a_baseline_path() {
    let scratch = Scratch::new();
    let baseline = scratch.path("baseline.json");
    let output = scratch.run(&[
        "perf",
        &format!("--baseline={}", baseline.display()),
        "live.slot.load",
        "--rounds=1",
    ]);
    // no baseline: the harness reports and does not crash or hang.
    assert!(matches!(output.status.code(), Some(0..=2)), "{output:?}");
    assert!(
        text(&output.stdout).contains("live.slot.load")
            || text(&output.stderr).contains("live.slot.load")
    );
}

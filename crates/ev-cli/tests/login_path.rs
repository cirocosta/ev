//! An app launch, `ev view --exec` with `EV_LOGIN_PATH=1`, gives the viewer
//! the `PATH` of the login shell. A fake shell and a fake viewer stand in
//! for the real ones, so no profile of this machine runs.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// What the launcher leaves in `PATH` before it runs `ev view --exec`.
const BARE: &str = "/usr/bin:/bin";

/// Makes `path` an executable script. `cp` writes it: a file this process
/// had open for writing may still be open in a child that another test
/// forked, and the system refuses to run such a file.
fn script(path: &Path, body: &str) {
    let text = path.with_extension("text");
    fs::write(&text, body).unwrap();
    assert!(
        Command::new("cp")
            .args([&text, path])
            .status()
            .unwrap()
            .success()
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A private `ev` with a viewer beside it that prints the `PATH` it got,
/// and a login shell that reports the one in `shell.path`.
struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new(login: &str) -> Self {
        // beside the built ev, so that a hard link can stand in for a copy.
        let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        // a viewer built beside the real ev would be started instead.
        fs::hard_link(env!("CARGO_BIN_EXE_ev"), bin.join("ev")).unwrap();
        script(&bin.join("ev-view"), "#!/bin/sh\nprintf '%s' \"$PATH\"\n");
        let fixture = Self { root };
        // a banner before the answer, as a profile prints one.
        script(
            &fixture.shell(),
            "#!/bin/sh\necho ran >>\"$0.runs\"\necho 'welcome, PATH=/not/this'\n[ ! -p \"$0.gate\" ] || cat \"$0.gate\" >/dev/null\nPATH=$(cat \"$0.path\")\neval \"$4\"\n",
        );
        fixture.report(login);
        fixture
    }

    fn shell(&self) -> PathBuf {
        self.root.path().join("zsh")
    }

    /// Changes what the login shell reports from now on.
    fn report(&self, login: &str) {
        fs::write(self.shell().with_extension("path"), login).unwrap();
    }

    /// How many times the login shell ran.
    fn runs(&self) -> usize {
        fs::read_to_string(self.shell().with_extension("runs"))
            .map_or(0, |runs| runs.lines().count())
    }

    fn cache(&self) -> PathBuf {
        self.root.path().join("state/login-path")
    }

    /// Waits for the refresh that a launch left behind. It is no child of
    /// this test, so only the cache shows that it is done. The bound is far
    /// more than a refresh takes; it only ends a test that would hang.
    #[track_caller]
    fn cached(&self, login: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        while fs::read_to_string(self.cache()).ok().as_deref() != Some(login) {
            assert!(Instant::now() < until, "the cache never held {login}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The `PATH` the viewer of one launch got.
    fn launch(&self, login_path: Option<&str>) -> String {
        let root = self.root.path();
        let mut ev = Command::new(root.join("bin/ev"));
        ev.args(["view", "--exec", "showcase"])
            .env_clear()
            .env("HOME", root)
            .env("EV_STATE", root.join("state"))
            .env("EV_HOME", root.join("home"))
            .env("CODEX_HOME", root.join("codex"))
            .env("SHELL", self.shell())
            .env("PATH", BARE);
        if let Some(value) = login_path {
            ev.env("EV_LOGIN_PATH", value);
        }
        let output = ev.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_preview_forwards_the_socket_and_preserves_viewer_exit_status() {
    let fixture = Fixture::new(BARE);
    let root = fixture.root.path();
    let bin = root.join("bin");
    script(
        &bin.join("ev-view"),
        "#!/bin/sh\nprintf '%s' \"$SDL_VIDEODRIVER\" >&2\nprintf '%s\\n' \"$@\"\nexit 42\n",
    );
    // A server launch against this path would fail before reaching the viewer.
    let state = root.join("not a directory");
    fs::write(&state, "").unwrap();
    for (args, driver) in [
        (&["--linux-preview", "--demo"][..], None),
        (
            &["--linux-preview", "--socket", "/tmp/a b.sock"],
            Some("wayland"),
        ),
    ] {
        let mut cli = Command::new(bin.join("ev"));
        cli.arg("view")
            .args(args)
            .env_clear()
            .env("HOME", root)
            .env("PATH", BARE)
            .env("EV_STATE", &state);
        if let Some(value) = driver {
            cli.env("SDL_VIDEODRIVER", value);
        }
        let output = cli.output().unwrap();
        assert_eq!(output.status.code(), Some(42), "{output:?}");
        assert_eq!(output.stderr, driver.unwrap_or("x11").as_bytes());
        assert_eq!(
            String::from_utf8(output.stdout)
                .unwrap()
                .lines()
                .collect::<Vec<_>>(),
            args
        );
    }
}

#[test]
fn an_app_launch_gives_the_viewer_the_login_path() {
    let fixture = Fixture::new("/login/bin:/usr/bin:/login/tools");
    let merged = "/login/bin:/usr/bin:/login/tools:/bin";
    // a first launch waits only so long for its refresh. on a busy machine
    // the refresh may take longer, and the launch then keeps its PATH.
    let first = fixture.launch(Some("1"));
    assert!(first == merged || first == BARE, "{first}");
    // in either case the refresh asked the shell once and cached its
    // answer, and the launch after it has that.
    fixture.cached("/login/bin:/usr/bin:/login/tools");
    assert_eq!(fixture.runs(), 1);
    fixture.report("/login/next");
    assert_eq!(fixture.launch(Some("1")), merged);
    fixture.cached("/login/next");
}

#[test]
fn a_launch_does_not_wait_for_a_slow_shell() {
    let fixture = Fixture::new("/login/bin");
    // the shell stays at this gate until the launch went on without it.
    let gate = fixture.shell().with_extension("gate");
    assert!(
        Command::new("mkfifo")
            .arg(&gate)
            .status()
            .unwrap()
            .success()
    );
    let started = Instant::now();
    assert_eq!(fixture.launch(Some("1")), BARE);
    assert!(started.elapsed() >= Duration::from_secs(2));
    // let through at once, the shell still has most of the refresh's time,
    // so the refresh carries on and the next launch has the answer.
    let (sender, opened) = mpsc::channel();
    let open = gate.clone();
    std::thread::spawn(move || sender.send(File::options().write(true).open(open).map(drop)));
    let waited = Duration::from_secs(60);
    opened
        .recv_timeout(waited)
        .expect("the shell is not at its gate")
        .unwrap();
    fs::remove_file(&gate).unwrap();
    fixture.cached("/login/bin");
    fixture.report("/login/next");
    assert_eq!(fixture.launch(Some("1")), "/login/bin:/usr/bin:/bin");
    fixture.cached("/login/next");
    assert_eq!(fixture.runs(), 2);
}

#[test]
fn a_profile_change_reaches_the_launch_after_the_next() {
    let fixture = Fixture::new("/changed/bin");
    fs::create_dir(fixture.root.path().join("state")).unwrap();
    fs::write(fixture.cache(), "/cached/bin").unwrap();
    // the cached answer serves the launch; only the refresh asks the shell.
    assert_eq!(fixture.launch(Some("1")), "/cached/bin:/usr/bin:/bin");
    fixture.cached("/changed/bin");
    assert_eq!(fixture.runs(), 1);
    fixture.report("/changed/again");
    assert_eq!(fixture.launch(Some("1")), "/changed/bin:/usr/bin:/bin");
    fixture.cached("/changed/again");
}

#[test]
fn a_launch_that_does_not_ask_runs_no_shell() {
    let fixture = Fixture::new("/login/bin");
    for login_path in [None, Some("0"), Some("")] {
        assert_eq!(fixture.launch(login_path), BARE);
    }
    assert_eq!(fixture.runs(), 0);
    assert!(!fixture.root.path().join("state").exists());
}

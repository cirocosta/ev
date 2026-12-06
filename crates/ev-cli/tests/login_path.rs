//! An app launch gives the server the login shell's `PATH`. A fake shell
//! answers the lookup and records what the resulting server passes to a
//! terminal, without running a profile from this machine.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ev_client::{Client, Create, Endpoint};
use ev_protocol::terminal;

/// What Launch Services leaves in `PATH` before Desk starts the server.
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

/// A scratch server and a login shell that reports the path in `zsh.path`.
struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new(login: &str) -> Self {
        // keep the server socket within macOS's Unix socket path limit.
        let root = tempfile::tempdir_in("/tmp").unwrap();
        fs::create_dir(root.path().join("home")).unwrap();
        fs::write(
            root.path().join("home/settings.json"),
            r#"{"tailscale":false,"mdns":false}"#,
        )
        .unwrap();
        let fixture = Self { root };
        script(
            &fixture.shell(),
            r#"#!/bin/sh
if [ "${EV_TERM-}" = 1 ]; then
    printf '%s' "$PATH" >"$0.received-tmp"
    /bin/mv "$0.received-tmp" "$0.received"
    exit
fi
echo ran >>"$0.runs"
echo 'welcome, PATH=/not/this'
[ ! -p "$0.gate" ] || /bin/cat "$0.gate" >/dev/null
PATH=$(/bin/cat "$0.path")
eval "$4"
"#,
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

    fn client(&self) -> Client {
        Client::new(
            Endpoint::Socket(self.root.path().join("state/ev.sock")),
            "test-login-path",
        )
    }

    fn command(&self) -> Command {
        let root = self.root.path();
        let mut ev = Command::new(env!("CARGO_BIN_EXE_ev"));
        ev.env_clear()
            .env("HOME", root)
            .env("EV_STATE", root.join("state"))
            .env("EV_HOME", root.join("home"))
            .env("CODEX_HOME", root.join("codex"))
            .env("SHELL", self.shell())
            .env("PATH", BARE);
        ev
    }

    /// The `PATH` a terminal inherited from a newly started server.
    fn launch(&self, login_path: Option<&str>) -> String {
        let received = self.shell().with_extension("received");
        match fs::remove_file(&received) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => panic!("remove terminal result: {error}"),
        }
        let mut ev = self.command();
        ev.arg("__app-server");
        if let Some(value) = login_path {
            ev.env("EV_LOGIN_PATH", value);
        }
        check(&mut ev);
        let client = self.client();
        let session = client
            .create(&Create {
                id: ev_client::new_input_id(),
                cwd: self.root.path().to_str().unwrap().to_owned(),
                ..Create::default()
            })
            .unwrap();
        client
            .create_terminal(
                &terminal::Create {
                    id: ev_client::new_input_id(),
                    session: session.id,
                    size: terminal::Size {
                        cols: 80,
                        rows: 24,
                        cell_width: 0,
                        cell_height: 0,
                    },
                },
                terminal::Appearance::Dark,
            )
            .unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        let path = loop {
            match fs::read_to_string(&received) {
                Ok(path) => break path,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => panic!("read terminal result: {error}"),
            }
            assert!(Instant::now() < until, "terminal never recorded PATH");
            std::thread::sleep(Duration::from_millis(10));
        };
        check(self.command().arg("stop"));
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if self.root.path().join("state/ev.sock").exists() {
            let _ = self.client().shutdown();
        }
    }
}

fn check(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_preview_forwards_the_socket_and_preserves_viewer_exit_status() {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let root = scratch.path();
    let bin = root.join("bin");
    let private = root.join("libexec/ev");
    fs::create_dir(&bin).unwrap();
    fs::create_dir_all(&private).unwrap();
    fs::hard_link(env!("CARGO_BIN_EXE_ev"), bin.join("ev")).unwrap();
    script(
        &private.join("ev-view"),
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
        cli.args(["desk", "linux-preview"])
            .args(&args[1..])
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
fn an_app_launch_gives_the_server_the_login_path() {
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
    assert!(!fixture.cache().exists());
}

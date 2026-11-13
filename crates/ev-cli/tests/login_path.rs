//! An app launch, `ev view --exec` with `EV_LOGIN_PATH=1`, gives the viewer
//! the `PATH` of the login shell. A fake shell and a fake viewer stand in
//! for the real ones, so no profile of this machine runs.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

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
        // a banner around the answer, as a profile prints one.
        script(
            &fixture.shell(),
            "#!/bin/sh\necho ran >>\"$0.runs\"\necho 'welcome, PATH=/not/this'\nPATH=$(cat \"$0.path\")\neval \"$4\"\necho goodbye\n",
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

#[test]
fn an_app_launch_gives_the_viewer_the_login_path() {
    let fixture = Fixture::new("/login/bin:/usr/bin:/login/tools");
    assert_eq!(
        fixture.launch(Some("1")),
        "/login/bin:/usr/bin:/login/tools:/bin"
    );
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

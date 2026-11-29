//! The installed app's server start. `make install` makes ev-view the
//! bundle's executable, so Finder, the Dock and `open` start the viewer
//! itself, with Launch Services' bare `PATH`, and no `ev view --exec` has
//! run before it. The CLI still owns the server: the viewer runs the
//! installed `ev __app-server` once, on a thread of its own, which gives
//! the server the login shell's `PATH` and starts it when absent. The
//! window does not wait for it; discovery finds the server once it
//! listens.
//!
//! The CLI is the one the installation names in the bundle, not whichever
//! `ev` comes first on `PATH`, so a different build on `PATH` cannot
//! start the server.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The CLI's hidden command (`view::APP_SERVER` in ev-cli).
pub const COMMAND: &str = "__app-server";
/// The bundle resource that holds the installed CLI's absolute path.
pub const RESOURCE: &str = "ev-cli";
/// What Launch Services leaves out of `PATH` that a tool install puts
/// tools in; appended, as the old bundle launcher did, for a launch whose
/// login shell gives no answer in time.
const TOOL_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// The installed CLI for the viewer at `exe`, when `exe` is the
/// executable of an installed app (`<app>/Contents/MacOS/ev-view`) whose
/// `Contents/Resources/ev-cli` names an absolute path. `None` for a
/// viewer run from the build directory or the self-contained archive,
/// whose launcher still runs the CLI first.
pub fn installed_cli(exe: &Path) -> Option<PathBuf> {
    let contents = exe.parent()?.parent()?;
    let named = std::fs::read_to_string(contents.join("Resources").join(RESOURCE)).ok()?;
    let cli = PathBuf::from(named.trim_end_matches('\n'));
    cli.is_absolute().then_some(cli)
}

/// The command that starts the server for a launch whose environment is
/// `var`: the CLI's stdout goes nowhere and its stderr to `log`. A launch
/// that did not say otherwise (Finder, the Dock) asks for the login
/// shell's `PATH` (`EV_LOGIN_PATH=1`); the `ev-view` wrapper passes `0`
/// with the caller's `PATH`, which is kept.
pub fn command(cli: &Path, var: impl Fn(&str) -> Option<OsString>, log: Stdio) -> Command {
    let mut command = Command::new(cli);
    command
        .arg(COMMAND)
        .env(
            "PATH",
            tool_path(var("PATH").as_deref(), var("HOME").as_deref()),
        )
        .env(
            "EV_LOGIN_PATH",
            var("EV_LOGIN_PATH").unwrap_or_else(|| "1".into()),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    command
}

/// `path` (`/usr/bin:/bin` when unset) with the usual tool directories
/// after it, and the CLI's own beside them, as the old launcher had.
fn tool_path(path: Option<&OsStr>, home: Option<&OsStr>) -> OsString {
    let mut out = OsString::from(
        path.filter(|p| !p.is_empty())
            .unwrap_or(OsStr::new("/usr/bin:/bin")),
    );
    for dir in TOOL_DIRS {
        out.push(":");
        out.push(dir);
    }
    if let Some(home) = home {
        for dir in ["/.cargo/bin", "/.local/bin"] {
            out.push(":");
            out.push(home);
            out.push(dir);
        }
    }
    out
}

/// Whether this launch should start the server: it is the installed
/// app's own launch, not one the CLI already prepared (`EV_VIEW_EXEC=1`,
/// set by `ev view --exec` and the wrapper's foreground commands).
pub fn wanted(var: impl Fn(&str) -> Option<OsString>) -> bool {
    var("EV_VIEW_EXEC").is_none_or(|value| value != "1")
}

/// Starts the server for the installed app, when this is its launch: the
/// CLI is found, run and waited for on a thread of its own, so neither
/// the bundle's files, the login shell nor the server's readiness holds
/// the main thread. Its failures land in `log`, the viewer's log.
pub fn start(log: &Path) {
    let var = |key: &str| std::env::var_os(key);
    if !wanted(var) {
        return;
    }
    // the bundle's resource and the log are read on the thread: the
    // first window needs neither to paint
    let path = log.to_path_buf();
    let spawned = std::thread::Builder::new()
        .name("ev server start".into())
        .spawn({
            let path = path.clone();
            move || {
                let Some(cli) = std::env::current_exe()
                    .ok()
                    .and_then(|exe| installed_cli(&exe))
                else {
                    return;
                };
                let log = crate::log::opened(&path).map_or_else(|_| Stdio::null(), Stdio::from);
                let var = |key: &str| std::env::var_os(key);
                match command(&cli, var, log).status() {
                    Ok(status) if status.success() => {}
                    Ok(status) => {
                        crate::log::note(&path, &format!("{} {COMMAND}: {status}", cli.display()));
                    }
                    Err(error) => {
                        crate::log::note(&path, &format!("cannot run {}: {error}", cli.display()));
                    }
                }
            }
        });
    if let Err(error) = spawned {
        crate::log::note(&path, &format!("cannot start the server thread: {error}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn env_of(command: &Command, key: &str) -> Option<OsString> {
        command
            .get_envs()
            .find(|(k, _)| *k == key)
            .and_then(|(_, v)| v.map(OsStr::to_owned))
    }

    #[test]
    fn the_installed_cli_is_the_one_the_bundle_names() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("ev.app/Contents");
        std::fs::create_dir_all(app.join("MacOS")).unwrap();
        std::fs::create_dir_all(app.join("Resources")).unwrap();
        let exe = app.join("MacOS/ev-view");
        // no resource: a build-directory or archive viewer starts nothing
        assert_eq!(installed_cli(&exe), None);
        std::fs::write(app.join("Resources/ev-cli"), "/opt/my bin/ev\n").unwrap();
        assert_eq!(installed_cli(&exe), Some(PathBuf::from("/opt/my bin/ev")));
        // a relative name could resolve against Finder's PATH or cwd
        std::fs::write(app.join("Resources/ev-cli"), "ev\n").unwrap();
        assert_eq!(installed_cli(&exe), None);
    }

    #[test]
    fn a_finder_launch_asks_for_the_login_path_and_keeps_tool_dirs() {
        let command = command(
            Path::new("/opt/bin/ev"),
            vars(&[("HOME", "/Users/me")]),
            Stdio::null(),
        );
        assert_eq!(command.get_program(), "/opt/bin/ev");
        assert_eq!(command.get_args().collect::<Vec<_>>(), [COMMAND]);
        assert_eq!(env_of(&command, "EV_LOGIN_PATH").unwrap(), "1");
        assert_eq!(
            env_of(&command, "PATH").unwrap(),
            "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin:/Users/me/.cargo/bin:/Users/me/.local/bin"
        );
    }

    #[test]
    fn a_wrapper_launch_keeps_the_callers_path_and_choice() {
        let command = command(
            Path::new("/opt/bin/ev"),
            vars(&[("PATH", "/caller/bin"), ("EV_LOGIN_PATH", "0")]),
            Stdio::null(),
        );
        assert_eq!(env_of(&command, "EV_LOGIN_PATH").unwrap(), "0");
        let path = env_of(&command, "PATH").unwrap();
        assert!(
            path.to_str().unwrap().starts_with("/caller/bin:"),
            "{path:?}"
        );
    }

    #[test]
    fn a_launch_the_cli_prepared_starts_no_server() {
        assert!(wanted(vars(&[])));
        assert!(wanted(vars(&[("EV_VIEW_EXEC", "0")])));
        assert!(!wanted(vars(&[("EV_VIEW_EXEC", "1")])));
    }
}

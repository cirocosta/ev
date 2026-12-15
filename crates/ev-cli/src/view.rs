//! Resolve directory launches before starting a viewer or creating a session.
use std::fs::OpenOptions;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ev_client::{Client, Create, SessionInfo};

use crate::{Error, Result, args::Args, selection::select};

pub struct Directory {
    pub path: PathBuf,
    pub resume: String,
}

/// The hidden command that the installed app's viewer runs at launch.
/// ev-view is the bundle's executable, so the CLI is no longer in the
/// app's exec chain; this is where it still gives the server the login
/// shell's `PATH` and starts it when absent. ev-view names the same
/// word (`bootstrap::COMMAND`).
pub const APP_SERVER: &str = "__app-server";

pub fn linux_preview(input: &[String]) -> bool {
    cfg!(target_os = "linux") && input.first().is_some_and(|word| word == "--linux-preview")
}

pub fn directory_args(input: &[String]) -> Result<Option<Args>> {
    if input.first().is_none_or(|word| {
        [
            "open", "review", "settings", "monitor", "sessions", "dump", "perf", "showcase",
        ]
        .contains(&word.as_str())
    }) {
        return Ok(None);
    }
    Args::plain(input, &["resume"], &[]).map(Some)
}

pub fn directory(args: &Args) -> Result<Directory> {
    if args.words.len() != 1 || args.words[0].is_empty() {
        return Err(Error::Usage(
            "use ev view DIR [--resume SESSION_ID] to open a directory session".into(),
        ));
    }
    let resume = args.get("resume");
    if args.has("resume")
        && (resume.is_empty()
            || resume.len() > 32
            || !ev_protocol::is_lower_hex(resume, resume.len()))
    {
        return Err(Error::Usage(
            "--resume requires a lowercase hexadecimal session ID or unique prefix".into(),
        ));
    }
    let path =
        std::fs::canonicalize(&args.words[0]).map_err(|error| Error::at(&args.words[0], error))?;
    if !path.is_dir() {
        return Err(Error::Usage("view directory must be a directory".into()));
    }
    Ok(Directory {
        path,
        resume: resume.to_owned(),
    })
}

pub fn window(input: &[String]) -> bool {
    input
        .first()
        .is_none_or(|word| !["sessions", "dump", "perf"].contains(&word.as_str()))
}

/// Whether `ev view` was asked for the window of one pull request, which an
/// installed app starts through Launch Services.
#[cfg(any(target_os = "macos", test))]
pub fn monitor(input: &[String]) -> bool {
    input.first().is_some_and(|word| word == "monitor")
}

/// Where the stderr of a viewer spawned for a window goes: the end of the
/// log its panic hook writes (`panic_log` in ev-view names the same file),
/// or nowhere when the log cannot be opened.
pub fn stderr(state: &Path) -> Stdio {
    let logs = state.join("logs");
    std::fs::create_dir_all(&logs)
        .and_then(|()| {
            OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .open(logs.join("view.log"))
        })
        .map_or_else(|_| Stdio::null(), Stdio::from)
}

pub fn needs_server(input: &[String]) -> bool {
    match input.first().map(String::as_str) {
        Some("perf" | "showcase") => false,
        Some("dump") => live_dump(&input[1..]),
        _ => true,
    }
}

fn live_dump(input: &[String]) -> bool {
    let mut live = false;
    let mut full = false;
    let mut target = false;
    let mut literal = false;
    for word in input {
        match word.as_str() {
            "--" if !literal => literal = true,
            "--live" if !literal && !live => live = true,
            "--full" if !literal && !full => full = true,
            word if !target && !word.is_empty() && (literal || !word.starts_with('-')) => {
                target = true;
            }
            _ => return false,
        }
    }
    live && target
}

pub fn session(
    client: &Client,
    directory: &Directory,
    environment: Vec<String>,
) -> Result<SessionInfo> {
    if !directory.resume.is_empty() {
        let session = select(client.list()?, &directory.resume, None, "local")?
            .ok_or_else(|| Error::Message(format!("no session {:?}", directory.resume)))?;
        check(&session, &directory.path)?;
        return Ok(session);
    }
    let request = Create {
        id: ev_client::new_input_id(),
        cwd: crate::utf8_path(&directory.path)?,
        env: environment,
        ..Create::default()
    };
    let result = (|| {
        let session = client.create(&request)?;
        if session.id != request.id {
            return Err(Error::Message(
                "the server returned a different session ID".into(),
            ));
        }
        check(&session, &directory.path)?;
        Ok(session)
    })();
    result.map_err(|error| Error::Message(format!("could not confirm session {} in {}: {error}; inspect ev sessions before retrying; if it exists, use ev view {} --resume {}", request.id, directory.path.display(), directory.path.display(), request.id)))
}

fn check(session: &SessionInfo, directory: &Path) -> Result<()> {
    if !ev_protocol::is_lower_hex(&session.id, 32) {
        return Err(Error::Message(
            "the server returned an invalid session ID".into(),
        ));
    }
    let wanted = std::fs::metadata(directory)?;
    let recorded = std::fs::metadata(&session.cwd)?;
    if !recorded.is_dir() || recorded.dev() != wanted.dev() || recorded.ino() != wanted.ino() {
        return Err(Error::Message(format!(
            "session {} uses directory {}, not {}",
            session.id,
            session.cwd,
            directory.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn strings(input: &[&str]) -> Vec<String> {
        input.iter().map(|word| (*word).to_owned()).collect()
    }
    #[test]
    fn only_window_launches_disable_opportunistic_upgrade() {
        for input in [vec![], vec!["open", "abc"], vec!["settings"], vec!["/tmp"]] {
            assert!(window(&strings(&input)));
        }
        for command in ["sessions", "dump", "perf"] {
            assert!(!window(&strings(&[command])));
        }
    }

    #[test]
    fn a_monitor_launch_is_a_window_not_a_directory() {
        let input = strings(&[
            "monitor",
            "--root",
            "/src/ev",
            "--repo",
            "example/ev",
            "--number",
            "42",
        ]);
        assert!(
            directory_args(&input).unwrap().is_none(),
            "monitor words are not a directory to open"
        );
        assert!(monitor(&input));
        assert!(window(&input));
        assert!(!monitor(&strings(&["/tmp"])));
        assert!(!monitor(&strings(&[])));
    }
    /// Runs a process that writes `line` to the viewer's stderr target.
    fn write_stderr(state: &Path, line: &str) {
        let status = std::process::Command::new("sh")
            .args(["-c", "echo \"$0\" >&2", line])
            .stderr(stderr(state))
            .status()
            .unwrap();
        assert!(status.success());
    }
    #[test]
    fn a_spawned_viewers_stderr_appends_to_the_log() {
        let state = tempfile::tempdir().unwrap();
        // the first launch makes the directory; the second must not truncate.
        write_stderr(state.path(), "first");
        write_stderr(state.path(), "second");
        let log = state.path().join("logs/view.log");
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "first\nsecond\n");
        let mode = std::fs::metadata(&log).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    #[test]
    fn a_log_that_cannot_open_discards_stderr() {
        let state = tempfile::tempdir().unwrap();
        // a file where the log's directory would be.
        let blocker = state.path().join("logs");
        std::fs::write(&blocker, "in the way").unwrap();
        write_stderr(state.path(), "lost");
        assert_eq!(std::fs::read_to_string(&blocker).unwrap(), "in the way");
    }
    #[test]
    fn reserved_viewer_commands_are_not_directory_paths() {
        for command in ["open", "settings", "sessions", "dump", "perf", "showcase"] {
            assert!(
                directory_args(&strings(&[command, "--arbitrary-viewer-flag"]))
                    .unwrap()
                    .is_none()
            );
        }
    }
    #[test]
    fn flags_before_directory_and_literal_reserved_directory_are_supported() {
        let parse = |input: &[&str]| directory(&directory_args(&strings(input))?.unwrap());
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().to_str().unwrap();
        let expected = temp.path().canonicalize().unwrap();
        let launch = parse(&["--resume", "abc", path]).unwrap();
        assert_eq!(launch.resume, "abc");
        assert_eq!(launch.path, expected);
        assert!(parse(&[path, "extra"]).is_err());
        assert!(parse(&[path, "--resume", "last"]).is_err());
        assert!(parse(&[path, "--resume="]).is_err());
        assert_eq!(parse(&["--", path]).unwrap().path, expected);
    }
    #[test]
    fn only_valid_live_dump_forms_start_the_server() {
        for input in [
            vec!["dump", "--full", "--live", "abc"],
            vec!["dump", "abc", "--live"],
            vec!["dump", "--live", "--", "abc"],
        ] {
            assert!(needs_server(&strings(&input)));
        }
        for input in [
            vec!["dump", "file"],
            vec!["dump", "--live"],
            vec!["dump", "--live", "a", "b"],
            vec!["dump", "--live", "--live", "a"],
            vec!["perf"],
            vec!["showcase"],
        ] {
            assert!(!needs_server(&strings(&input)));
        }
    }
}

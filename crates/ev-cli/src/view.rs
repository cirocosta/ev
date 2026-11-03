//! Resolve directory launches before starting a viewer or creating a session.
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use ev_client::{Client, Create, SessionInfo};

use crate::{Error, Result, args::Args, selection::select};

pub struct Directory {
    pub path: PathBuf,
    pub resume: String,
}

pub fn directory(input: &[String]) -> Result<Option<Directory>> {
    if input.first().is_none_or(|word| {
        ["open", "settings", "sessions", "dump", "perf"].contains(&word.as_str())
    }) {
        return Ok(None);
    }
    let args = Args::plain(input, &["resume"], &[])?;
    if args.words.len() != 1 || args.words[0].is_empty() {
        return Err(Error::Usage(
            "use ev view DIR [--resume SESSION_ID] to open a directory session".into(),
        ));
    }
    let resume = args.get("resume");
    if args.has("resume")
        && (resume.is_empty()
            || resume.len() > 32
            || !resume
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
    {
        return Err(Error::Usage(
            "--resume requires a lowercase hexadecimal session ID or unique prefix".into(),
        ));
    }
    let path = std::fs::canonicalize(&args.words[0])?;
    if !path.is_dir() {
        return Err(Error::Usage("view directory must be a directory".into()));
    }
    Ok(Some(Directory {
        path,
        resume: resume.to_owned(),
    }))
}

pub fn window(input: &[String]) -> bool {
    input
        .first()
        .is_none_or(|word| !["sessions", "dump", "perf"].contains(&word.as_str()))
}

pub fn needs_server(input: &[String]) -> bool {
    match input.first().map(String::as_str) {
        Some("perf") => false,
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
        let session = select(client.list()?, &directory.resume, None)?
            .ok_or_else(|| Error::Message(format!("no session {:?}", directory.resume)))?;
        check(&session, &directory.path)?;
        return Ok(session);
    }
    let request = Create {
        id: ev_client::new_input_id(),
        cwd: directory.path.to_string_lossy().into_owned(),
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
    if session.id.len() != 32
        || !session
            .id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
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
    fn reserved_viewer_commands_are_not_directory_paths() {
        for command in ["open", "settings", "sessions", "dump", "perf"] {
            assert!(
                directory(&strings(&[command, "--arbitrary-viewer-flag"]))
                    .unwrap()
                    .is_none()
            );
        }
    }
    #[test]
    fn flags_before_directory_and_literal_reserved_directory_are_supported() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().to_str().unwrap();
        let expected = temp.path().canonicalize().unwrap();
        let launch = directory(&strings(&["--resume", "abc", path]))
            .unwrap()
            .unwrap();
        assert_eq!(launch.resume, "abc");
        assert_eq!(launch.path, expected);
        assert!(directory(&strings(&[path, "extra"])).is_err());
        assert!(directory(&strings(&[path, "--resume", "last"])).is_err());
        assert!(directory(&strings(&[path, "--resume="])).is_err());
        assert_eq!(
            directory(&strings(&["--", path])).unwrap().unwrap().path,
            expected
        );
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
        ] {
            assert!(!needs_server(&strings(&input)));
        }
    }
}

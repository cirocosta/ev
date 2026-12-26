//! `ev --input` sessions and `ev volumes`.
use std::io::Write;
use std::ops::ControlFlow;

use ev_client::{Client, SessionInfo, VolumeInfo, VolumeInput};
use ev_protocol::peer::valid_session;

use crate::app::{App, session_settings};
use crate::{Error, Result, args::Args};

const USAGE: &str = "volumes accepts no arguments, show HANDLE, remove HANDLE, export HANDLE, or pull MACHINE HANDLE";

/// Creates a session whose volume is composed from `--input`s. Rerunning the
/// same command with `--id` resumes it instead of creating another.
pub fn create(client: &Client, args: &Args, local: bool) -> Result<SessionInfo> {
    let cwd = std::env::current_dir()?;
    let inputs = args
        .inputs
        .iter()
        .map(|spec| {
            let mut input = VolumeInput::parse(spec).map_err(Error::Usage)?;
            if !input.directory.is_empty() {
                // a relative directory is relative to where ev runs.
                input.directory = crate::utf8_path(&cwd.join(&input.directory))?;
            }
            Ok(input)
        })
        .collect::<Result<Vec<_>>>()?;
    if !local && inputs.iter().any(|input| !input.directory.is_empty()) {
        // a remote server would read its own directory of that name.
        for spec in &args.inputs {
            if let Some((_, path)) = spec.split_once("=dir:")
                && !std::path::Path::new(path).is_absolute()
            {
                return Err(Error::Usage(format!(
                    "--input {spec} is relative; a server takes dir: only as an absolute path over its own socket (for example, ssh:); otherwise use git: or volume:"
                )));
            }
        }
    }
    let mut request = client.volume_session_request(Vec::new())?;
    if args.has("id") {
        if !valid_session(args.get("id")) {
            return Err(Error::Usage("--id takes a full session ID".into()));
        }
        args.get("id").clone_into(&mut request.id);
    }
    request.inputs = inputs;
    session_settings(client, args, &mut request.settings)?;
    say!(
        "ev: session {}; if this fails, rerun with --id {}",
        request.id,
        request.id
    );
    let session = client.create_volume_session(&request, report)?;
    if let Some(volume) = &session.volume {
        say!("ev: volume {} at {}", volume.handle, session.cwd);
    }
    Ok(session)
}

impl App {
    pub fn volumes(input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote"], &[])?;
        let app = Self::find()?;
        let words = args.words.iter().map(String::as_str).collect::<Vec<_>>();
        // a mistake needs no server, and is reported before any machine error.
        if !matches!(
            words.as_slice(),
            [] | ["show" | "remove" | "export", _] | ["pull", _, _]
        ) {
            return Err(Error::Usage(USAGE.into()));
        }
        let client = app.connect(args.get("remote"))?;
        match words.as_slice() {
            [] => {
                for volume in client.volumes()? {
                    writeln!(std::io::stdout(), "{}", line(&volume))?;
                }
            }
            ["show", handle] => {
                let volume = client.volume(handle)?;
                let mut out = std::io::stdout();
                writeln!(out, "{}", line(&volume))?;
                writeln!(out, "path\t{}", volume.path)?;
                for (key, value) in &volume.labels {
                    writeln!(out, "{key}\t{value}")?;
                }
            }
            ["remove", handle] => client.remove_volume(handle)?,
            ["export", handle] => {
                if std::io::IsTerminal::is_terminal(&std::io::stdout()) {
                    return Err(Error::Usage(
                        "export writes a tar stream; redirect it to a file".into(),
                    ));
                }
                let mut archive = client.export_volume(handle)?;
                let mut out = std::io::stdout().lock();
                // a reader gone midway leaves a truncated archive, which
                // must fail rather than end quietly as a text listing does.
                std::io::copy(&mut archive, &mut out)
                    .and_then(|_| out.flush())
                    .map_err(|error| Error::Message(format!("export: {error}")))?;
            }
            ["pull", machine, handle] => {
                let volume = client.pull_volume(machine, handle, report)?;
                writeln!(std::io::stdout(), "{}", volume.handle)?;
            }
            _ => return Err(Error::Usage(USAGE.into())),
        }
        Ok(())
    }
}

fn report(progress: Option<&str>) -> ControlFlow<()> {
    if let Some(message) = progress {
        say!("ev: {message}");
    }
    ControlFlow::Continue(())
}

/// handle, creation time and copy mode, then what the labels say it holds.
fn line(volume: &VolumeInfo) -> String {
    let labels = &volume.labels;
    let describe = if let Some(session) = labels.get("session") {
        format!("session {session}")
    } else if let (Some(repository), Some(commit)) =
        (labels.get("repository"), labels.get("commit"))
    {
        format!("{repository}@{}", &commit[..commit.floor_char_boundary(12)])
    } else {
        String::new()
    };
    let describe = match labels.get("origin") {
        Some(origin) => format!("{describe} (from {origin})")
            .trim_start()
            .to_owned(),
        None => describe,
    };
    // labels and fields come from the server; a tab or newline in one
    // would shift columns or forge a row.
    let single = crate::selection::single_line;
    format!(
        "{}\t{}\t{}\t{}",
        single(&volume.handle),
        crate::time::volume(&volume.created),
        single(&volume.copy_mode),
        single(&describe)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_lines_survive_odd_labels() {
        let volume: VolumeInfo = serde_json::from_value(serde_json::json!({
            "handle": "h", "path": "/p", "copy_mode": "copy",
            "created": "2026-01-01T00:00:00Z",
            "labels": {"repository": "r\tforged\nrow", "commit": "abcdefghijkéz"}
        }))
        .unwrap();
        let line = line(&volume);
        assert_eq!(line.matches('\t').count(), 3, "{line}");
        assert!(!line.contains('\n'), "{line}");
        assert!(line.ends_with("r forged row@abcdefghijk"), "{line}");
    }
}

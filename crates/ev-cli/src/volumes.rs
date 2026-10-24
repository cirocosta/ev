//! `ev --input` sessions and `ev volumes`.
use std::io::Write;
use std::ops::ControlFlow;

use ev_client::{Client, SessionInfo, VolumeInfo, VolumeInput};

use crate::app::{App, no_words, session_settings, valid_id};
use crate::{Error, Result, args::Args};

const USAGE: &str = "volumes accepts no arguments, show HANDLE, remove HANDLE, export HANDLE, or pull MACHINE HANDLE";

/// Creates a session whose volume is composed from `--input`s. Rerunning the
/// same command with `--id` resumes it instead of creating another.
pub fn create(client: &Client, args: &Args) -> Result<SessionInfo> {
    let inputs = args
        .all("input")
        .iter()
        .map(|spec| VolumeInput::parse(spec).map_err(Error::Usage))
        .collect::<Result<Vec<_>>>()?;
    let mut request = client.volume_session_request(inputs)?;
    if args.has("id") {
        if !valid_id(args.get("id")) {
            return Err(Error::Usage("--id takes a full session ID".into()));
        }
        args.get("id").clone_into(&mut request.id);
    }
    session_settings(client, args, &mut request.settings)?;
    eprintln!(
        "ev: session {}; if this fails, rerun with --id {}",
        request.id, request.id
    );
    let session = client.create_volume_session(&request, report)?;
    if let Some(volume) = &session.volume {
        eprintln!("ev: volume {} at {}", volume.handle, session.cwd);
    }
    Ok(session)
}

impl App {
    pub fn volumes(&self, input: &[String]) -> Result<()> {
        let args = Args::plain(input, &["remote"], &[])?;
        let client = self.connect(args.get("remote"))?;
        match args
            .words
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            [] => {
                no_words(&args)?;
                for volume in client.volumes()? {
                    println!("{}", line(&volume));
                }
            }
            ["show", handle] => {
                let volume = client.volume(handle)?;
                println!("{}", line(&volume));
                println!("path\t{}", volume.path);
                for (key, value) in &volume.labels {
                    println!("{key}\t{value}");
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
                std::io::copy(&mut archive, &mut out)?;
                out.flush()?;
            }
            ["pull", machine, handle] => {
                let volume = client.pull_volume(machine, handle, report)?;
                println!("{}", volume.handle);
            }
            _ => return Err(Error::Usage(USAGE.into())),
        }
        Ok(())
    }
}

fn report(progress: Option<&str>) -> ControlFlow<()> {
    if let Some(message) = progress {
        eprintln!("ev: {message}");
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
        format!("{repository}@{}", &commit[..commit.len().min(12)])
    } else {
        String::new()
    };
    let describe = match labels.get("origin") {
        Some(origin) => format!("{describe} (from {origin})")
            .trim_start()
            .to_owned(),
        None => describe,
    };
    format!(
        "{}\t{}\t{}\t{describe}",
        volume.handle, volume.created, volume.copy_mode
    )
}

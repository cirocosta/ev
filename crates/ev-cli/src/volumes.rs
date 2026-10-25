//! `ev --input` sessions and `ev volumes`.
use std::io::Write;
use std::ops::ControlFlow;

use ev_client::{Client, SessionInfo, VolumeInfo, VolumeInput};

use crate::app::{App, no_words, session_settings, valid_id};
use crate::{Error, Result, args::Args};

const USAGE: &str = "volumes accepts no arguments, show HANDLE, remove HANDLE, export HANDLE, or pull MACHINE HANDLE";

/// Creates a session whose volume is composed from `--input`s. Rerunning the
/// same command with `--id` resumes it instead of creating another.
pub fn create(client: &Client, args: &Args, local: bool) -> Result<SessionInfo> {
    let cwd = std::env::current_dir()?;
    let mut inputs = args
        .all("input")
        .iter()
        .map(|spec| {
            let mut input = VolumeInput::parse(spec).map_err(Error::Usage)?;
            if !input.directory.is_empty() {
                // a relative directory is relative to where ev runs.
                input.directory = cwd.join(&input.directory).to_string_lossy().into_owned();
            }
            Ok(input)
        })
        .collect::<Result<Vec<_>>>()?;
    if !local && inputs.iter().any(|input| !input.directory.is_empty()) {
        // a remote server would read its own directory of that name.
        for spec in args.all("input") {
            if let Some((_, path)) = spec.split_once("=dir:")
                && !std::path::Path::new(path).is_absolute()
            {
                return Err(Error::Usage(format!(
                    "--input {spec} names a directory on the server; give an absolute path"
                )));
            }
        }
    }
    let mut request = client.volume_session_request(Vec::new())?;
    if args.has("id") {
        if !valid_id(args.get("id")) {
            return Err(Error::Usage("--id takes a full session ID".into()));
        }
        args.get("id").clone_into(&mut request.id);
    }
    let mut image = args.get("image").to_owned();
    let guest = if args.has("pod") {
        Some("pod")
    } else if args.has("docker") {
        Some("container")
    } else {
        None
    };
    if let Some(noun) = guest
        && inputs.is_empty()
    {
        // the server names the directory as it copies it.
        eprintln!("ev: copying this directory into the {noun}; --input chooses other inputs");
        let directory = cwd.canonicalize()?;
        if image.is_empty()
            && let Some((file, named)) = crate::devcontainer::image(&directory)
        {
            eprintln!("ev: using image {named} from {file}; --image overrides it");
            image = named;
        }
        inputs.push(if local {
            VolumeInput {
                name: ".".into(),
                directory: directory.to_string_lossy().into_owned(),
                ..VolumeInput::default()
            }
        } else {
            send(client, &directory, &request.id)?
        });
    }
    request.inputs = inputs;
    if args.has("pod") {
        request.pod = Some(ev_client::PodRequest {
            context: args.get("pod").to_owned(),
            image,
        });
    } else if args.has("docker") {
        request.container = Some(ev_client::ContainerRequest {
            context: args.get("docker").to_owned(),
            image,
        });
    }
    session_settings(client, args, &mut request.settings)?;
    eprintln!(
        "ev: session {}; if this fails, rerun with --id {}",
        request.id, request.id
    );
    let session = client.create_volume_session(&request, report)?;
    // the session holds its own copy of a sent directory; drop the upload.
    if let Some(sent) = request
        .inputs
        .iter()
        .find(|input| input.volume == request.id)
        && client
            .volume(&sent.volume)
            .is_ok_and(|volume| uploaded(&volume))
    {
        let _ = client.remove_volume(&sent.volume);
    }
    announce(&session);
    Ok(session)
}

/// Say where a new session's files are and where its tools run.
fn announce(session: &SessionInfo) {
    if let Some(volume) = &session.volume {
        eprintln!("ev: volume {} at {}", volume.handle, session.cwd);
    }
    if let Some(pod) = &session.pod {
        eprintln!(
            "ev: tools run in pod {}/{} on {} ({})",
            pod.namespace, pod.name, pod.context, pod.image
        );
    }
    if let Some(container) = &session.container {
        eprintln!(
            "ev: tools run in container {} on {} ({})",
            container.name, container.context, container.image
        );
    }
}

/// Whether `volume` came from a client's upload, not from a session or a
/// pull: only those are reused for a retry and removed after creation.
fn uploaded(volume: &VolumeInfo) -> bool {
    volume.labels.get("origin").map(String::as_str) == Some("upload")
}

/// Upload `directory`, without what Git ignores, as a volume of a server
/// that cannot see it. The volume is named after the session, so rerunning
/// with `--id` finds the volume sent before instead of sending another.
fn send(client: &Client, directory: &std::path::Path, session: &str) -> Result<VolumeInput> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if directory == std::path::Path::new("/")
        || home.is_some_and(|home| home.starts_with(directory))
    {
        return Err(Error::Usage(format!(
            "sending {} would send your whole home directory; run from a project directory or name inputs with --input",
            directory.display()
        )));
    }
    // a retry with --id finds what the first attempt sent, and only that.
    if let Ok(volume) = client.volume(session)
        && uploaded(&volume)
    {
        return Ok(VolumeInput {
            name: ".".into(),
            volume: volume.handle,
            ..VolumeInput::default()
        });
    }
    let ignored = ev_store::volume::git_ignored(directory);
    // the archive goes through an unlinked file, not memory: a checkout's
    // history can be gigabytes.
    let mut archive = scratch_file()?;
    ev_store::volume::export_dir(directory, &ignored, &mut archive)
        .map_err(|error| Error::Message(error.to_string()))?;
    let length = std::io::Seek::stream_position(&mut archive)?;
    std::io::Seek::rewind(&mut archive)?;
    eprintln!("ev: sending {} MB to the server", length.div_ceil(1 << 20));
    let total = usize::try_from(length).unwrap_or(usize::MAX).max(1);
    let mut reported = 0;
    let volume = client.upload_volume(session, &archive, length, &mut |sent| {
        // a line per tenth keeps a slow link visible without noise.
        let tenth = sent * 10 / total;
        if tenth > reported && tenth < 10 {
            reported = tenth;
            eprintln!("ev: sent {}%", tenth * 10);
        }
    })?;
    Ok(VolumeInput {
        name: ".".into(),
        volume: volume.handle,
        ..VolumeInput::default()
    })
}

/// A private file that is gone from the file system once it is closed.
fn scratch_file() -> Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    let path = std::env::temp_dir().join(format!(
        ".ev-upload-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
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

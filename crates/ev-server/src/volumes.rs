//! Volume routes: inspection, removal, and tar streams between servers.
use crate::routes::{Call, Pending, Reply, done, json_response};
use crate::{App, error::ServerError};
use axum::body::{Body, Bytes};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::io::{self, Write};
use tokio_stream::wrappers::ReceiverStream;

const CHUNK: usize = 256 << 10;

pub(crate) fn describe(volume: &ev_store::volume::Volume) -> ev_protocol::VolumeInfo {
    ev_protocol::VolumeInfo {
        handle: volume.handle.clone(),
        copy_mode: match volume.copy {
            ev_store::volume::Copy::None => "none",
            ev_store::volume::Copy::Reflink => "reflink",
            ev_store::volume::Copy::Copy => "copy",
        }
        .into(),
        labels: volume.labels.clone(),
        created: volume.created.clone(),
        path: volume.path.to_string_lossy().into_owned(),
    }
}

pub(crate) fn list(call: &Call) -> Reply {
    let volumes = call
        .app
        .sessions
        .list_volumes()?
        .iter()
        .map(describe)
        .collect::<Vec<_>>();
    Ok(json_response(json!({ "volumes": volumes })))
}

pub(crate) fn describe_one(call: &Call) -> Reply {
    Ok(json_response(describe(
        &call.app.sessions.get_volume(call.param(0))?,
    )))
}
pub(crate) fn destroy(call: &Call) -> Reply {
    call.app.sessions.destroy_volume(call.param(0))?;
    Ok(done())
}

pub(crate) fn export(call: Call) -> Pending {
    let handle = call.param(0).to_owned();
    Box::pin(export_tar(call.app, handle))
}
/// Stream a volume as tar. Errors after the first byte abort the response,
/// so a reader sees a failed body rather than a short archive.
async fn export_tar(app: App, handle: String) -> Result<Response, ServerError> {
    let manager = app.sessions.clone();
    let checked = handle.clone();
    tokio::task::spawn_blocking(move || manager.exportable(&checked)).await??;
    let (sender, receiver) = tokio::sync::mpsc::channel::<io::Result<Bytes>>(4);
    let manager = app.sessions.clone();
    // a transfer holds a blocking thread for as long as its peer takes, so
    // it waits for a place. the answer's head goes out meanwhile: a caller
    // waits for the head only briefly, and for the body as long as it must.
    let transfers = app.transfers.clone();
    let mut shutdown = app.shutdown.subscribe();
    tokio::spawn(async move {
        let permit = tokio::select! {
            permit = transfers.acquire_owned() => permit,
            () = sender.closed() => return,
            _ = shutdown.changed() => return,
        };
        let _ = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut out = Chunks {
                sender: sender.clone(),
                buffer: Vec::with_capacity(CHUNK),
            };
            let result = manager
                .export_volume(&handle, &mut out)
                .map_err(|error| io::Error::other(error.to_string()))
                .and_then(|()| out.flush());
            if let Err(error) = result {
                let _ = sender.blocking_send(Err(error));
            }
        })
        .await;
    });
    Ok((
        [
            ("Content-Type", "application/x-tar"),
            ("Cache-Control", "no-store"),
        ],
        Body::from_stream(ReceiverStream::new(receiver)),
    )
        .into_response())
}

/// The most an uploaded archive may hold.
const UPLOAD_LIMIT: u64 = 16 << 30;
/// How long an upload may send nothing before it fails.
const UPLOAD_IDLE: std::time::Duration = std::time::Duration::from_mins(1);

pub(crate) fn upload(mut call: Call) -> Pending {
    let handle = call.param(0).to_owned();
    let body = call.stream.take().unwrap_or_default();
    // read-ahead did not improve readiness consistently in loopback trials.
    // the same handler accepts benchmark candidates without a public knob.
    Box::pin(upload_tar(call.app, handle, body, 0))
}
/// Create volume `handle` from the tar stream in the request body, as a
/// client sends its checkout to a server that cannot see it. Uploading a
/// handle that is already live returns it, so a retried upload is a no-op.
async fn upload_tar(
    app: App,
    handle: String,
    body: Body,
    buffer_capacity: usize,
) -> Result<Response, ServerError> {
    use tokio_stream::StreamExt as _;
    ev_store::volume::check_handle(&handle)
        .map_err(|error| ServerError::invalid(error.to_string()))?;
    // a client that stops sending, as a laptop going to sleep, must not hold
    // the handle and a blocking thread for good.
    let stream = body
        .into_data_stream()
        .timeout(UPLOAD_IDLE)
        .map(|chunk| match chunk {
            Ok(chunk) => chunk.map_err(io::Error::other),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "the upload stopped arriving",
            )),
        });
    let reader = tokio_util::io::StreamReader::new(Box::pin(stream));
    let manager = app.sessions.clone();
    let mut shutdown = app.shutdown.subscribe();
    let permit = tokio::select! {
        permit = app.transfers.clone().acquire_owned() => permit,
        _ = shutdown.changed() => {
            return Err(ev_session::SessionError::closed().into());
        }
    };
    let volume = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let archive = ev_store::volume::Bounded::new(
            io::BufReader::with_capacity(
                buffer_capacity,
                tokio_util::io::SyncIoBridge::new(reader),
            ),
            UPLOAD_LIMIT,
        );
        let labels = std::collections::BTreeMap::from([("origin".into(), "upload".into())]);
        manager.upload_volume(&handle, labels, archive)
    })
    .await??;
    Ok(json_response(describe(&volume)))
}

/// Copy a volume from another of the owner's machines, streaming it from that
/// server straight into this one's store under the same handle and labels.
/// It reaches the other machine with this server's credentials, so only the
/// local owner may ask.
pub(crate) fn pull(call: &Call) -> Reply {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Pull {
        machine: String,
        volume: String,
    }
    let app = call.app.clone();
    let request: Pull = call.json()?;
    ev_store::volume::check_handle(&request.volume)
        .map_err(|error| ServerError::invalid(error.to_string()))?;
    let targets = app.targets.clone();
    let manager = app.sessions.clone();
    Ok(crate::stream::prepared(
        app,
        "Copying the volume between servers",
        std::time::Duration::from_hours(1),
        move |cancel, _| {
            let unavailable = |error: ev_client::Error| {
                ev_session::SessionError::unavailable(format!(
                    "copying from {} failed: {error}",
                    request.machine
                ))
            };
            let client = targets
                .client(&request.machine, "ev-volumes")
                .map_err(|error| ev_session::SessionError::unavailable(error.to_string()))?
                .ok_or_else(|| {
                    ev_session::SessionError::invalid("the volume is already on this machine")
                })?;
            let source = client.volume(&request.volume).map_err(unavailable)?;
            let mut labels = source.labels;
            labels.insert("origin".into(), request.machine.clone());
            let archive = Cancellable {
                inner: client.export_volume(&request.volume).map_err(unavailable)?,
                cancel: cancel.clone(),
            };
            let volume = manager.import_volume(&request.volume, labels, archive)?;
            Ok(serde_json::to_value(describe(&volume))?)
        },
    ))
}

/// How long one machine may take to say whether it holds a volume. A fleet
/// of disposable machines always has stale profiles; none may stall a
/// session's start for long.
const PEER_PROBE: std::time::Duration = std::time::Duration::from_secs(2);

/// Finds a volume on the machines that `volume_peers` in settings.json
/// lists, each a profile of this server's `remotes.json`, asked in the
/// listed order. Only those: the owner chose them and gave each a token, so
/// a caller's request never reaches a machine the owner did not name. A
/// machine that does not answer, lacks the volume, or holds one whose
/// labels `accept` refuses is passed over.
pub(crate) fn peers(config: std::sync::Arc<crate::Config>) -> ev_session::VolumePeers {
    std::sync::Arc::new(move |handle, accept, cancel| {
        let names = listed_peers(crate::setting(&config, "volume_peers"));
        if names.is_empty() || ev_store::volume::check_handle(handle).is_err() {
            return None;
        }
        let profiles =
            ev_client::remotes::Profiles::load(&config.state_dir.join("remotes.json")).ok()?;
        for name in names {
            if cancel.is_cancelled() {
                return None;
            }
            let Some(remote) = profiles.remotes.get(&name) else {
                continue;
            };
            let Ok(client) = ev_client::Client::remote(&remote.url, &remote.token, "ev-volumes")
            else {
                continue;
            };
            let Ok(found) = client.request_json_with_timeout(
                "GET",
                &format!("/v1/volumes/{handle}"),
                None,
                PEER_PROBE,
            ) else {
                continue;
            };
            let labels = serde_json::from_value(found["labels"].clone()).unwrap_or_default();
            if !accept(&labels) {
                continue;
            }
            let Ok(archive) = client.export_volume(handle) else {
                continue;
            };
            return Some(ev_session::PeerVolume {
                machine: name,
                archive: Box::new(Cancellable {
                    inner: archive,
                    cancel: cancel.clone(),
                }),
            });
        }
        None
    })
}

/// The names under `volume_peers`: a list of strings, anything else none.
fn listed_peers(setting: Option<Value>) -> Vec<String> {
    setting
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

/// Fails reads once the request is cancelled, so an abandoned copy stops.
struct Cancellable<R> {
    inner: R,
    cancel: tokio_util::sync::CancellationToken,
}

impl<R: io::Read> io::Read for Cancellable<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "the copy was cancelled",
            ));
        }
        self.inner.read(buffer)
    }
}

struct Chunks {
    sender: tokio::sync::mpsc::Sender<io::Result<Bytes>>,
    buffer: Vec<u8>,
}

impl Write for Chunks {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let count = data.len().min(CHUNK - self.buffer.len());
        self.buffer.extend_from_slice(&data[..count]);
        if self.buffer.len() == CHUNK {
            self.flush()?;
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = Bytes::from(std::mem::replace(
            &mut self.buffer,
            Vec::with_capacity(CHUNK),
        ));
        self.sender
            .blocking_send(Ok(chunk))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the reader went away"))
    }
}

/// Creates a session from volume inputs, streaming its preparation; the
/// work runs on its own task, so the request takes no blocking hop.
pub(crate) fn create_session(call: Call) -> Pending {
    Box::pin(async move { start_session(&call) })
}
fn start_session(call: &Call) -> Reply {
    let app = &call.app;
    let mut request: Value =
        call.decode(&["id", "project_id", "inputs", "settings", "env", "pod"])?;
    // a network caller must not read server directories, whether named
    // as one or as a local Git repository; the session admits its pool.
    if !app.trusted
        && request["inputs"]
            .as_array()
            .is_some_and(|inputs| inputs.iter().any(reads_server_files))
    {
        return Err(ServerError::forbidden(
            "directory and local repository inputs are only for the server's own machine",
        ));
    }
    let environment = request_environment(app, &mut request)?;
    Ok(crate::stream::volumes(app.clone(), request, environment))
}

/// Whether a volume input copies the server's own files: a directory, or
/// a Git repository at a local path.
fn reads_server_files(input: &Value) -> bool {
    input.get("directory").is_some()
        || input["repository"].as_str().is_some_and(|repository| {
            std::path::Path::new(repository).is_absolute()
                || repository
                    .get(..7)
                    .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
        })
}

/// Takes `env` out of the request: what a trusted caller supplied, else
/// the server's environment.
fn request_environment(app: &App, request: &mut Value) -> Result<Vec<String>, ServerError> {
    let supplied = request
        .as_object_mut()
        .and_then(|object| object.remove("env"));
    let supplied = match supplied {
        Some(env) if app.trusted => serde_json::from_value(env)
            .map_err(|_| ServerError::invalid("env must be an array of strings"))?,
        _ => Vec::new(),
    };
    Ok(app.environment(supplied))
}

#[cfg(test)]
mod perf;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    #[test]
    fn only_a_list_of_names_lists_volume_peers() {
        assert_eq!(
            listed_peers(Some(serde_json::json!(["a", "b"]))),
            ["a", "b"]
        );
        // off unless the owner lists machines: absent, or not a list of names.
        assert_eq!(listed_peers(None), Vec::<String>::new());
        assert_eq!(
            listed_peers(Some(serde_json::json!(true))),
            Vec::<String>::new()
        );
        assert_eq!(
            listed_peers(Some(serde_json::json!(["a", 1]))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn archive_chunks_have_a_hard_byte_bound() {
        let (sender, mut receiver) = tokio::sync::mpsc::channel(4);
        let mut out = Chunks {
            sender,
            buffer: Vec::with_capacity(CHUNK),
        };
        let payload = vec![7; CHUNK * 2 + 17];
        out.write_all(&payload).unwrap();
        out.flush().unwrap();
        drop(out);
        let mut assembled = Vec::new();
        while let Some(chunk) = receiver.blocking_recv() {
            let chunk = chunk.unwrap();
            assert!(chunk.len() <= CHUNK);
            assembled.extend_from_slice(&chunk);
        }
        assert_eq!(assembled, payload);
    }

    #[test]
    fn cancelled_volume_reads_are_terminal_not_retryable_interrupts() {
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let mut reader = Cancellable {
            inner: &b"archive"[..],
            cancel,
        };
        let error = io::Read::read(&mut reader, &mut [0; 1]).unwrap_err();
        assert_ne!(error.kind(), io::ErrorKind::Interrupted);
        let root = tempfile::tempdir().unwrap();
        let volumes = ev_store::volume::Volumes::open(root.path().join("volumes")).unwrap();
        let spec = ev_store::volume::Spec {
            handle: ev_store::volume::Volumes::new_handle().unwrap(),
            labels: BTreeMap::new(),
        };
        assert!(volumes.import(&spec, reader).is_err());
        assert!(volumes.get(&spec.handle).unwrap().is_none());
        assert!(volumes.create(&spec).is_ok());
    }

    #[test]
    fn cancellation_after_partial_extraction_drops_staging_and_releases_handle() {
        struct StopAfter {
            inner: io::Cursor<Vec<u8>>,
            cancel: tokio_util::sync::CancellationToken,
        }
        impl io::Read for StopAfter {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                let end = buffer.len().min(128);
                let count = io::Read::read(&mut self.inner, &mut buffer[..end])?;
                if self.inner.position() >= 1024 {
                    self.cancel.cancel();
                }
                Ok(count)
            }
        }
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("file"), vec![1; 32 << 10]).unwrap();
        let mut archive = Vec::new();
        ev_store::volume::export_dir(&source, &BTreeSet::new(), &mut archive).unwrap();
        let volumes = ev_store::volume::Volumes::open(root.path().join("volumes")).unwrap();
        let spec = ev_store::volume::Spec {
            handle: ev_store::volume::Volumes::new_handle().unwrap(),
            labels: BTreeMap::new(),
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let reader = Cancellable {
            inner: StopAfter {
                inner: io::Cursor::new(archive.clone()),
                cancel: cancel.clone(),
            },
            cancel,
        };
        assert!(volumes.import(&spec, reader).is_err());
        assert!(volumes.get(&spec.handle).unwrap().is_none());
        let volume = volumes.import(&spec, archive.as_slice()).unwrap();
        assert_eq!(
            std::fs::read(volume.path.join("file")).unwrap().len(),
            32 << 10
        );
    }
}

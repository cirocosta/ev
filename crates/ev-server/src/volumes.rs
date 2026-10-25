//! Volume routes: inspection, removal, and tar streams that carry a volume
//! from one server to another.
use crate::{App, api::ServerError, api::json_response};
use axum::body::{Body, Bytes};
use axum::response::{IntoResponse, Response};
use serde_json::json;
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

pub(crate) fn list(app: &App) -> Result<Response, ServerError> {
    let volumes = app
        .sessions
        .list_volumes()?
        .iter()
        .map(describe)
        .collect::<Vec<_>>();
    Ok(json_response(json!({ "volumes": volumes })))
}

/// Stream a volume as tar. Errors after the first byte abort the response,
/// so a reader sees a failed body rather than a short archive.
pub(crate) async fn export(app: App, handle: String) -> Result<Response, ServerError> {
    let manager = app.sessions.clone();
    let checked = handle.clone();
    tokio::task::spawn_blocking(move || manager.exportable(&checked))
        .await
        .map_err(|e| ServerError::internal(e.to_string()))??;
    let (sender, receiver) = tokio::sync::mpsc::channel::<io::Result<Bytes>>(4);
    let manager = app.sessions.clone();
    tokio::task::spawn_blocking(move || {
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

/// Copy a volume from another of the owner's machines, streaming it from that
/// server straight into this one's store under the same handle and labels.
/// It reaches the other machine with this server's credentials, so only the
/// local owner may ask.
pub(crate) fn pull(app: App, body: &[u8]) -> Result<Response, ServerError> {
    #[derive(serde::Deserialize)]
    struct Pull {
        machine: String,
        volume: String,
    }
    let request: Pull = crate::api::decode(body, &["machine", "volume"])?;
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

/// Fails reads once the request is cancelled, so an abandoned copy stops.
struct Cancellable<R> {
    inner: R,
    cancel: tokio_util::sync::CancellationToken,
}

impl<R: io::Read> io::Read for Cancellable<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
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
        self.buffer.extend_from_slice(data);
        if self.buffer.len() >= CHUNK {
            self.flush()?;
        }
        Ok(data.len())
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

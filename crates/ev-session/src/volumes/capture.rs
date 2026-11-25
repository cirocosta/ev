use crate::{ErrorCode, Manager, Result, SessionError, error::dirty_as_conflict, github, jira};
use ev_protocol::VolumeInput;
use ev_store::volume::{Spec, Stage, Volumes};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

pub(super) const JIRA_RESOURCE: &str = "jira";

impl Manager {
    pub(super) fn resolve_jira(
        &self,
        input: &VolumeInput,
        volumes: &Volumes,
        cancellation: &CancellationToken,
    ) -> Result<VolumeInput> {
        let (jira, bytes) = run_source_read(
            async { self.jira().capture(&input.jira).await.map_err(jira_error) },
            cancellation,
        )?;
        let volume = publish_capture(
            volumes,
            &[("issue.json", bytes)],
            BTreeMap::from([("resource".into(), JIRA_RESOURCE.into())]),
        )?;
        Ok(VolumeInput {
            name: input.name.clone(),
            jira,
            volume,
            ..VolumeInput::default()
        })
    }
}

fn jira_error(error: jira::Error) -> SessionError {
    use jira::Error;
    match error {
        Error::InvalidUrl | Error::InvalidKey | Error::InvalidCursor => SessionError::invalid(
            "expected jira:https://SITE/browse/KEY without credentials, query or fragment",
        ),
        Error::WrongOrigin => {
            SessionError::invalid("the Jira input must use the server's configured Jira origin")
        }
        Error::Unconfigured => SessionError::unavailable(
            "Jira is not configured; add jira.json to the server's configuration directory",
        ),
        Error::Configuration => {
            SessionError::unavailable("check the server's jira.json settings and file permissions")
        }
        Error::Inaccessible => SessionError::new(
            ErrorCode::Forbidden,
            "Jira refused access; check the server's Jira credential and permissions",
        ),
        Error::NotFound => SessionError::new(
            ErrorCode::NotFound,
            "the Jira issue was not found or is not visible to the server's Jira account",
        ),
        Error::Busy => {
            SessionError::unavailable("too many Jira reads are in progress; try again shortly")
        }
        Error::RateLimited => {
            SessionError::unavailable("Jira is rate limiting reads; try again later")
        }
        Error::Upstream => SessionError::unavailable("Jira did not return a usable response"),
    }
}

pub(super) fn run_source_read<T>(
    future: impl std::future::Future<Output = Result<T>>,
    cancellation: &CancellationToken,
) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::select! {
            () = cancellation.cancelled() => Err(SessionError::unavailable("volume composition cancelled")),
            result = future => result,
        }
    })
}

/// Publish immutable files under a digest of framed filenames and bytes.
pub(super) fn publish_capture(
    volumes: &Volumes,
    files: &[(&str, Vec<u8>)],
    labels: BTreeMap<String, String>,
) -> Result<String> {
    let mut hash = Sha256::new();
    for (name, bytes) in files {
        hash.update(format!("{}:{name}:{}:", name.len(), bytes.len()));
        hash.update(bytes);
    }
    let spec = Spec {
        handle: github::hex(&hash.finalize()),
        labels,
    };
    match volumes.stage(&spec).map_err(dirty_as_conflict)? {
        Stage::Live(volume) => Ok(volume.handle),
        Stage::Staged(staged) => {
            for (name, bytes) in files {
                std::fs::write(staged.data().join(name), bytes)?;
            }
            Ok(staged.publish().map_err(dirty_as_conflict)?.handle)
        }
    }
}

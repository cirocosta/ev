//! A pull request as a session input: its discussion captured into a volume
//! of its own, and its head fetched through the base repository.
//!
//! The capture reads the pull request's pins, every discussion page, then
//! fetches the head and reads the pins again. A head that moved meanwhile
//! is captured afresh, a bounded number of times, so a recorded input never
//! mixes the discussion of one revision with the code of another. Once the
//! session records the resolved input, a retry composes from the capture
//! volume and the cached checkout, without GitHub.
use crate::error::dirty_as_conflict;
use crate::github::{self, capture::Captured};
use crate::lifecycle::run_project;
use crate::{Manager, Result, SessionError};
use ev_protocol::VolumeInput;
use ev_store::project::{Definition, Provisioner};
use ev_store::volume::{Spec, Stage, Volumes};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

/// Captures tried before a pull request that keeps moving is refused.
const CAPTURES: usize = 3;

impl Manager {
    pub(crate) fn resolve_pull_request(
        &self,
        request: &VolumeInput,
        volumes: &Volumes,
        cancellation: &CancellationToken,
    ) -> Result<VolumeInput> {
        let url = request.pull_request.trim();
        let service = github::Service::new(
            self.config.config_directory.join(github::SETTINGS_FILE),
            self.state_directory()?.join("github"),
        );
        let provisioner = self.provisioner()?;
        for _ in 0..CAPTURES {
            let captured = run_github(service.capture(url), cancellation)?;
            let base = Definition {
                repository: captured.endpoint.clone(),
                base_branch: captured.base_ref.clone(),
            };
            base.validate_source().map_err(dirty_as_conflict)?;
            // the base branch brings the base commit, for a diff offline.
            run_project(provisioner.resolve(&base, cancellation))?;
            let head = run_project(provisioner.resolve_pull(
                &captured.endpoint,
                captured.number,
                cancellation,
            ))?;
            if head != captured.head_sha {
                continue;
            }
            if !run_project(provisioner.contains(
                &captured.endpoint,
                &captured.base_sha,
                cancellation,
            ))? {
                return Err(SessionError::unavailable(
                    "the pull request's base commit is not in its base branch's history",
                ));
            }
            let pins = run_github(service.pins(url), cancellation)?;
            if pins != (captured.base_sha.clone(), captured.head_sha.clone()) {
                continue;
            }
            let definition = Provisioner::pull_definition(&captured.endpoint, captured.number);
            run_project(provisioner.version_volume(volumes, &definition, &head, cancellation))?;
            let capture = capture_volume(volumes, &captured)?;
            return Ok(VolumeInput {
                name: request.name.clone(),
                pull_request: url.to_owned(),
                repository: definition.repository,
                branch: definition.base_branch,
                commit: head,
                volume: capture,
                ..VolumeInput::default()
            });
        }
        Err(SessionError::conflict(
            "the pull request kept changing while it was captured; try again",
        ))
    }
}

fn run_github<T>(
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

/// The volume of a capture's files, named by their content: the same
/// capture is one volume, and a volume never changes.
fn capture_volume(volumes: &Volumes, captured: &Captured) -> Result<String> {
    let mut hash = Sha256::new();
    for (name, bytes) in &captured.files {
        hash.update(format!("{}:{name}:{}:", name.len(), bytes.len()));
        hash.update(bytes);
    }
    let spec = Spec {
        handle: github::hex(&hash.finalize()),
        labels: BTreeMap::from([
            ("resource".to_owned(), "github-pr".to_owned()),
            ("repository".to_owned(), captured.repository.clone()),
            ("pull".to_owned(), captured.number.to_string()),
            ("commit".to_owned(), captured.head_sha.clone()),
        ]),
    };
    match volumes.stage(&spec).map_err(dirty_as_conflict)? {
        Stage::Live(volume) => Ok(volume.handle),
        Stage::Staged(staged) => {
            for (name, bytes) in &captured.files {
                std::fs::write(staged.data().join(name), bytes)?;
            }
            Ok(staged.publish().map_err(dirty_as_conflict)?.handle)
        }
    }
}

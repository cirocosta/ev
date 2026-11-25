//! A pull request as a session input: its discussion captured into a volume
//! of its own, and its head fetched through the base repository.
//!
//! The capture reads the pull request's pins, every discussion page, then
//! fetches the head and reads the pins again. A head that moved meanwhile
//! is captured afresh, a bounded number of times, so a recorded input never
//! mixes the discussion of one revision with the code of another. Once the
//! session records the resolved input, a retry composes from the capture
//! volume and the cached checkout, without GitHub.
use super::{publish_capture, run_source_read};
use crate::error::dirty_as_conflict;
use crate::github;
use crate::lifecycle::run_project;
use crate::{Manager, Result, SessionError};
use ev_protocol::VolumeInput;
use ev_store::project::{Definition, Provisioner};
use ev_store::volume::Volumes;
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
            let captured = run_source_read(service.capture(url), cancellation)?;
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
            let pins = run_source_read(service.pins(url), cancellation)?;
            if pins != (captured.base_sha.clone(), captured.head_sha.clone()) {
                continue;
            }
            let definition = Provisioner::pull_definition(&captured.endpoint, captured.number);
            run_project(provisioner.version_volume(volumes, &definition, &head, cancellation))?;
            let capture = publish_capture(
                volumes,
                &captured.files,
                BTreeMap::from([
                    ("resource".to_owned(), "github-pr".to_owned()),
                    ("repository".to_owned(), captured.repository.clone()),
                    ("pull".to_owned(), captured.number.to_string()),
                    ("commit".to_owned(), captured.head_sha.clone()),
                ]),
            )?;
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

//! What a session's volume is made from: each input resolved to content that
//! is sealed on this server, then copied into the new volume.
use super::capture::{ISSUE_FILE, IssueSource, verified_issue_bytes};
use super::check_requests;
use crate::error::dirty_as_conflict;
use crate::lifecycle::run_project;
use crate::{Manager, Path, Result, Session, SessionError, fs, github, lock};
use ev_protocol::VolumeInput;
use ev_store::project::{Definition, Provisioner, cached_version, switch_branch};
use ev_store::volume::{Staged, Volumes};
use tokio_util::sync::CancellationToken;

/// The kind of source an input names. A resolved input keeps its kind, though
/// a capture then also names the volume or repository that holds it.
#[derive(Clone, Copy)]
enum Source {
    Directory,
    PullRequest,
    Issue(IssueSource),
    Repository,
    Volume,
}

impl Source {
    fn of(input: &VolumeInput) -> Self {
        if !input.directory.is_empty() {
            Self::Directory
        } else if !input.pull_request.is_empty() {
            Self::PullRequest
        } else if let Some(source) = IssueSource::for_input(input) {
            Self::Issue(source)
        } else if !input.repository.is_empty() {
            Self::Repository
        } else {
            Self::Volume
        }
    }

    fn resolving(self) -> &'static str {
        match self {
            Self::Repository => "Resolving Git source",
            Self::PullRequest | Self::Issue(_) => "Resolving capture",
            Self::Directory | Self::Volume => "Checking source",
        }
    }

    fn copying(self) -> &'static str {
        match self {
            Self::Repository | Self::PullRequest => "Preparing checkout",
            Self::Volume => "Copying volume",
            Self::Directory | Self::Issue(_) => "Copying source",
        }
    }
}

impl Manager {
    pub(super) fn github_captures(&self) -> Result<github::Service> {
        Ok(github::Service::new(
            self.config.config_directory.join(github::SETTINGS_FILE),
            self.state_directory()?.join("github"),
        ))
    }

    /// Pull every resource version the request names.
    pub(super) fn resolve_inputs(
        &self,
        requests: &[VolumeInput],
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<Vec<VolumeInput>> {
        check_requests(requests)?;
        let provisioner = self.provisioner()?;
        let volumes = self.volume_store()?;
        let github = requests
            .iter()
            .any(|input| !input.github_issue.is_empty())
            .then(|| self.github_captures())
            .transpose()?;
        let resolve = |request: &VolumeInput| {
            if cancellation.is_cancelled() {
                return Err(SessionError::unavailable("volume composition cancelled"));
            }
            let source = Source::of(request);
            progress(&format!("{} {}", source.resolving(), request.name));
            match source {
                Source::Directory => self.resolve_directory(request),
                Source::PullRequest => self.resolve_pull_request(request, &volumes, cancellation),
                Source::Issue(IssueSource::Jira) => {
                    self.resolve_jira(request, &volumes, cancellation)
                }
                Source::Issue(IssueSource::GitHub) => {
                    let service = github.as_ref().expect("made for an issue input");
                    Self::resolve_github_issue(service, request, &volumes, cancellation)
                }
                Source::Repository => {
                    resolve_repository(&provisioner, request, &volumes, cancellation)
                }
                Source::Volume => self.resolve_volume(request, &volumes),
            }
        };
        requests.iter().map(resolve).collect()
    }

    fn resolve_directory(&self, request: &VolumeInput) -> Result<VolumeInput> {
        self.check_directory(&request.directory)?;
        // record the directory as it resolves now, without .. or
        // links, so a retry copies the same place.
        let directory = Path::new(&request.directory)
            .canonicalize()
            .ok()
            .filter(|path| path.is_absolute() && path.is_dir())
            .ok_or_else(|| {
                SessionError::invalid(format!(
                    "{} is not a directory on the server",
                    request.directory
                ))
            })?;
        Ok(VolumeInput {
            name: request.name.clone(),
            directory: directory.to_string_lossy().into_owned(),
            ..VolumeInput::default()
        })
    }

    fn resolve_volume(&self, request: &VolumeInput, volumes: &Volumes) -> Result<VolumeInput> {
        self.settled_reader(volumes, &request.volume)?
            .directory(Path::new(&request.path))
            .map_err(dirty_as_conflict)?;
        Ok(VolumeInput {
            name: request.name.clone(),
            volume: request.volume.clone(),
            path: request.path.clone(),
            ..VolumeInput::default()
        })
    }
}

fn resolve_repository(
    provisioner: &Provisioner,
    request: &VolumeInput,
    volumes: &Volumes,
    cancellation: &CancellationToken,
) -> Result<VolumeInput> {
    let (base_branch, tip) = if request.branch.is_empty() {
        run_project(provisioner.default_branch(&request.repository, cancellation))?
    } else {
        (request.branch.clone(), None)
    };
    let definition = Definition {
        repository: request.repository.clone(),
        base_branch,
    };
    definition.validate_source().map_err(dirty_as_conflict)?;
    // a pinned commit already pulled needs no fetch, and neither does
    // the tip that the remote just named for its default branch.
    let pinned = (!request.commit.is_empty()).then(|| request.commit.clone());
    let cached = match pinned.clone().or(tip) {
        Some(commit) => cached_version(volumes, &definition, &commit)
            .map_err(dirty_as_conflict)?
            .map(|_| commit),
        None => None,
    };
    let (commit, prefetched) = if let Some(commit) = cached {
        (commit, false)
    } else {
        run_project(async {
            if pinned.is_none()
                && !request.branch.is_empty()
                && let Some(tip) = provisioner
                    .prefetched_tip(volumes, &definition, cancellation)
                    .await?
            {
                return Ok((tip, true));
            }
            let tip = provisioner.resolve(&definition, cancellation).await?;
            Ok((pinned.unwrap_or(tip), false))
        })?
    };
    if !prefetched {
        run_project(provisioner.version_volume(volumes, &definition, &commit, cancellation))?;
    }
    Ok(VolumeInput {
        name: request.name.clone(),
        repository: definition.repository,
        commit,
        branch: definition.base_branch,
        ..VolumeInput::default()
    })
}

/// Copies resolved inputs into the volume of a new session.
pub(super) struct Copier<'a> {
    pub(super) manager: &'a Manager,
    pub(super) session: &'a Session,
    pub(super) volumes: &'a Volumes,
    pub(super) provisioner: &'a Provisioner,
    /// The branch that checkouts are on.
    pub(super) branch: String,
    pub(super) cancellation: &'a CancellationToken,
}

impl Copier<'_> {
    pub(super) fn cancelled(&self) -> bool {
        self.cancellation.is_cancelled() || lock(&self.session.inner).stopping
    }

    pub(super) fn copy(
        &self,
        staged: &mut Staged,
        inputs: &[VolumeInput],
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<()> {
        for input in inputs {
            let source = Source::of(input);
            progress(&format!("{} {}", source.copying(), input.name));
            let to = Path::new(if input.name == "." { "" } else { &input.name });
            match source {
                Source::Directory => self.copy_directory(staged, input, to)?,
                Source::PullRequest => {
                    // the captured discussion, then the head's checkout in it.
                    self.copy_volume(staged, &input.volume, to)?;
                    self.copy_checkout(staged, input, &to.join("checkout"))?;
                }
                Source::Issue(source) => self.copy_issue(staged, input, source, to)?,
                Source::Repository => self.copy_checkout(staged, input, to)?,
                Source::Volume => {
                    let reader = self.manager.settled_reader(self.volumes, &input.volume)?;
                    staged
                        .copy_in(&reader, Path::new(&input.path), to, &|| self.cancelled())
                        .map_err(dirty_as_conflict)?;
                }
            }
        }
        if self.cancelled() {
            return Err(SessionError::unavailable("volume composition cancelled"));
        }
        Ok(())
    }

    fn copy_directory(&self, staged: &mut Staged, input: &VolumeInput, to: &Path) -> Result<()> {
        let directory = Path::new(&input.directory);
        // Use the job's cancellation, not a timeout that drops the
        // future before it can reap Git.
        let ignored = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(ev_store::volume::git_ignored_cancellable(
                directory,
                self.cancellation,
            ))
            .map_err(dirty_as_conflict)?;
        staged
            .copy_dir(directory, to, &ignored, &|| self.cancelled())
            .map_err(dirty_as_conflict)
    }

    fn copy_issue(
        &self,
        staged: &Staged,
        input: &VolumeInput,
        source: IssueSource,
        to: &Path,
    ) -> Result<()> {
        let reader = self
            .volumes
            .reader(&input.volume)
            .map_err(dirty_as_conflict)?;
        let bytes = verified_issue_bytes(reader.volume(), &input.volume, source)?;
        let destination = staged.data().join(to);
        fs::create_dir(&destination)?;
        fs::write(destination.join(ISSUE_FILE), bytes)?;
        Ok(())
    }

    fn copy_volume(&self, staged: &mut Staged, handle: &str, to: &Path) -> Result<()> {
        let reader = self.volumes.reader(handle).map_err(dirty_as_conflict)?;
        staged
            .copy_in(&reader, Path::new(""), to, &|| self.cancelled())
            .map_err(dirty_as_conflict)
    }

    /// The input's commit, on a branch of the session's own.
    fn copy_checkout(&self, staged: &mut Staged, input: &VolumeInput, to: &Path) -> Result<()> {
        let definition = Definition {
            repository: input.repository.clone(),
            base_branch: input.branch.clone(),
        };
        let version = run_project(self.provisioner.version_volume(
            self.volumes,
            &definition,
            &input.commit,
            self.cancellation,
        ))?;
        self.copy_volume(staged, &version.handle, to)?;
        run_project(switch_branch(
            &staged.data().join(to),
            &self.branch,
            &input.commit,
            self.cancellation,
        ))?;
        Ok(())
    }
}

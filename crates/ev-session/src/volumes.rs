//! Sessions with an owned volume, composed from inputs before execution
//! and reclaimed when the session is explicitly archived.
//!
//! Creation pulls every resource version first, then records the session with
//! the resolved spec, then composes the volume and records readiness. A retry
//! with the same id and inputs finds the recorded spec and only finishes what
//! is missing; it never follows a newer commit or resets a ready volume.
use self::capture::{
    ISSUE_FILE, IssueSource, publish_capture, run_source_read, verified_issue_bytes,
};
use crate::catalog::FileKey;
use crate::error::dirty_as_conflict;
use crate::github;
use crate::journal::AppendClass;
use crate::lifecycle::{run_project, validate_history};
use crate::{
    Arc, AuthoritativeState, Duration, ErrorCode, Manager, Path, PathBuf, Result, Session,
    SessionError, Settings, Value, fs, json, lock, now, text, valid_id, validate_id,
};
use ev_protocol::{SessionVolume, VolumeInput, valid_input_name};
use ev_store::project::{Definition, cached_version, normalize_repository, switch_branch};
use ev_store::volume::{Reader, Retired, Spec, Stage, Volume, Volumes};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, Read};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio_util::sync::CancellationToken;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    #[serde(default)]
    labels: Option<Vec<ev_protocol::session_labels::Label>>,
    #[serde(default)]
    inputs: Vec<VolumeInput>,
    #[serde(default)]
    settings: RequestSettings,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RequestSettings {
    #[serde(skip_serializing_if = "String::is_empty")]
    provider: String,
    model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    effort: String,
}

#[cfg(test)]
#[test]
fn volume_create_rejects_misspelled_settings() {
    let error = serde_json::from_str::<RequestSettings>(r#"{"effrot":"high"}"#)
        .err()
        .expect("misspelled setting");
    assert!(error.to_string().contains("unknown field `effrot`"));
}

/// What a volume session request asks for, hashed as its retry identity.
#[derive(Serialize)]
struct Identity<'a> {
    id: &'a str,
    inputs: &'a [VolumeInput],
    // Keep the serialized identity of ordinary volume requests unchanged.
    pod: (),
    project_id: (),
    #[serde(skip_serializing_if = "Option::is_none")]
    labels: Option<&'a [ev_protocol::session_labels::Label]>,
}

fn hash_json(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

impl Request {
    fn identity_hash(&self) -> Result<String> {
        hash_json(&Identity {
            id: &self.id,
            inputs: &self.inputs,
            pod: (),
            project_id: (),
            labels: self.labels.as_deref(),
        })
    }
}

/// Bounds one attempt. A start's job gives up a minute later, so what this
/// attempt ran into is recorded first.
const PREPARATION_LIMIT: Duration = Duration::from_mins(19);

/// One run of a session's preparation. It holds `saving`, which keeps other
/// work out, and lets go of it even if the run panics: a close waits for it.
struct Attempt {
    session: Arc<Session>,
    cancel: CancellationToken,
}

impl Attempt {
    fn begin(
        session: &Arc<Session>,
        owner: &mut crate::Inner,
        cancellation: &CancellationToken,
    ) -> Result<Self> {
        if owner.state.closed || owner.stopping {
            return Err(SessionError::closed());
        }
        if owner.state.prepares_sources() && owner.state.workspace_error().is_some() {
            session.append(
                owner,
                ev_protocol::TYPE_WORKSPACE_RETRY,
                "",
                Value::Null,
                AppendClass::Normal,
            )?;
        }
        let cancel = cancellation.child_token();
        owner.saving = true;
        owner.preparing = Some(cancel.clone());
        Ok(Self {
            session: session.clone(),
            cancel,
        })
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        let mut owner = lock(&self.session.inner);
        owner.saving = false;
        owner.preparing = None;
        self.session.changed.notify_all();
    }
}

fn before_volume_journal(mut error: SessionError) -> SessionError {
    if error.code == ErrorCode::Unavailable {
        error.code = ErrorCode::SourceUnavailable;
    }
    error
}

/// Hears of a session once its journal exists.
type Recorded<'a> = &'a dyn Fn(&Arc<Session>);

// Only a normal missing suffix below a verified disjoint directory is safe.
fn missing_cwd_disjoint(cwd: &Path, workspace: &Path) -> bool {
    use std::path::Component;
    if !cwd.is_absolute()
        || cwd
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return false;
    }
    let Some(workspace) = canonical_workspace_location(workspace) else {
        return false;
    };
    let mut ancestor = cwd;
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => {
                if !metadata.is_dir() {
                    return false;
                }
                return ancestor.canonicalize().is_ok_and(|resolved| {
                    !resolved.starts_with(&workspace) && !workspace.starts_with(&resolved)
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(parent) = ancestor.parent() else {
                    return false;
                };
                ancestor = parent;
            }
            Err(_) => return false,
        }
    }
}

// A retired workspace can be absent before its receipt is durable. Resolve
// only normal missing components under a verified existing directory; the
// store still verifies the exact creation generation before retirement.
fn canonical_workspace_location(path: &Path) -> Option<PathBuf> {
    use std::path::Component;
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return None;
    }
    let mut ancestor = path;
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(metadata) => {
                if !metadata.is_dir() {
                    return None;
                }
                let resolved = ancestor.canonicalize().ok()?;
                return Some(resolved.join(path.strip_prefix(ancestor).ok()?));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                ancestor = ancestor.parent()?;
            }
            Err(_) => return None,
        }
    }
}

/// A failed checkout and its neighbors share the same existing ancestor,
/// `live`. Only exempt an unpublished sibling with independent sources.
fn prepares_beside(links: &Value, workspace: &Path) -> bool {
    let volume = &links["volume"];
    let handle = text(volume, "handle");
    let Some(own) = workspace.parent() else {
        return false;
    };
    let Some(live) = own.parent() else {
        return false;
    };
    let directory = live.join(handle);
    if ev_store::volume::check_handle(handle).is_err()
        || directory == own
        || Path::new(text(links, "cwd")) != directory.join("data")
        || !fs::symlink_metadata(&directory)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    {
        return false;
    }
    let Some(resolved) = canonical_workspace_location(workspace) else {
        return false;
    };
    let reads = |source: &str| {
        let path = Path::new(source);
        if path.is_absolute() {
            return source_may_overlap(path, workspace, &resolved);
        }
        let Some((_, local)) = source
            .split_once("://")
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("file"))
        else {
            return false;
        };
        // Git decodes file URLs before the filesystem resolves symlinks
        // and `..`. URL normalization would erase those parent components.
        let decoded: std::borrow::Cow<'_, [u8]> =
            percent_encoding::percent_decode_str(local).into();
        let Some(start) = decoded.iter().position(|&byte| byte == b'/') else {
            return true;
        };
        let path = Path::new(std::ffi::OsStr::from_bytes(&decoded[start..]));
        source_may_overlap(path, workspace, &resolved)
    };
    !["requested", "inputs"]
        .iter()
        .filter_map(|list| volume[list].as_array())
        .flatten()
        .any(|input| {
            own.file_name().and_then(|name| name.to_str()) == Some(text(input, "volume"))
                || reads(text(input, "directory"))
                || reads(text(input, "repository"))
        })
}

fn source_may_overlap(source: &Path, workspace: &Path, resolved: &Path) -> bool {
    if source.starts_with(workspace) || workspace.starts_with(source) {
        return true;
    }
    let location = match source.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(path) = canonical_workspace_location(source) else {
                return true;
            };
            path
        }
        Err(_) => return true,
    };
    location.starts_with(resolved) || resolved.starts_with(location)
}

impl Manager {
    fn project_settings(&self, requested: &RequestSettings) -> Result<Settings> {
        let provider = ev_provider::config::Store::new(
            self.config.config_directory.clone(),
            self.config.provider.codex_home.clone(),
            self.config.provider.environment.clone(),
        );
        provider
            .volume_session_settings(&requested.provider, &requested.model, &requested.effort)
            .map_err(|error| match error {
                ev_provider::Error::Io(_) => SessionError::unavailable(error.to_string()),
                _ => SessionError::invalid(error.to_string()),
            })
    }

    /// Canonical typed intent for matching observers of an in-flight start.
    pub fn volume_launch_intent(raw: Value) -> Result<(String, Value)> {
        let request: Request = serde_json::from_value(raw)?;
        validate_id(&request.id)?;
        Ok((request.id.clone(), serde_json::to_value(request)?))
    }

    pub fn volume_store(&self) -> Result<Volumes> {
        Volumes::open(self.state_directory()?.join("volumes")).map_err(dirty_as_conflict)
    }

    /// Create a volume session from inputs; `progress` hears each slow step.
    pub fn create_volumes(
        &self,
        raw: Value,
        environment: Vec<String>,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<Arc<Session>> {
        self.create_volumes_with(raw, environment, cancellation, progress, None)
    }

    /// As [`Manager::create_volumes`], but `recorded` hears of the session
    /// before sources that need the network are resolved. It queues input
    /// meanwhile and keeps it if a source fails.
    pub fn create_volumes_early(
        &self,
        raw: Value,
        environment: Vec<String>,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
        recorded: Recorded<'_>,
    ) -> Result<Arc<Session>> {
        self.create_volumes_with(raw, environment, cancellation, progress, Some(recorded))
    }

    #[allow(clippy::too_many_lines)] // keep admission, retry identity and publication in order.
    fn create_volumes_with(
        &self,
        raw: Value,
        environment: Vec<String>,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
        recorded: Option<Recorded<'_>>,
    ) -> Result<Arc<Session>> {
        let mut request: Request = serde_json::from_value(raw)?;
        validate_id(&request.id)?;
        if let Some(labels) = &mut request.labels {
            ev_protocol::session_labels::canonicalize(labels).map_err(SessionError::invalid)?;
        }
        let existing = {
            let _operation = self.operation();
            self.existing_volumes(&request)?
        };
        let session = if let Some(session) = existing {
            session
        } else {
            let early = recorded.is_some() && request.inputs.iter().any(needs_network);
            let inputs = (|| {
                if early {
                    check_requests(&request.inputs)?;
                    // what is on this server is checked now: a path that is
                    // wrong should not leave a failed session behind.
                    let local: Vec<_> = request
                        .inputs
                        .iter()
                        .filter(|input| !needs_network(input))
                        .cloned()
                        .collect();
                    self.resolve_inputs(&local, cancellation, &|_| {})?;
                    return Ok(Vec::new());
                }
                self.resolve_inputs(&request.inputs, cancellation, progress)
            })()
            .map_err(before_volume_journal)?;
            let hash = request.identity_hash()?;
            let _operation = self.operation();
            if let Some(session) = self.existing_volumes(&request)? {
                session
            } else {
                self.check_issue_captures(&inputs)
                    .map_err(before_volume_journal)?;
                let handle = Volumes::new_handle()
                    .map_err(dirty_as_conflict)
                    .map_err(before_volume_journal)?;
                let cwd = self
                    .volume_store()
                    .map_err(before_volume_journal)?
                    .path(&handle);
                let settings = self
                    .project_settings(&request.settings)
                    .map_err(before_volume_journal)?;
                // repository metadata does not imply organizational placement.
                let repository = match inputs.as_slice() {
                    [input] if input.name == "." && !input.repository.is_empty() => {
                        Some(normalize_repository(&input.repository))
                    }
                    _ => None,
                };
                let volume = SessionVolume {
                    handle,
                    request_hash: hash,
                    requested: if early {
                        request.inputs.clone()
                    } else {
                        Vec::new()
                    },
                    inputs,
                };
                let mut description =
                    json!({"id":request.id,"cwd":cwd,"settings":settings,"volume":volume});
                if let Some(labels) = &request.labels {
                    description["labels"] = json!(labels);
                }
                if let Some(repository) = repository {
                    description["repository"] = json!(repository);
                }
                // reject a header the authority would refuse before creating
                // its journal.
                validate_history(&[
                    json!({"seq":1,"time":now(),"type":"session","session":description}),
                ])?;
                if cancellation.is_cancelled() {
                    return Err(before_volume_journal(SessionError::unavailable(
                        "workspace preparation cancelled",
                    )));
                }
                // An error attempting the first append can leave its outcome unknown.
                self.create_raw_locked(description, environment)?
            }
        };
        if let Some(recorded) = recorded
            && lock(&session.inner).state.prepares_sources()
        {
            recorded(&session);
        }
        self.prepare(&session, cancellation, progress)
            .map(|()| session)
            .map_err(|mut error| {
                // The recorded start can be resumed even if a composition step
                // failed with a code such as invalid or conflict.
                error.code = ErrorCode::Unavailable;
                error
            })
    }

    /// Prepare the workspace of a recorded session, or wait for the attempt
    /// in progress and take its outcome.
    fn prepare(
        &self,
        session: &Arc<Session>,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<()> {
        let attempt = {
            let mut owner = lock(&session.inner);
            let mut joined = false;
            while owner.saving {
                joined |= owner.preparing.is_some();
                if cancellation.is_cancelled() {
                    return Err(SessionError::unavailable("volume composition cancelled"));
                }
                owner = session
                    .changed
                    .wait_timeout(owner, Duration::from_millis(50))
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            if joined && let Some(error) = owner.state.workspace_error() {
                return Err(SessionError::unavailable(text(error, "message")));
            }
            Attempt::begin(session, &mut owner, cancellation)?
        };
        self.run_attempt(attempt, progress)
    }

    fn run_attempt(&self, attempt: Attempt, progress: &(dyn Fn(&str) + Sync)) -> Result<()> {
        let session = attempt.session.clone();
        let result = if lock(&session.inner).state.prepares_sources() {
            // a resumed or retried attempt has no job to bound it.
            let timed_out = AtomicBool::new(false);
            let (done, running) = std::sync::mpsc::channel::<()>();
            std::thread::scope(|scope| {
                let (cancel, timed_out) = (&attempt.cancel, &timed_out);
                scope.spawn(move || {
                    if running.recv_timeout(PREPARATION_LIMIT)
                        == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
                    {
                        timed_out.store(true, Ordering::Release);
                        cancel.cancel();
                    }
                });
                let _done = done;
                self.compose(&session, cancel, timed_out, progress)
            })
        } else {
            self.compose(&session, &attempt.cancel, &AtomicBool::new(false), progress)
        };
        drop(attempt);
        if result.is_ok() {
            session.start_turn();
        }
        result
    }

    /// Go on with a preparation that a stopped server left unfinished. One
    /// that failed waits for a person to retry it.
    pub(crate) fn resume_preparation(&self, session: &Arc<Session>) {
        let unfinished = {
            let owner = lock(&session.inner);
            owner.state.prepares_sources()
                && owner.state.workspace_pending()
                && owner.state.workspace_error().is_none()
                && !owner.ending()
        };
        if !unfinished {
            return;
        }
        let (manager, session) = (self.clone(), session.clone());
        // the caller may hold the operation fence, which resolving takes.
        std::thread::spawn(move || {
            let attempt = {
                let mut owner = lock(&session.inner);
                if owner.saving || owner.state.workspace_error().is_some() {
                    return;
                }
                Attempt::begin(&session, &mut owner, &CancellationToken::new())
            };
            if let Ok(attempt) = attempt {
                let _ = manager.run_attempt(attempt, &|_| {});
            }
        });
    }

    /// Go on with what a stopped server left unfinished, as listing
    /// summaries show it. A preparing session loads and goes on: what it was
    /// told would otherwise wait until someone opens it. A turn it left
    /// running ends as interrupted: until then the session is listed as
    /// running and holds back a server upgrade.
    pub(crate) fn recover_unfinished(&self) -> Result<()> {
        let mut retry = None;
        for info in &*self.list_shared()? {
            let id = text(info, "id");
            let preparing = text(info, "status") == "provisioning"
                && !info["volume"]["requested"].is_null()
                && info["provisioning"]["error"].is_null();
            let recovered = if preparing {
                self.get(id).map(drop)
            } else if text(info, "status") != "closed" && !text(info, "turn").is_empty() {
                self.end_abandoned_turn(id)
            } else {
                continue;
            };
            if let Err(error) = recovered {
                eprintln!("ev: session {id}: {error}");
                // Finish the pass, but retry transient storage errors on
                // the next tick. A live writer reports a conflict.
                if !preparing && error.code == ErrorCode::Unavailable {
                    retry = Some(error);
                }
            }
        }
        retry.map_or(Ok(()), Err)
    }

    /// Try a failed preparation again. Returns once the attempt is recorded;
    /// the journal says how it goes. One already in progress is left alone.
    pub fn retry_preparation(&self, id: &str) -> Result<()> {
        let session = self.get(id)?;
        let attempt = {
            let mut owner = lock(&session.inner);
            if !owner.state.prepares_sources() {
                return Err(SessionError::conflict(
                    "only a session recorded before its sources retries them",
                ));
            }
            if owner.state.workspace_ready() || owner.preparing.is_some() {
                return Ok(());
            }
            if owner.saving {
                return Err(SessionError::conflict("the session is busy; retry"));
            }
            Attempt::begin(&session, &mut owner, &CancellationToken::new())?
        };
        let manager = self.clone();
        std::thread::spawn(move || {
            let _ = manager.run_attempt(attempt, &|_| {});
        });
        Ok(())
    }

    fn existing_volumes(&self, request: &Request) -> Result<Option<Arc<Session>>> {
        let Some(session) = self.load_existing_under_fence(&request.id)? else {
            return Ok(None);
        };
        let hash = request.identity_hash()?;
        if text(
            &lock(&session.inner).state.session["volume"],
            "request_hash",
        ) != hash
        {
            return Err(SessionError::conflict(
                "session id belongs to a different request",
            ));
        }
        Ok(Some(session))
    }

    /// A directory input must not copy ev's own state or configuration, or
    /// a whole home directory, into a volume.
    fn check_directory(&self, directory: &str) -> Result<()> {
        let Ok(path) = std::path::Path::new(directory).canonicalize() else {
            return Ok(());
        };
        let canonical =
            |path: &std::path::Path| path.canonicalize().unwrap_or_else(|_| path.into());
        let state = canonical(self.state_directory()?);
        let config = canonical(&self.config.config_directory);
        let home = canonical(&self.config.user_home);
        let refuse = |what: String| {
            Err(SessionError::invalid(format!(
                "copying {} would take {what}; run from a project directory or name one with --input checkout=dir:PATH",
                path.display()
            )))
        };
        if path == std::path::Path::new("/") || home.starts_with(&path) {
            return refuse("your whole home directory".into());
        }
        // state below the directory is fine when Git ignores it, since the
        // copy leaves ignored paths out. Git runs only when it can matter.
        let ignored = if state.starts_with(&path) || config.starts_with(&path) {
            ev_store::volume::git_ignored(&path)
        } else {
            std::collections::BTreeSet::new()
        };
        let copied = |other: &std::path::Path| {
            other
                .strip_prefix(&path)
                .is_ok_and(|inside| !inside.ancestors().any(|at| ignored.contains(at)))
        };
        for (other, what) in [(&state, "ev's state"), (&config, "ev's configuration")] {
            if path.starts_with(other) || copied(other) {
                return refuse(format!("{what} in {}", other.display()));
            }
        }
        Ok(())
    }

    /// Pull every resource version the request names.
    #[allow(clippy::too_many_lines)] // one arm per kind of source, in order.
    fn resolve_inputs(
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
            .then(|| {
                Ok::<_, SessionError>(github::Service::new(
                    self.config.config_directory.join(github::SETTINGS_FILE),
                    self.state_directory()?.join("github"),
                ))
            })
            .transpose()?;
        let mut inputs = Vec::new();
        for request in requests {
            if cancellation.is_cancelled() {
                return Err(SessionError::unavailable("volume composition cancelled"));
            }
            let action = if !request.repository.is_empty() {
                "Resolving Git source"
            } else if !request.pull_request.is_empty() || IssueSource::for_input(request).is_some()
            {
                "Resolving capture"
            } else {
                "Checking source"
            };
            progress(&format!("{action} {}", request.name));
            if !request.directory.is_empty() {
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
                inputs.push(VolumeInput {
                    name: request.name.clone(),
                    directory: directory.to_string_lossy().into_owned(),
                    ..VolumeInput::default()
                });
                continue;
            }
            if !request.jira.is_empty() {
                inputs.push(self.resolve_jira(request, &volumes, cancellation)?);
                continue;
            }
            if let Some(service) = github.as_ref().filter(|_| !request.github_issue.is_empty()) {
                inputs.push(Self::resolve_github_issue(
                    service,
                    request,
                    &volumes,
                    cancellation,
                )?);
                continue;
            }
            if !request.pull_request.is_empty() {
                inputs.push(self.resolve_pull_request(request, &volumes, cancellation)?);
                continue;
            }
            if request.repository.is_empty() {
                let reader = self.settled_reader(&volumes, &request.volume)?;
                reader
                    .directory(Path::new(&request.path))
                    .map_err(dirty_as_conflict)?;
                inputs.push(VolumeInput {
                    name: request.name.clone(),
                    volume: request.volume.clone(),
                    path: request.path.clone(),
                    ..VolumeInput::default()
                });
                continue;
            }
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
            let known = if request.commit.is_empty() {
                tip
            } else {
                Some(request.commit.clone())
            };
            let cached = match known {
                Some(commit) => cached_version(&volumes, &definition, &commit)
                    .map_err(dirty_as_conflict)?
                    .map(|_| commit),
                None => None,
            };
            let (commit, reused) = if let Some(commit) = cached {
                (commit, false)
            } else {
                run_project(async {
                    if request.commit.is_empty()
                        && !request.branch.is_empty()
                        && let Some(tip) = provisioner
                            .prefetched_tip(&volumes, &definition, cancellation)
                            .await?
                    {
                        return Ok((tip, true));
                    }
                    let tip = provisioner.resolve(&definition, cancellation).await?;
                    let commit = if request.commit.is_empty() {
                        tip
                    } else {
                        request.commit.clone()
                    };
                    Ok((commit, false))
                })?
            };
            if !reused {
                run_project(provisioner.version_volume(
                    &volumes,
                    &definition,
                    &commit,
                    cancellation,
                ))?;
            }
            inputs.push(VolumeInput {
                name: request.name.clone(),
                repository: definition.repository,
                commit,
                branch: definition.base_branch,
                ..VolumeInput::default()
            });
        }
        Ok(inputs)
    }

    fn settled_reader(&self, volumes: &Volumes, handle: &str) -> Result<Reader> {
        // load persisted workspace links before taking the volume lease.
        self.catalog.load_cache();
        let reader = volumes.reader(handle).map_err(dirty_as_conflict)?;
        self.check_settled(reader.volume())?;
        Ok(reader)
    }

    /// A volume is an output only once no open session works in it: copying
    /// files that a session is writing could capture a torn state. Callers
    /// hold the volume's reader, so no fork can start meanwhile.
    fn check_settled(&self, volume: &Volume) -> Result<()> {
        if let Some(owner) = volume.labels.get("session") {
            match self.capture_lifecycle_state(owner) {
                Ok(state) if !state.closed => {
                    return Err(SessionError::conflict(format!(
                        "session {owner} is open. Save files outside its volume first. \
                         ev close discards the volume"
                    )));
                }
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        if let Some(other) = self.working_in(&volume.path)? {
            return Err(SessionError::conflict(format!(
                "close session {other}, which works in volume {}, before using it",
                volume.handle
            )));
        }
        Ok(())
    }

    /// An open session whose directory is inside `path`.
    fn working_in(&self, path: &Path) -> Result<Option<String>> {
        self.scan_working_in(path, |_| Ok(()))
    }

    fn scan_working_in(
        &self,
        path: &Path,
        mut before_read: impl FnMut(&str) -> Result<()>,
    ) -> Result<Option<String>> {
        for entry in fs::read_dir(&self.config.directory)? {
            let name = entry?.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".jsonl")) else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            before_read(id)?;
            let within = |closed: bool, links: &Value| {
                !closed && Path::new(text(links, "cwd")).starts_with(path)
            };
            let working = if let Some(working) = self.with_links(id, within) {
                working
            } else {
                #[cfg(test)]
                if let Some(hook) = BEFORE_WORKING_REPLAY.take() {
                    hook();
                }
                match self.readable_state(id) {
                    Ok(state) => within(state.closed, &state.session),
                    Err(error)
                        if error.code == ErrorCode::Invalid
                            && self.retired_dependency_header(id).is_some_and(|header| {
                                !crate::lifecycle::retired_header_may_use(&header, path)
                            }) =>
                    {
                        false
                    }
                    Err(error) => return Err(error),
                }
            };
            if working {
                return Ok(Some(id.to_owned()));
            }
        }
        Ok(None)
    }

    /// Resolve the sources of a session recorded before them. They are
    /// recorded only once every version is sealed on this server: a commit
    /// recorded earlier could be gone from its branch when a retry looks.
    fn resolve_recorded(
        &self,
        session: &Session,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<()> {
        let requested = {
            let owner = lock(&session.inner);
            if !owner.state.prepares_sources() || owner.state.sources_resolved() {
                return Ok(());
            }
            owner.state.session["volume"]["requested"].clone()
        };
        let requested: Vec<VolumeInput> = serde_json::from_value(requested)?;
        let inputs = self.resolve_inputs(&requested, cancellation, progress)?;
        // as for a header that names its inputs, a capture must not be
        // removed between this check and the record that retains it.
        let _operation = self.operation();
        self.check_issue_captures(&inputs)?;
        let mut owner = lock(&session.inner);
        if cancellation.is_cancelled() {
            return Err(SessionError::unavailable("workspace preparation cancelled"));
        }
        session.append(
            &mut owner,
            ev_protocol::TYPE_WORKSPACE_SOURCES,
            "workspace_sources",
            json!(ev_protocol::WorkspaceSources { inputs }),
            AppendClass::Normal,
        )
    }

    fn compose(
        &self,
        session: &Session,
        cancellation: &CancellationToken,
        timed_out: &AtomicBool,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<()> {
        let (description, ready, early) = {
            let owner = lock(&session.inner);
            (
                owner.state.session.clone(),
                owner.state.workspace_ready(),
                owner.state.prepares_sources(),
            )
        };
        if ready {
            return self.verify_volume(&description);
        }
        let result = self
            .resolve_recorded(session, cancellation, progress)
            .and_then(|()| {
                let description = lock(&session.inner).state.session.clone();
                self.fill(session, &description, cancellation, progress)
            })
            .map_err(|error| {
                if early && timed_out.load(Ordering::Acquire) {
                    return SessionError::unavailable("preparing the workspace took too long");
                }
                error
            });
        if let Err(error) = &result {
            // a stopping server leaves no failure, so the next one goes on.
            let interrupted =
                early && cancellation.is_cancelled() && !timed_out.load(Ordering::Acquire);
            let mut owner = lock(&session.inner);
            if owner.broken.is_none() && !interrupted {
                let mut message = if early {
                    error.to_string()
                } else {
                    format!("Volume composition failed: {error}")
                };
                message.truncate(message.floor_char_boundary(1000));
                let phase = if early && !owner.state.sources_resolved() {
                    "sources"
                } else {
                    "composing"
                };
                session.append(
                    &mut owner,
                    "workspace_error",
                    "workspace_error",
                    serde_json::to_value(ev_protocol::WorkspaceError {
                        phase: phase.into(),
                        message,
                        code: None,
                    })?,
                    AppendClass::Finalization,
                )?;
            }
        }
        result
    }

    #[allow(clippy::too_many_lines)] // each kind of input is copied in place, in order.
    fn fill(
        &self,
        session: &Session,
        description: &Value,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<()> {
        let spec: SessionVolume = serde_json::from_value(description["volume"].clone())?;
        let id = text(description, "id");
        let cwd = PathBuf::from(text(description, "cwd"));
        let volumes = self.volume_store()?;
        let provisioner = self.provisioner()?;
        let cancelled = || cancellation.is_cancelled() || lock(&session.inner).stopping;
        progress("Creating workspace");
        let stage = volumes
            .stage(&Spec {
                handle: spec.handle.clone(),
                labels: BTreeMap::from([("session".to_owned(), id.to_owned())]),
            })
            .map_err(dirty_as_conflict)?;
        let mut ownership = None;
        if let Stage::Staged(mut staged) = stage {
            for input in &spec.inputs {
                let to = Path::new(if input.name == "." { "" } else { &input.name });
                let action = if !input.repository.is_empty() {
                    "Preparing checkout"
                } else if !input.volume.is_empty() && IssueSource::for_input(input).is_none() {
                    "Copying volume"
                } else {
                    "Copying source"
                };
                progress(&format!("{action} {}", input.name));
                if !input.directory.is_empty() {
                    let directory = Path::new(&input.directory);
                    // Use the job's cancellation, not a timeout that drops the
                    // future before it can reap Git.
                    let ignored = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()?
                        .block_on(ev_store::volume::git_ignored_cancellable(
                            directory,
                            cancellation,
                        ))
                        .map_err(dirty_as_conflict)?;
                    staged
                        .copy_dir(directory, to, &ignored, &cancelled)
                        .map_err(dirty_as_conflict)?;
                    continue;
                }
                if !input.pull_request.is_empty() {
                    // the captured discussion, then the head's checkout in it.
                    let reader = volumes.reader(&input.volume).map_err(dirty_as_conflict)?;
                    staged
                        .copy_in(&reader, Path::new(""), to, &cancelled)
                        .map_err(dirty_as_conflict)?;
                    let definition = Definition {
                        repository: input.repository.clone(),
                        base_branch: input.branch.clone(),
                    };
                    let version = run_project(provisioner.version_volume(
                        &volumes,
                        &definition,
                        &input.commit,
                        cancellation,
                    ))?;
                    let reader = volumes.reader(&version.handle).map_err(dirty_as_conflict)?;
                    let checkout = to.join("checkout");
                    staged
                        .copy_in(&reader, Path::new(""), &checkout, &cancelled)
                        .map_err(dirty_as_conflict)?;
                    run_project(switch_branch(
                        &staged.data().join(&checkout),
                        &format!("ev/task/{id}"),
                        &input.commit,
                        cancellation,
                    ))?;
                    continue;
                }
                if let Some(source) = IssueSource::for_input(input) {
                    let reader = volumes.reader(&input.volume).map_err(dirty_as_conflict)?;
                    let bytes = verified_issue_bytes(reader.volume(), &input.volume, source)?;
                    let destination = staged.data().join(to);
                    fs::create_dir(&destination)?;
                    fs::write(destination.join(ISSUE_FILE), bytes)?;
                    continue;
                }
                if input.repository.is_empty() {
                    let reader = self.settled_reader(&volumes, &input.volume)?;
                    staged
                        .copy_in(&reader, Path::new(&input.path), to, &cancelled)
                        .map_err(dirty_as_conflict)?;
                    continue;
                }
                let definition = Definition {
                    repository: input.repository.clone(),
                    base_branch: input.branch.clone(),
                };
                let version = run_project(provisioner.version_volume(
                    &volumes,
                    &definition,
                    &input.commit,
                    cancellation,
                ))?;
                let reader = volumes.reader(&version.handle).map_err(dirty_as_conflict)?;
                staged
                    .copy_in(&reader, Path::new(""), to, &cancelled)
                    .map_err(dirty_as_conflict)?;
                run_project(switch_branch(
                    &staged.data().join(to),
                    &format!("ev/task/{id}"),
                    &input.commit,
                    cancellation,
                ))?;
            }
            if cancelled() {
                return Err(SessionError::unavailable("volume composition cancelled"));
            }
            #[cfg(test)]
            tests::BEFORE_PUBLISH.with(|hook| {
                if let Some(hook) = hook.take() {
                    hook(&staged.data());
                }
            });
            ownership = staged
                .publish_session(id, text(description, "incarnation"))
                .map_err(dirty_as_conflict)?;
        }
        #[cfg(test)]
        if tests::INTERRUPT_AFTER_PUBLISH.with(|flag| flag.replace(false)) {
            return Err(SessionError::unavailable("interrupted after publish"));
        }
        progress("Finishing workspace setup");
        let discovery =
            ev_store::instructions::discover_managed(&cwd, &self.config.config_directory)
                .map_err(dirty_as_conflict)?;
        let skills = ev_tools::skills::discover(
            &cwd,
            &self.config.user_home,
            &self.config.config_directory,
            true,
        );
        let mut owner = lock(&session.inner);
        session.append(
            &mut owner,
            "workspace_ready",
            "workspace_ready",
            {
                let mut ready = json!({"id":id,"path":cwd,"instructions":discovery.instructions,"instruction_sources":discovery.instruction_sources,"skills":skills.catalog});
                if let Some(ownership) = ownership {
                    ready["creation_ownership"] = json!(ownership);
                }
                ready
            },
            AppendClass::Normal,
        )
    }

    /// Passive ownership inspection, separate from readiness and startup.
    #[allow(dead_code)] // consumed by the future reclamation policy
    pub(crate) fn confirms_volume_creation(&self, session: &Session) -> bool {
        let Ok(root) = self.state_directory() else {
            return false;
        };
        let Some(header) = session.event(1) else {
            return false;
        };
        let info = &header["session"];
        let Some(event) = session
            .events_mentioning("workspace_ready")
            .into_iter()
            .find(|event| event["type"] == "workspace_ready")
        else {
            return false;
        };
        let ready = &event["workspace_ready"];
        let Ok(binding) = serde_json::from_value::<ev_store::volume::CreationOwnership>(
            ready["creation_ownership"].clone(),
        ) else {
            return false;
        };
        creation_matches_session(&binding, info, ready)
            && ev_store::volume::confirms_creation(&root.join("volumes"), &binding)
    }

    /// The recorded volume exists where the session runs.
    pub(crate) fn verify_volume(&self, description: &Value) -> Result<()> {
        let handle = text(&description["volume"], "handle");
        let volumes = self.volume_store()?;
        if volumes.get(handle).map_err(dirty_as_conflict)?.is_none()
            || volumes.path(handle) != Path::new(text(description, "cwd"))
        {
            return Err(SessionError::unavailable(
                "the session volume is missing; inspect the volume store",
            ));
        }
        Ok(())
    }

    pub fn list_volumes(&self) -> Result<Vec<Volume>> {
        self.volume_store()?.list().map_err(dirty_as_conflict)
    }

    pub fn get_volume(&self, handle: &str) -> Result<Volume> {
        self.volume_store()?
            .get(handle)
            .map_err(dirty_as_conflict)?
            .ok_or_else(|| SessionError::new(ErrorCode::NotFound, "volume not found"))
    }

    /// A removal may have won the race between publication and admission.
    /// Check under the same operation fence used by `retire_volume`.
    fn check_issue_captures(&self, inputs: &[VolumeInput]) -> Result<()> {
        for (input, source) in inputs
            .iter()
            .filter_map(|input| IssueSource::for_input(input).map(|source| (input, source)))
        {
            if self
                .get_volume(&input.volume)
                .is_ok_and(|volume| IssueSource::for_volume(&volume) == Some(source))
            {
                continue;
            }
            return Err(SessionError::conflict(format!(
                "the {} capture was removed during preparation; retry the session",
                source.label()
            )));
        }
        Ok(())
    }

    /// Remove a volume no session owns or works in. A session's volume goes
    /// with the session; a recorded issue capture stays live until deletion.
    pub fn destroy_volume(&self, handle: &str) -> Result<()> {
        self.retire_volume(handle)?
            .remove()
            .map_err(dirty_as_conflict)
    }

    fn retire_volume(&self, handle: &str) -> Result<Retired> {
        let volume = self.get_volume(handle)?;
        self.catalog.load_cache();
        if let Some(source) = IssueSource::for_volume(&volume) {
            // Replay may fold whole journals. Record what the scan covered
            // before taking the fence that excludes creates and loads.
            let mut checked = BTreeMap::new();
            let worker = self.scan_working_in(&volume.path, |id| {
                checked.insert(id.to_owned(), journal_file_key(&self.path(id))?);
                Ok(())
            })?;
            Self::check_volume_worker(worker)?;

            let _operation = self.operation();
            self.check_volume_owner(&volume)?;
            self.check_issue_retirement(&volume, &checked, source)?;
            // Never wait behind an exporter while holding the admission fence.
            return self
                .volume_store()?
                .retire_current_now(&volume)
                .map_err(dirty_as_conflict);
        }
        self.check_volume_removal(&volume)?;
        self.volume_store()?
            .retire_current(&volume)
            .map_err(dirty_as_conflict)
    }

    fn check_volume_removal(&self, volume: &Volume) -> Result<()> {
        self.check_volume_owner(volume)?;
        Self::check_volume_worker(self.working_in(&volume.path)?)
    }

    fn check_volume_owner(&self, volume: &Volume) -> Result<()> {
        if let Some(owner) = volume.labels.get("session")
            && self.path(owner).exists()
        {
            return Err(SessionError::conflict(format!(
                "session {owner} owns this volume. ev close discards its workspace. \
                 ev sessions delete also removes volumes retained by older archives"
            )));
        }
        Ok(())
    }

    fn check_volume_worker(worker: Option<String>) -> Result<()> {
        if let Some(other) = worker {
            return Err(SessionError::conflict(format!(
                "close session {other}, which works in this volume, before removing it"
            )));
        }
        Ok(())
    }

    fn check_issue_retirement(
        &self,
        volume: &Volume,
        checked: &BTreeMap<String, FileKey>,
        source: IssueSource,
    ) -> Result<()> {
        // the first event records the capture even for unloaded, closed, or
        // not-yet-composed sessions. Do not start replay just to find it.
        for entry in fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".jsonl"))
                .filter(|id| valid_id(id))
            else {
                continue;
            };
            let (header, metadata) = passive_volume_header(&entry.path()).ok_or_else(|| {
                SessionError::conflict(format!(
                    "cannot check whether session {id} retains the {} capture",
                    source.label()
                ))
            })?;
            let sources = if requests_source(&header, source) {
                match later_sources(&entry.path())? {
                    LaterSources::Resolved(inputs) => inputs,
                    LaterSources::Never => Value::Null,
                    LaterSources::Preparing => {
                        return Err(SessionError::conflict(format!(
                            "session {id} is preparing a {} source; retry when it is ready",
                            source.label()
                        )));
                    }
                }
            } else {
                header["session"]["volume"]["inputs"].clone()
            };
            if sources.as_array().is_some_and(|inputs| {
                inputs.iter().any(|input| {
                    !text(input, source.field()).is_empty()
                        && text(input, "volume") == volume.handle
                })
            }) {
                return Err(SessionError::conflict(format!(
                    "session {id} retains this {} capture; delete the session first",
                    source.label()
                )));
            }
            // cwd is fixed by the first record. Only a journal working in
            // this volume needs the scan's proof that it was closed. A new
            // or changed candidate must be checked on a retry, not replayed
            // under the fence.
            if Path::new(text(&header["session"], "cwd")).starts_with(&volume.path)
                && checked.get(id) != Some(&FileKey::of(&metadata))
            {
                return Err(SessionError::conflict(format!(
                    "session {id} changed during the volume scan; retry removal"
                )));
            }
        }
        Ok(())
    }

    /// Whether the volume can be exported now.
    pub fn exportable(&self, handle: &str) -> Result<()> {
        self.settled_reader(&self.volume_store()?, handle)?;
        Ok(())
    }

    pub fn export_volume(&self, handle: &str, out: impl std::io::Write) -> Result<()> {
        let volumes = self.volume_store()?;
        let reader = self.settled_reader(&volumes, handle)?;
        volumes.export(&reader, out).map_err(dirty_as_conflict)
    }

    /// Create a volume from a checkout another machine sent as a tar stream,
    /// dropping links that point outside it. A live handle is returned as is.
    pub fn upload_volume(
        &self,
        handle: &str,
        labels: BTreeMap<String, String>,
        archive: impl std::io::Read,
    ) -> Result<Volume> {
        let spec = Spec {
            handle: handle.to_owned(),
            labels,
        };
        self.volume_store()?
            .import_checkout(&spec, archive)
            .map_err(dirty_as_conflict)
    }

    /// Create a volume from a tar stream under `handle`. A volume already
    /// live with the same labels is returned as is, so a copy is idempotent.
    pub fn import_volume(
        &self,
        handle: &str,
        labels: BTreeMap<String, String>,
        archive: impl std::io::Read,
    ) -> Result<Volume> {
        let spec = Spec {
            handle: handle.to_owned(),
            labels,
        };
        let volume = self
            .volume_store()?
            .import(&spec, archive)
            .map_err(dirty_as_conflict)?;
        if volume
            .labels
            .get("resource")
            .is_some_and(|value| value == "git")
            && let Ok(provisioner) = self.provisioner()
        {
            // a missing hint costs only the optimization, not the import.
            let _ = run_project(provisioner.remember_prefetch(&volume));
        }
        Ok(volume)
    }

    /// Under the manager admission fence, prove no active session can still
    /// use the owned workspace. A damaged journal may only rule out a known
    /// disjoint binding, never prove an occupied workspace settled.
    pub(crate) fn check_reclaim_users(&self, id: &str, path: &Path) -> Result<()> {
        let works_there = |links: &Value| {
            let cwd = Path::new(text(links, "cwd"));
            if !cwd.is_absolute() || cwd.starts_with(path) {
                return true;
            }
            match cwd.canonicalize() {
                Ok(canonical) => canonical.starts_with(path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    !missing_cwd_disjoint(cwd, path) && !prepares_beside(links, path)
                }
                Err(_) => true,
            }
        };
        for entry in fs::read_dir(&self.config.directory)? {
            let name = entry?.file_name();
            let Some(other) = name.to_str().and_then(|name| name.strip_suffix(".jsonl")) else {
                continue;
            };
            if !valid_id(other) || other == id {
                continue;
            }
            let uses = |closed: bool, links: &Value| !closed && works_there(links);
            let loaded = self.loaded(other);
            let active = if let Some(other) = loaded.as_ref() {
                let owner = lock(&other.inner);
                if owner.broken.is_some() || other.inner.is_poisoned() {
                    // Retain on a failed live fold; the caller can retry.
                    return Err(SessionError::conflict(
                        "another session's workspace use is uncertain",
                    ));
                }
                works_there(&owner.state.session)
                    && (!owner.state.closed
                        || (other.tools.get().is_some()
                            && owner.resource_cleanup != crate::ResourceCleanup::Complete)
                        || other.lifecycle.try_lock().is_err()
                        || self
                            .config
                            .archive_terminal_idle
                            .as_ref()
                            .is_some_and(|idle| !idle(other)))
            } else if let Some(active) = self.with_links(other, uses) {
                active
            } else {
                match self.capture_lifecycle_state(other) {
                    Ok(state) => uses(state.closed, &state.session),
                    Err(error)
                        if error.code == ErrorCode::Invalid
                            && self.retired_dependency_header(other).is_some_and(|header| {
                                !crate::lifecycle::retired_header_may_use(&header, path)
                                    && !Path::new(text(&header, "cwd"))
                                        .canonicalize()
                                        .is_ok_and(|p| p.starts_with(path))
                            }) =>
                    {
                        false
                    }
                    Err(error) => return Err(error),
                }
            };
            if active {
                return Err(SessionError::conflict(format!(
                    "close session {other}, which may work in this volume, before retrying cleanup"
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn archive_creation_binding(
        state: &AuthoritativeState,
    ) -> Result<ev_store::volume::CreationOwnership> {
        let proof = state.creation_ownership().ok_or_else(|| {
            SessionError::conflict(
                "session volume has no creation ownership evidence; workspace retained",
            )
        })?;
        let binding: ev_store::volume::CreationOwnership = serde_json::from_value(proof.clone())?;
        let info = &state.session;
        if binding.session_id != text(info, "id")
            || binding.incarnation != text(info, "incarnation")
            || binding.handle != text(&info["volume"], "handle")
            || binding.path.as_os_str() != text(info, "cwd")
        {
            return Err(SessionError::conflict(
                "session volume creation ownership does not match; workspace retained",
            ));
        }
        Ok(binding)
    }

    /// An early session reserves a handle before its checkout exists.
    /// A later upload or import at that handle does not belong to it.
    pub(crate) fn session_volume_for_delete(
        &self,
        id: &str,
        handle: &str,
        cwd: &str,
    ) -> Result<Option<Volume>> {
        if handle.is_empty() {
            return Ok(None);
        }
        let store = self.volume_store()?;
        let Some(volume) = store.get(handle).map_err(dirty_as_conflict)? else {
            if store
                .has_workspace_entry(handle)
                .map_err(dirty_as_conflict)?
            {
                return Err(SessionError::conflict(
                    "workspace metadata is missing. Inspect the volume before deleting the session",
                ));
            }
            return Ok(None);
        };
        if volume.handle != handle
            || volume.path != Path::new(cwd)
            || volume.labels.len() != 1
            || volume.labels.get("session").map(String::as_str) != Some(id)
        {
            return Err(SessionError::conflict(
                "the volume does not match the session's workspace. Retaining both",
            ));
        }
        Ok(Some(volume))
    }

    /// Recheck the inspected volume under its lease. The manager fence
    /// excludes session admissions, but an upload can still reuse a handle.
    pub(crate) fn retire_session_volume(&self, volume: &Volume) -> Result<Option<Retired>> {
        #[cfg(test)]
        if let Some(hook) = BEFORE_FENCED_VOLUME_LOCK.take() {
            hook();
        }
        match self.volume_store()?.retire_current_now(volume) {
            Ok(retired) => Ok(Some(retired)),
            Err(ev_store::Error::NotFound(_)) => Ok(None),
            Err(error) => Err(dirty_as_conflict(error)),
        }
    }

    /// While forking a volume session, keep readers from starting a copy of
    /// the volume the fork will write to.
    pub(crate) fn hold_volume(
        &self,
        description: &Value,
    ) -> Result<Option<ev_store::volume::Lock>> {
        let handle = text(&description["volume"], "handle");
        if handle.is_empty() {
            return Ok(None);
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_FENCED_VOLUME_LOCK.take() {
            hook();
        }
        match self
            .volume_store()?
            .hold_now(handle)
            .map_err(dirty_as_conflict)?
        {
            Some(hold) => Ok(Some(hold)),
            None => Err(SessionError::conflict(
                "the volume is being copied or exported; retry the fork",
            )),
        }
    }
}

mod capture;
mod pull;
#[cfg(test)]
mod tests;

#[cfg(test)]
thread_local! {
    pub(crate) static BEFORE_OWNED_REMOVAL: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static BEFORE_FENCED_VOLUME_LOCK: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static BEFORE_WORKING_REPLAY: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

fn creation_matches_session(
    binding: &ev_store::volume::CreationOwnership,
    info: &Value,
    ready: &Value,
) -> bool {
    binding.session_id == text(info, "id")
        && binding.session_id == text(ready, "id")
        && binding.incarnation == text(info, "incarnation")
        && binding.handle == text(&info["volume"], "handle")
        && binding.path.as_os_str() == text(info, "cwd")
        && binding.path.as_os_str() == text(ready, "path")
}

/// Check the shape of the sources asked for, before anything is acquired.
fn check_requests(requests: &[VolumeInput]) -> Result<()> {
    let mut names = std::collections::HashSet::new();
    for request in requests {
        // recorded root inputs still replay and retry, but new inputs
        // always leave the outer workspace owned by the session.
        if !valid_input_name(&request.name, false) || !names.insert(request.name.as_str()) {
            return Err(SessionError::invalid(
                "inputs need unique named subdirectories: 1-64 ASCII letters, digits, dots, underscores or dashes, starting with a letter or digit",
            ));
        }
        if request.repository.is_empty() {
            if !request.branch.is_empty() || !request.commit.is_empty() {
                return Err(SessionError::invalid(
                    "only Git inputs accept a branch or commit",
                ));
            }
        } else {
            if request.branch.is_empty() && request.commit.is_empty() {
                Definition::validate_repository(&request.repository).map_err(dirty_as_conflict)?;
            } else {
                Definition {
                    repository: request.repository.clone(),
                    base_branch: request.branch.clone(),
                }
                .validate_source()
                .map_err(dirty_as_conflict)?;
            }
            if !request.commit.is_empty() && !ev_protocol::is_lower_hex(&request.commit, 40) {
                return Err(SessionError::invalid(
                    "a Git commit is a full 40-character lowercase hexadecimal ID",
                ));
            }
        }
        if request.volume.is_empty() && !request.path.is_empty() {
            return Err(SessionError::invalid("only volume inputs accept a path"));
        }
        let sources = [
            &request.repository,
            &request.volume,
            &request.directory,
            &request.pull_request,
            &request.jira,
            &request.github_issue,
        ]
        .iter()
        .filter(|source| !source.is_empty())
        .count();
        if sources != 1 {
            return Err(SessionError::invalid(
                "an input names one Git repository, volume, directory, pull request, GitHub issue or Jira issue",
            ));
        }
        if !request.jira.is_empty() && ev_protocol::jira_issue_url(&request.jira).is_none() {
            return Err(SessionError::invalid(
                "expected a Jira input with only an issue browse URL",
            ));
        }
        if !request.github_issue.is_empty()
            && ev_protocol::github_issue_url(&request.github_issue).is_none()
        {
            return Err(SessionError::invalid(
                "expected a GitHub issue input with only an issue URL",
            ));
        }
    }
    Ok(())
}

/// A source that is not already on this server.
fn needs_network(input: &VolumeInput) -> bool {
    input.volume.is_empty() && input.directory.is_empty()
}

/// Whether the session of `header` was recorded before a `source` of its own.
fn requests_source(header: &Value, source: IssueSource) -> bool {
    header["session"]["volume"]["requested"]
        .as_array()
        .is_some_and(|inputs| {
            inputs
                .iter()
                .any(|input| !text(input, source.field()).is_empty())
        })
}

/// What a session recorded before its sources says of them later.
enum LaterSources {
    Resolved(Value),
    Preparing,
    /// It closed or failed first. A retry resolves them anew.
    Never,
}

/// Queued input of any size can precede the record, so this reads until it.
fn later_sources(path: &Path) -> Result<LaterSources> {
    let mut last = LaterSources::Preparing;
    for line in BufReader::new(fs::File::open(path)?).lines() {
        let line = line?;
        let kinds = [
            "workspace_sources",
            "workspace_error",
            "workspace_retry",
            "close",
        ];
        if !kinds
            .iter()
            .any(|kind| line.contains(&format!("\"{kind}\"")))
        {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            break;
        };
        match text(&event, "type") {
            ev_protocol::TYPE_WORKSPACE_SOURCES => {
                return Ok(LaterSources::Resolved(
                    event["workspace_sources"]["inputs"].clone(),
                ));
            }
            "close" | ev_protocol::TYPE_WORKSPACE_ERROR => last = LaterSources::Never,
            ev_protocol::TYPE_WORKSPACE_RETRY => last = LaterSources::Preparing,
            _ => {}
        }
    }
    Ok(last)
}

/// The journal version the volume dependency scan is about to check.
fn journal_file_key(path: &Path) -> Result<FileKey> {
    let metadata = fs::symlink_metadata(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            SessionError::not_found()
        } else {
            e.into()
        }
    })?;
    if !metadata.is_file() {
        return Err(SessionError::invalid(
            "session journal must be a regular file",
        ));
    }
    Ok(FileKey::of(&metadata))
}

pub(super) fn passive_volume_header(path: &Path) -> Option<(Value, fs::Metadata)> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    Some((read_passive_header(file)?, metadata))
}

pub(super) fn read_passive_header(input: impl Read) -> Option<Value> {
    const LIMIT: u64 = 1 << 20;
    let mut line = Vec::new();
    BufReader::new(input.take(LIMIT + 1))
        .read_until(b'\n', &mut line)
        .ok()?;
    if line.len() as u64 > LIMIT || line.last() != Some(&b'\n') {
        return None;
    }
    let event: Value = serde_json::from_slice(&line).ok()?;
    (event["seq"] == 1 && event["type"] == "session").then_some(event)
}

//! Sessions that run like containers: each has its own volume, composed from
//! inputs before it can execute, and kept after it closes as its output.
//!
//! Creation pulls every resource version first, then records the session with
//! the resolved spec, then composes the volume and records readiness. A retry
//! with the same id and inputs finds the recorded spec and only finishes what
//! is missing; it never follows a newer commit or resets a ready volume.
use crate::error::dirty_as_conflict;
use crate::journal::AppendClass;
use crate::lifecycle::{RequestSettings, hash_json, run_project, validate_history};
use crate::{
    Arc, Duration, ErrorCode, Manager, Path, PathBuf, Result, Session, SessionError, Value, fs,
    json, lock, now, text, valid_id, validate_id,
};
use ev_protocol::{SessionVolume, VolumeInput, valid_input_name};
use ev_store::project::{
    Definition, cached_version, labels_cover, normalize_repository, switch_branch, version_spec,
};
use ev_store::volume::{Retired, Spec, Stage, Volume, Volumes};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tokio_util::sync::CancellationToken;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    #[serde(default)]
    inputs: Vec<VolumeInput>,
    #[serde(default)]
    settings: RequestSettings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pod: Option<ev_protocol::PodRequest>,
}

/// What a volume session request asks for, hashed as its retry identity.
#[derive(Serialize)]
struct Identity<'a> {
    id: &'a str,
    inputs: &'a [VolumeInput],
    pod: Option<&'a ev_protocol::PodRequest>,
    project_id: Option<&'a str>,
}

impl Request {
    /// The identity is what was asked for, not the defaults a client filled
    /// in, so rerunning the same command resumes the session.
    fn identity_hash(&self) -> Result<String> {
        hash_json(&Identity {
            id: &self.id,
            inputs: &self.inputs,
            pod: self.pod.as_ref(),
            project_id: self.project_id.as_deref(),
        })
    }
}

impl Manager {
    pub fn volume_store(&self) -> Result<Volumes> {
        Volumes::open(self.state_directory()?.join("volumes")).map_err(dirty_as_conflict)
    }

    /// Create a session from inputs; `progress` hears each slow step. With
    /// `listed_only`, as for a network caller, a pod must run in a pool
    /// that the server's settings list.
    pub fn create_volumes(
        &self,
        raw: Value,
        environment: Vec<String>,
        listed_only: bool,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<Arc<Session>> {
        let request: Request = serde_json::from_value(raw)?;
        validate_id(&request.id)?;
        // one read of settings admits a named pool and places the pod, even
        // when the request resumes a session. labels choose a pool only for
        // a new session; a retry resumes the one they chose.
        let named = request
            .pod
            .as_ref()
            .filter(|pod| pod.on.is_empty())
            .map(|pod| self.request_pool(pod, listed_only))
            .transpose()?;
        // the identity is what was asked for, not the defaults a client
        // filled in, so rerunning the same command resumes the session.
        let hash = request.identity_hash()?;
        let existing = {
            let _operation = self.operation();
            self.existing_volumes(&request.id, &hash)?
        };
        let session = if let Some(session) = existing {
            session
        } else {
            // reject placement before input or cluster discovery can have effects.
            if let Some(id) = &request.project_id {
                let catalog = self.work_projects()?;
                catalog.admit_active(id).map_err(dirty_as_conflict)?;
            }
            let inputs = self.resolve_inputs(&request.inputs, cancellation, progress)?;
            // reach the cluster before anything is copied or recorded, and
            // outside the manager's lock.
            let pod = match (&request.pod, named) {
                (Some(pod), Some(pool)) => Some(self.plan_pod(&request.id, pod, &pool)?),
                (Some(pod), None) => {
                    let pool = self.request_pool(pod, listed_only)?;
                    Some(self.plan_pod(&request.id, pod, &pool)?)
                }
                (None, _) => None,
            };
            let _operation = self.operation();
            if let Some(session) = self.existing_volumes(&request.id, &hash)? {
                session
            } else {
                let handle = Volumes::new_handle().map_err(dirty_as_conflict)?;
                let cwd = self.volume_store()?.path(&handle);
                let settings = self.project_settings(&request.settings)?;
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
                    inputs,
                };
                let mut description =
                    json!({"id":request.id,"cwd":cwd,"settings":settings,"volume":volume});
                if let Some(id) = &request.project_id {
                    description["project_id"] = json!(id);
                }
                if let Some(pod) = &pod {
                    description["pod"] = json!(pod);
                }
                if let Some(repository) = repository {
                    description["repository"] = json!(repository);
                }
                // reject a header the authority would refuse before creating
                // its journal.
                validate_history(&[
                    json!({"seq":1,"time":now(),"type":"session","session":description}),
                ])?;
                // inputs and pod discovery are slow; recheck only after both, then fence
                // retirement through durable admission, not later materialization.
                let _admission = request
                    .project_id
                    .as_deref()
                    .map(|id| {
                        self.work_projects()?
                            .admit_active(id)
                            .map_err(dirty_as_conflict)
                    })
                    .transpose()?;
                self.create_raw_locked(description, environment)?
            }
        };
        {
            let mut owner = lock(&session.inner);
            while owner.saving {
                if cancellation.is_cancelled() {
                    return Err(SessionError::unavailable("volume composition cancelled"));
                }
                owner = session
                    .changed
                    .wait_timeout(owner, Duration::from_millis(50))
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            if owner.state.closed || owner.stopping {
                return Err(SessionError::closed());
            }
            owner.saving = true;
        }
        let result = self.compose(&session, cancellation, progress);
        {
            let mut owner = lock(&session.inner);
            owner.saving = false;
            session.changed.notify_all();
        }
        result.map(|()| session)
    }

    fn existing_volumes(&self, id: &str, hash: &str) -> Result<Option<Arc<Session>>> {
        let Some(session) = self.existing_lifecycle(id)? else {
            return Ok(None);
        };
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

    /// Pull every resource version the request names, like pulling images
    /// before running a container.
    #[allow(clippy::too_many_lines)] // keep input validation beside source resolution.
    fn resolve_inputs(
        &self,
        requests: &[VolumeInput],
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<Vec<VolumeInput>> {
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
                Definition {
                    repository: request.repository.clone(),
                    base_branch: request.branch.clone(),
                }
                .validate_source()
                .map_err(dirty_as_conflict)?;
                if !request.commit.is_empty() && !ev_protocol::is_lower_hex(&request.commit, 40) {
                    return Err(SessionError::invalid(
                        "a Git commit is a full 40-character lowercase hexadecimal ID",
                    ));
                }
            }
            if request.volume.is_empty() && !request.path.is_empty() {
                return Err(SessionError::invalid("only volume inputs accept a path"));
            }
            let sources = [&request.repository, &request.volume, &request.directory]
                .iter()
                .filter(|source| !source.is_empty())
                .count();
            if sources != 1 {
                return Err(SessionError::invalid(
                    "an input names one Git repository, volume or directory",
                ));
            }
        }
        let volumes = self.volume_store()?;
        let mut inputs = Vec::new();
        for request in requests {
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
            if request.repository.is_empty() {
                let reader = volumes.reader(&request.volume).map_err(dirty_as_conflict)?;
                self.check_settled(reader.volume())?;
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
            let definition = Definition {
                repository: request.repository.clone(),
                base_branch: request.branch.clone(),
            };
            let commit = self
                .version(
                    &volumes,
                    &definition,
                    &request.commit,
                    cancellation,
                    progress,
                )?
                .0;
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

    /// The sealed checkout of a commit of `definition`, and the commit: the
    /// one in this server's store, else a copy of the one another machine
    /// holds, else a checkout fetched from Git. An empty `commit` means the
    /// branch tip, resolved once, here.
    fn version(
        &self,
        volumes: &Volumes,
        definition: &Definition,
        commit: &str,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<(String, Volume)> {
        let provisioner = self.provisioner()?;
        let cached =
            |commit: &str| cached_version(volumes, definition, commit).map_err(dirty_as_conflict);
        // a pinned commit already here needs no network at all.
        if !commit.is_empty()
            && let Some(volume) = cached(commit)?
        {
            return Ok((commit.to_owned(), volume));
        }
        // naming the commit takes one small request; fetching it is what a
        // peer's copy saves. a tip that cannot be read this way is left to
        // the fetch, which reports the failure.
        let known = if commit.is_empty() {
            run_project(provisioner.tip(definition, cancellation)).ok()
        } else {
            Some(commit.to_owned())
        };
        if let Some(commit) = known {
            if let Some(volume) = cached(&commit)? {
                return Ok((commit, volume));
            }
            if let Some(volume) =
                self.version_from_peers(volumes, definition, &commit, cancellation, progress)?
            {
                return Ok((commit, volume));
            }
        }
        progress("Fetching from Git");
        let tip = run_project(provisioner.resolve(definition, cancellation))?;
        let commit = if commit.is_empty() {
            tip
        } else {
            commit.to_owned()
        };
        let volume =
            run_project(provisioner.version_volume(volumes, definition, &commit, cancellation))?;
        Ok((commit, volume))
    }

    /// Copies a commit's checkout from another machine that holds it. A
    /// peer that fails, or a copy that breaks, is no error: Git still has
    /// the commit.
    fn version_from_peers(
        &self,
        volumes: &Volumes,
        definition: &Definition,
        commit: &str,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<Option<Volume>> {
        let Some(peers) = &self.config.volume_peers else {
            return Ok(None);
        };
        let spec = version_spec(definition, commit).map_err(dirty_as_conflict)?;
        progress("Looking for the checkout on other machines");
        // only a volume the peer labels as this commit's checkout: its
        // handle alone proves nothing, since anyone can compute it.
        let Some(found) = peers(
            &spec.handle,
            &|labels| labels_cover(labels, &spec.labels),
            cancellation,
        ) else {
            return Ok(None);
        };
        progress(&format!("Copying the checkout from {}", found.machine));
        // under this server's own labels for the commit, so the copy is
        // the same volume as one made here.
        match volumes.import(&spec, found.archive) {
            Ok(volume) => Ok(Some(volume)),
            Err(error) => {
                if cancellation.is_cancelled() {
                    return Err(SessionError::unavailable("volume composition cancelled"));
                }
                // another request may have finished the same checkout.
                if let Some(volume) =
                    cached_version(volumes, definition, commit).map_err(dirty_as_conflict)?
                {
                    return Ok(Some(volume));
                }
                progress(&format!("Copying from {} failed: {error}", found.machine));
                Ok(None)
            }
        }
    }

    /// A volume is an output only once no open session works in it: copying
    /// files that a session is writing could capture a torn state. Callers
    /// hold the volume's reader, so no fork can start meanwhile.
    fn check_settled(&self, volume: &Volume) -> Result<()> {
        if let Some(owner) = volume.labels.get("session") {
            match self.capture_lifecycle(owner) {
                Ok(events) if !validate_history(&events)?.closed => {
                    return Err(SessionError::conflict(format!(
                        "close session {owner} before using its volume"
                    )));
                }
                Ok(_) if !self.pod_settled(owner)? => {
                    return Err(SessionError::conflict(format!(
                        "close session {owner} again to copy its pod's workspace back first"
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
        for entry in fs::read_dir(&self.config.directory)? {
            let name = entry?.file_name();
            let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".jsonl")) else {
                continue;
            };
            if !valid_id(id) {
                continue;
            }
            let within = |closed: bool, links: &Value| {
                !closed && Path::new(text(links, "cwd")).starts_with(path)
            };
            let working = if let Some(working) = self.with_links(id, within) {
                working
            } else {
                let state = self.readable_state(id)?;
                within(state.closed, &state.session)
            };
            if working {
                return Ok(Some(id.to_owned()));
            }
        }
        Ok(None)
    }

    fn compose(
        &self,
        session: &Session,
        cancellation: &CancellationToken,
        progress: &(dyn Fn(&str) + Sync),
    ) -> Result<()> {
        let (description, ready) = {
            let owner = lock(&session.inner);
            (owner.state.session.clone(), owner.state.workspace_ready())
        };
        if ready {
            return self.verify_volume(&description);
        }
        let result = self.fill(session, &description, cancellation, progress);
        if let Err(error) = &result {
            let mut owner = lock(&session.inner);
            if owner.broken.is_none() {
                let mut message = format!("Volume composition failed: {error}");
                message.truncate(message.floor_char_boundary(1000));
                session.append(
                    &mut owner,
                    "workspace_error",
                    "workspace_error",
                    json!({"phase":"composing","message":message}),
                    AppendClass::Finalization,
                )?;
            }
        }
        result
    }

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
        let cancelled = || cancellation.is_cancelled() || lock(&session.inner).stopping;
        let stage = volumes
            .stage(&Spec {
                handle: spec.handle.clone(),
                labels: BTreeMap::from([("session".to_owned(), id.to_owned())]),
            })
            .map_err(dirty_as_conflict)?;
        if let Stage::Staged(mut staged) = stage {
            for input in &spec.inputs {
                let to = Path::new(if input.name == "." { "" } else { &input.name });
                if !input.directory.is_empty() {
                    let directory = Path::new(&input.directory);
                    let ignored = ev_store::volume::git_ignored(directory);
                    progress(&if ignored.is_empty() {
                        format!("Copying {}", input.directory)
                    } else {
                        format!("Copying {} without what Git ignores", input.directory)
                    });
                    staged
                        .copy_dir(directory, to, &ignored, &cancelled)
                        .map_err(dirty_as_conflict)?;
                    continue;
                }
                if input.repository.is_empty() {
                    let reader = volumes.reader(&input.volume).map_err(dirty_as_conflict)?;
                    self.check_settled(reader.volume())?;
                    staged
                        .copy_in(&reader, Path::new(&input.path), to, &cancelled)
                        .map_err(dirty_as_conflict)?;
                    continue;
                }
                let definition = Definition {
                    repository: input.repository.clone(),
                    base_branch: input.branch.clone(),
                };
                // found again rather than assumed: a retry may come after the
                // cached checkout was removed.
                let version = self
                    .version(&volumes, &definition, &input.commit, cancellation, progress)?
                    .1;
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
            staged.publish().map_err(dirty_as_conflict)?;
        }
        let pod_uid = match crate::pods::session_pod(description) {
            Some(pod) => self.start_pod(&pod, &spec.handle, progress, &cancelled)?,
            None => String::new(),
        };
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
                if !pod_uid.is_empty() {
                    ready["pod_uid"] = json!(pod_uid);
                }
                ready
            },
            AppendClass::Normal,
        )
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

    /// Remove a volume no session owns or works in. A session's volume goes
    /// with the session; version volumes are caches.
    pub fn destroy_volume(&self, handle: &str) -> Result<()> {
        let volume = self.get_volume(handle)?;
        if let Some(owner) = volume.labels.get("session")
            && self.path(owner).exists()
        {
            return Err(SessionError::conflict(format!(
                "session {owner} owns this volume, which goes when that session is deleted with ev sessions delete or the viewer"
            )));
        }
        if let Some(other) = self.working_in(&volume.path)? {
            return Err(SessionError::conflict(format!(
                "close session {other}, which works in this volume, before removing it"
            )));
        }
        self.volume_store()?
            .destroy(handle)
            .map_err(dirty_as_conflict)
    }

    /// Whether the volume can be exported now.
    pub fn exportable(&self, handle: &str) -> Result<()> {
        let reader = self
            .volume_store()?
            .reader(handle)
            .map_err(dirty_as_conflict)?;
        self.check_settled(reader.volume())
    }

    pub fn export_volume(&self, handle: &str, out: impl std::io::Write) -> Result<()> {
        let volumes = self.volume_store()?;
        let reader = volumes.reader(handle).map_err(dirty_as_conflict)?;
        self.check_settled(reader.volume())?;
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
        self.volume_store()?
            .import(&spec, archive)
            .map_err(dirty_as_conflict)
    }

    /// Take a deleted session's volume out of use. Its data is removed by
    /// the caller once it holds no manager lock; a retried delete may find
    /// the volume already gone.
    pub(crate) fn retire_session_volume(&self, description: &Value) -> Result<Option<Retired>> {
        let handle = text(&description["volume"], "handle");
        if handle.is_empty() {
            return Ok(None);
        }
        match self.volume_store()?.retire(handle) {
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
        match self
            .volume_store()?
            .hold(handle)
            .map_err(dirty_as_conflict)?
        {
            Some(hold) => Ok(Some(hold)),
            None => Err(SessionError::conflict(
                "the volume is being copied or exported; retry the fork",
            )),
        }
    }
}

#[cfg(test)]
mod tests;

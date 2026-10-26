//! Journal-driven creation, independent history branches and resource retirement.
use crate::ErrorCode;
use crate::journal::AppendClass;
use crate::{
    Arc, AuthoritativeState, Duration, HashMap, Inner, Journal, Manager, MutexGuard, Ordering,
    Path, PathBuf, ResourceCleanup, Result, Session, SessionError, Settings, Value, fs, json, lock,
    new_id, now, text, valid_id, validate_id,
};
use ev_store::project::{Catalog, Provisioner, RemovalPolicy, WorkspaceIntent};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use tokio_util::sync::CancellationToken;

impl Manager {
    pub(crate) fn recover_lifecycle(&self) -> Result<()> {
        for entry in fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.strip_prefix(".fork-").is_some_and(valid_id) {
                if entry.file_type()?.is_dir() {
                    fs::remove_dir_all(entry.path())?;
                } else {
                    fs::remove_file(entry.path())?;
                }
            }
        }
        Ok(())
    }

    /// Grouping only: never changes the creation intent or execution resources.
    pub fn associate_project(
        &self,
        id: &str,
        client: &str,
        request: ev_protocol::ProjectAssociation,
    ) -> Result<ev_protocol::ProjectAssociationAck> {
        let session = self.get(id)?;
        let mut owner = lock(&session.inner);
        session.action(&owner, client)?;
        if let Some(previous) = owner.state.view.project_requests.get(&request.request_id) {
            if previous != &request {
                return Err(SessionError::conflict(
                    "project request identity belongs to different content",
                ));
            }
        } else {
            // existing owners precede catalog admission; catalog writers never lock sessions.
            let _admission = self
                .work_projects()?
                .admit_active(&request.project_id)
                .map_err(store_error)?;
            if request.expected_revision != owner.state.view.project_revision {
                return Err(SessionError::conflict(
                    "project association changed; reload before moving",
                ));
            }
            session.append(
                &mut owner,
                "project.association",
                "project_association",
                serde_json::to_value(&request)?,
                AppendClass::Normal,
            )?;
        }
        Ok(ev_protocol::ProjectAssociationAck {
            revision: request.expected_revision + 1,
            current_revision: owner.state.view.project_revision,
            current_project_id: owner
                .state
                .view
                .effective_project_id()
                .unwrap_or_default()
                .into(),
            request,
        })
    }

    pub fn create_general(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
    ) -> Result<Arc<Session>> {
        self.create_general_in_project(id, environment, settings, None)
    }

    pub fn work_projects(&self) -> Result<ev_store::work_project::Catalog> {
        Ok(ev_store::work_project::Catalog::open(
            self.state_directory()?.join("project-catalog/catalog.json"),
        ))
    }

    pub fn create_general_in_project(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
        project_id: Option<&str>,
    ) -> Result<Arc<Session>> {
        validate_id(id)?;
        let _operation = self.operation();
        if let Some(existing) = self.existing_lifecycle(id)? {
            let info = lock(&existing.inner).state.session.clone();
            if info["project_id"].as_str() != project_id {
                return Err(SessionError::invalid(
                    "session id belongs to a different project association",
                ));
            }
            if !info["general"].as_bool().unwrap_or(false) {
                return Err(SessionError::invalid(
                    "session id belongs to a different creation mode",
                ));
            }
            return Ok(existing);
        }
        if let Some(id) = project_id
            && self.work_projects()?.get(id).map_err(store_error)?.archived
        {
            return Err(SessionError::invalid(
                "archived projects cannot receive sessions",
            ));
        }
        let general = private_directory(&self.config.directory, "general")?;
        let cwd = private_directory(&general, id)?;
        let discovery =
            ev_store::instructions::discover_managed(&cwd, &self.config.config_directory)
                .map_err(store_error)?;
        let skills = ev_tools::skills::discover(
            &cwd,
            &self.config.user_home,
            &self.config.config_directory,
            true,
        );
        let mut description = json!({"id":id,"cwd":cwd,"settings":serde_json::to_value(settings)?,"general":true,"instructions":discovery.instructions,"instruction_sources":discovery.instruction_sources,"skills":skills.catalog});
        if let Some(id) = project_id {
            description["project_id"] = json!(id);
        }
        // hold the same lock used by catalog PUT through the first durable header.
        let _admission = project_id
            .map(|id| self.work_projects()?.admit_active(id).map_err(store_error))
            .transpose()?;
        self.create_raw_locked(description, environment)
    }

    pub fn fork(&self, source: &str, target: &str, seq: u64) -> Result<Arc<Session>> {
        if !valid_id(source) || !valid_id(target) || source == target || seq == 0 {
            return Err(SessionError::invalid(
                "invalid fork source, target or sequence",
            ));
        }
        let _operation = self.operation();
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        if let Some(existing) = self.existing_lifecycle(target)? {
            let header = lock(&existing.inner).state.session.clone();
            if header["fork"] != json!({"session":source,"seq":seq}) {
                return Err(SessionError::invalid(
                    "target belongs to a different request",
                ));
            }
            return Ok(existing);
        }
        let source_events = self.capture_lifecycle(source)?;
        let header = &source_events.first().ok_or_else(SessionError::not_found)?["session"];
        if source_events
            .iter()
            .any(|event| text(event, "type") == "delete")
        {
            return Err(SessionError::closed());
        }
        if !Path::new(text(header, "cwd")).is_dir() {
            return Err(SessionError::invalid(
                "fork workspace is unavailable; retain the archived history instead",
            ));
        }
        let source_state = validate_history(&source_events)?;
        crate::pods::refuse_open_fork(header, &source_state)?;
        self.verify_lifecycle_binding(&source_state.session, source_state.workspace.as_ref())?;
        // a fork writes to the source's volume; no copy of it may be running.
        let _hold = self.hold_volume(header)?;
        let mut events = fork_events(&source_events, target, seq)?;
        let branch = validate_history(
            &source_events[..usize::try_from(seq)
                .map_err(|_| SessionError::invalid("fork boundary too large"))?],
        )?;
        if let Some(id) = branch.view.effective_project_id() {
            events[0]["session"]["project_id"] = json!(id);
        }
        validate_history(&events)?;
        self.publish_branch(source, target, &events)?;
        self.load_locked(target)
    }

    pub(crate) fn existing_lifecycle(&self, id: &str) -> Result<Option<Arc<Session>>> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let loaded = { lock(&self.sessions).get(id).cloned() };
        if let Some(session) = loaded {
            if lock(&session.inner).state.delete.is_some() {
                return Err(SessionError::closed());
            }
            return Ok(Some(session));
        }
        match fs::symlink_metadata(self.path(id)) {
            Ok(_) => self.load_locked(id).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) fn capture_lifecycle(&self, id: &str) -> Result<Vec<Value>> {
        let loaded = { lock(&self.sessions).get(id).cloned() };
        if let Some(session) = loaded {
            let owner = lock(&session.inner);
            if let Some(error) = &owner.broken {
                return Err(error.clone());
            }
            let lines = owner.journal.lines().to_vec();
            drop(owner);
            return Ok(lines
                .iter()
                .map(|line| crate::journal::decode(line))
                .collect());
        }
        let path = self.path(id);
        let mut state = AuthoritativeState::default();
        let mut records = Vec::new();
        Journal::open_with(&path, |event, line| {
            state
                .apply_line(&event, line)
                .map_err(|error| SessionError::invalid(error.to_string()))?;
            records.push(event);
            Ok(())
        })
        .map_err(|error| {
            if path.exists() {
                error
            } else {
                SessionError::not_found()
            }
        })?;
        Ok(records)
    }

    fn publish_branch(&self, source: &str, target: &str, events: &[Value]) -> Result<()> {
        let stage = self.config.directory.join(format!(".fork-{}", new_id()));
        fs::create_dir(&stage)?;
        fs::set_permissions(&stage, fs::Permissions::from_mode(0o700))?;
        let _stage = RemoveStage(stage.clone());
        self.copy_branch_blobs(source, &stage, events)?;
        let log = stage.join("log");
        {
            let mut journal = Journal::create(&log)?;
            for event in events {
                journal.append(event, AppendClass::Normal)?;
            }
            journal.sync()?;
        }
        let blobs = self.config.directory.join(format!("{target}.blobs"));
        match fs::symlink_metadata(&blobs) {
            Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(&blobs)?,
            Ok(_) => {
                return Err(SessionError::invalid(
                    "orphan attachment path must be a directory, not a symlink or file",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let copied = stage.join("blobs").exists();
        if copied {
            fs::rename(stage.join("blobs"), &blobs)?;
        }
        if let Err(error) = fs::hard_link(&log, self.path(target)) {
            if copied {
                let _ = fs::remove_dir_all(&blobs);
            }
            return Err(error.into());
        }
        fs::File::open(&self.config.directory)?.sync_all()?;
        // listed even if loading it fails.
        self.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    fn copy_branch_blobs(&self, source: &str, stage: &Path, events: &[Value]) -> Result<()> {
        let source_dir = self.config.directory.join(format!("{source}.blobs"));
        let mut references = std::collections::BTreeSet::new();
        for event in events {
            for field in ["input", "message", "codemode_result"] {
                for attachment in event[field]["attachments"].as_array().into_iter().flatten() {
                    references.insert(text(attachment, "ref").to_owned());
                }
            }
        }
        let mut total = 0;
        for reference in references {
            if reference.len() != 64
                || !reference
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(SessionError::invalid("invalid attachment reference"));
            }
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(source_dir.join(&reference))
                .map_err(|error| {
                    SessionError::invalid(format!(
                        "the source lost attachment {}; fork from an earlier message: {error}",
                        &reference[..12]
                    ))
                })?;
            if !file.metadata()?.is_file() || file.metadata()?.len() > 8 << 20 {
                return Err(SessionError::invalid(
                    "attachment must be a bounded regular file",
                ));
            }
            let mut data = Vec::new();
            file.take((8 << 20) + 1).read_to_end(&mut data)?;
            if data.len() > 8 << 20 || format!("{:x}", Sha256::digest(&data)) != reference {
                return Err(SessionError::invalid("attachment hash mismatch"));
            }
            total += data.len();
            if total > 128 << 20 {
                return Err(SessionError::invalid("fork attachments exceed 128 MB"));
            }
            let directory = stage.join("blobs");
            fs::create_dir_all(&directory)?;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(directory.join(reference))?;
            output.write_all(&data)?;
            output.sync_all()?;
            fs::File::open(&directory)?.sync_all()?;
        }
        Ok(())
    }

    /// Confirm resource teardown for an existing archive, without changing its
    /// durable review, retention choice, or controller. Ordinary load recovery applies.
    pub fn confirm_archive_cleanup(&self, id: &str) -> Result<()> {
        let session = self.get(id)?;
        let _lifecycle = lock(&session.lifecycle);
        let operation = self.operation();
        if !lock(&self.sessions)
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, &session))
        {
            return Err(SessionError::not_found());
        }
        let owner = lock(&session.inner);
        if owner.unloaded
            || !owner.state.closed
            || owner
                .state
                .archive
                .as_ref()
                .is_none_or(|a| a["complete"].as_bool() != Some(true))
        {
            return Err(SessionError::conflict(
                "resource cleanup confirmation requires a completed archive",
            ));
        }
        // teardown can need manager activity; only the per-session lifecycle
        // guard stays held, so deletion cannot retire this object mid-cleanup.
        drop(operation);
        session.close_resources(owner)
    }

    pub fn archive(&self, id: &str, client: &str, keep: bool, force: bool) -> Result<()> {
        self.archive_inner(id, client, None, keep, force)
    }

    pub fn archive_reviewed(
        &self,
        id: &str,
        client: &str,
        review: Value,
        force: bool,
    ) -> Result<()> {
        self.archive_inner(id, client, Some(normalize_review(review)?), false, force)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "archive keeps dependency checks and removal intent within one operation fence"
    )]
    fn archive_inner(
        &self,
        id: &str,
        client: &str,
        review: Option<Value>,
        keep: bool,
        force: bool,
    ) -> Result<()> {
        validate_id(id)?;
        let session = self.get(id)?;
        let _lifecycle = lock(&session.lifecycle);
        let operation = self.operation();
        if !lock(&self.sessions)
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, &session))
        {
            return Err(SessionError::not_found());
        }
        session.approve_archive_review(client, review, keep)?;
        if lock(&session.inner).state.session["pod"].is_object() {
            if keep {
                return Err(SessionError::invalid(
                    "a pod session always keeps its volume; use --discard-workspace to skip copying the pod's files back",
                ));
            }
            // close first so no tool writes while the pod's workspace comes
            // back; the archive completes only after it has.
            drop(operation);
            session.close(client)?;
            self.finish_pod(&session, force)?;
            return session.close_with_archive(client, Some(false));
        }
        let owns_workspace = lock(&session.inner).state.session["workspace"].is_object();
        if keep || !owns_workspace {
            if owns_workspace {
                let (intent, recipe) = {
                    let owner = lock(&session.inner);
                    (
                        serde_json::from_value::<WorkspaceIntent>(
                            owner.state.session["workspace"].clone(),
                        )?,
                        owner
                            .state
                            .workspace
                            .as_ref()
                            .map_or("", |workspace| text(workspace, "recipe_key"))
                            .to_owned(),
                    )
                };
                if run_project(self.provisioner()?.removal_started(
                    &intent,
                    &recipe,
                    &CancellationToken::new(),
                ))? {
                    return Err(SessionError::invalid(
                        "workspace removal already started; retry archive without keep workspace to finish cleanup",
                    ));
                }
            }
            drop(operation);
            return session.close_with_archive(client, Some(keep));
        }
        session.close(client)?;
        let (description, workspace, complete) = {
            let owner = lock(&session.inner);
            (
                owner.state.session.clone(),
                owner.state.workspace.clone(),
                owner
                    .state
                    .archive
                    .as_ref()
                    .is_some_and(|archive| archive["complete"].as_bool() == Some(true)),
            )
        };
        if complete {
            return Ok(());
        }
        if description["workspace"].is_object() {
            let provisioner = self.provisioner()?;
            let intent: WorkspaceIntent = serde_json::from_value(description["workspace"].clone())?;
            let recipe = workspace
                .as_ref()
                .map_or("", |workspace| text(workspace, "recipe_key"));
            if keep {
                if run_project(provisioner.removal_started(
                    &intent,
                    recipe,
                    &CancellationToken::new(),
                ))? {
                    return Err(SessionError::invalid(
                        "workspace removal already started; retry archive without keep workspace to finish cleanup",
                    ));
                }
            } else {
                self.check_dependents(id, &description, true)?;
                {
                    let mut owner = lock(&session.inner);
                    if owner.state.archive.is_none() {
                        session.append(
                            &mut owner,
                            "archive",
                            "archive",
                            json!({"keep_workspace":false,"complete":false}),
                            AppendClass::Finalization,
                        )?;
                    }
                }
                let policy = if force {
                    RemovalPolicy::DiscardLocalWork
                } else {
                    RemovalPolicy::RequireClean
                };
                run_project(provisioner.remove(
                    &intent,
                    recipe,
                    policy,
                    &CancellationToken::new(),
                ))?;
            }
        }
        let mut owner = lock(&session.inner);
        session.append(
            &mut owner,
            "archive",
            "archive",
            json!({"keep_workspace":keep,"complete":true}),
            AppendClass::Finalization,
        )
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        if !valid_id(id) {
            return Err(SessionError::not_found());
        }
        // a deleted session never loads again with the environment it had.
        lock(&self.environments).remove(id);
        let loaded = match self.get(id) {
            Ok(session) => Some(session),
            Err(error) if error.code == ErrorCode::NotFound => return Ok(()),
            Err(error) if error.code == ErrorCode::Closed => None,
            Err(error) => return Err(error),
        };
        let lifecycle = loaded.as_ref().map(|session| lock(&session.lifecycle));
        let operation = self.operation();
        if loaded.is_some() && !self.path(id).exists() {
            return Ok(());
        }
        let loaded = loaded.clone();
        let session = if let Some(session) = loaded {
            session
        } else {
            let (journal, state) = match crate::open_journal(&self.path(id)) {
                Ok(opened) => opened,
                Err(_) if !self.path(id).exists() => return Ok(()),
                Err(error) => return Err(error),
            };
            let session = Session::new(self, journal, Vec::new());
            lock(&session.inner).state = state;
            session
        };
        let description = {
            let owner = lock(&session.inner);
            if !owner.state.closed {
                return Err(SessionError::invalid(
                    "archive the session before deleting it",
                ));
            }
            owner.state.session.clone()
        };
        if let Some(parent) = description["parent"].as_object() {
            let parent_id = parent.get("session").and_then(Value::as_str).unwrap_or("");
            match self.capture_lifecycle(parent_id) {
                Ok(events) if !validate_history(&events)?.closed => {
                    return Err(SessionError::invalid(
                        "archive the parent session before deleting its subagent",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        self.check_dependents(id, &description, false)?;
        {
            let mut owner = lock(&session.inner);
            if owner.state.delete.is_none() {
                session.append(
                    &mut owner,
                    "delete",
                    "delete",
                    json!({}),
                    AppendClass::Finalization,
                )?;
            }
            owner.stopping = true;
            owner.subscribers.clear();
        }
        if let Some(service) = &self.config.bugs {
            service.cancel_session(id)?;
        }
        session.shutdown()?;
        session.remove_bug_receipts()?;
        let retired = self.retire_session_volume(&description)?;
        let blobs = self.config.directory.join(format!("{id}.blobs"));
        if fs::symlink_metadata(&blobs).is_ok() {
            fs::remove_dir_all(&blobs)?;
        }
        let companion = self
            .config
            .directory
            .join("companions")
            .join(format!("{}.jsonl", ev_protocol::companion_id(id)));
        match fs::remove_file(&companion) {
            Ok(()) => {
                fs::File::open(companion.parent().expect("companion directory"))?.sync_all()?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        fs::remove_file(self.path(id))?;
        fs::File::open(&self.config.directory)?.sync_all()?;
        lock(&self.sessions).remove(id);
        self.generation.fetch_add(1, Ordering::Release);
        // viewers waiting for a change attach again, and find it gone.
        self.release_parked(id);
        lock(&session.inner).broken = Some(SessionError::closed());
        // removing a large volume's data must not hold up other sessions.
        drop(operation);
        drop(lifecycle);
        self.delete_pod(&description);
        if let Some(retired) = retired {
            retired.remove().map_err(store_error)?;
        }
        Ok(())
    }

    pub(crate) fn check_dependents(
        &self,
        id: &str,
        description: &Value,
        active_only: bool,
    ) -> Result<()> {
        for entry in fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(other) = name.to_str().and_then(|name| name.strip_suffix(".jsonl")) else {
                continue;
            };
            if !valid_id(other) || other == id {
                continue;
            }
            let events = self.capture_lifecycle(other)?;
            let state = validate_history(&events)?;
            if active_only && state.closed {
                continue;
            }
            let links = &state.session;
            let cwd = Path::new(text(links, "cwd"));
            let path = if description["volume"].is_object() {
                text(description, "cwd")
            } else {
                text(&description["workspace"], "path")
            };
            let dependent = text(&links["parent"], "session") == id
                || text(&links["discovery"], "owner") == id
                || (!path.is_empty() && cwd.starts_with(path));
            if dependent {
                return Err(SessionError::invalid(if active_only {
                    "archive active dependent sessions before removing their workspace"
                } else {
                    "delete dependent sessions before deleting their parent or workspace owner"
                }));
            }
        }
        Ok(())
    }

    fn verify_lifecycle_binding(
        &self,
        description: &Value,
        workspace: Option<&Value>,
    ) -> Result<()> {
        if description["volume"].is_object() {
            if workspace.is_none_or(|workspace| workspace["ready"].as_bool() != Some(true)) {
                return Err(SessionError::unavailable("the session volume is not ready"));
            }
            return self.verify_volume(description);
        }
        if description["workspace"].is_object() {
            let intent: WorkspaceIntent = serde_json::from_value(description["workspace"].clone())?;
            let workspace = workspace
                .filter(|workspace| workspace["ready"].as_bool() == Some(true))
                .ok_or_else(|| SessionError::unavailable("managed workspace is not ready"))?;
            return self
                .provisioner()?
                .verify(&intent, text(workspace, "recipe_key"))
                .map_err(store_error);
        }
        if description["discovery"].is_object() {
            let discovery = &description["discovery"];
            let owner = validate_history(&self.capture_lifecycle(text(discovery, "owner"))?)?;
            let intent: WorkspaceIntent =
                serde_json::from_value(owner.session["workspace"].clone())?;
            let root = text(discovery, "root");
            if intent.path != root
                || intent.repository != text(discovery, "repository")
                || owner
                    .workspace
                    .as_ref()
                    .is_none_or(|workspace| workspace["ready"].as_bool() != Some(true))
            {
                return Err(SessionError::invalid(
                    "managed discovery does not match its recorded owner",
                ));
            }
            self.provisioner()?
                .verify(
                    &intent,
                    owner
                        .workspace
                        .as_ref()
                        .map_or("", |workspace| text(workspace, "recipe_key")),
                )
                .map_err(store_error)?;
            let cwd = fs::canonicalize(text(description, "cwd"))?;
            let root = fs::canonicalize(root)?;
            if !cwd.starts_with(root) {
                return Err(SessionError::invalid(
                    "session directory escapes its managed workspace",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn provisioner(&self) -> Result<Provisioner> {
        Provisioner::new(self.state_directory()?.join("managed")).map_err(store_error)
    }

    pub(crate) fn state_directory(&self) -> Result<&Path> {
        self.config
            .directory
            .parent()
            .ok_or_else(|| SessionError::invalid("sessions directory has no state parent"))
    }

    pub fn create_project(&self, raw: Value, environment: Vec<String>) -> Result<Arc<Session>> {
        self.create_project_cancel(raw, environment, &CancellationToken::new())
    }

    pub fn create_project_cancel(
        &self,
        raw: Value,
        environment: Vec<String>,
        cancellation: &CancellationToken,
    ) -> Result<Arc<Session>> {
        if cancellation.is_cancelled() {
            return Err(SessionError::unavailable("project provisioning cancelled"));
        }
        let request = ProjectRequest::parse(raw)?;
        let hash = hash_json(&request)?;
        let provisioner = self.provisioner()?;
        let session = {
            let _operation = self.operation();
            if let Some(session) = self.existing_lifecycle(&request.id)? {
                if text(
                    &lock(&session.inner).state.session["workspace"],
                    "request_hash",
                ) != hash
                {
                    return Err(SessionError::invalid(
                        "session id belongs to a different request",
                    ));
                }
                session
            } else {
                // the Git-session endpoint also accepts organizational placement.
                // fence retirement through its first durable header, not provisioning.
                let _admission = request
                    .project_id
                    .as_deref()
                    .map(|id| self.work_projects()?.admit_active(id).map_err(store_error))
                    .transpose()?;
                let catalog = Catalog::open(self.config.config_directory.join("settings.json"))
                    .map_err(store_error)?;
                let definition = catalog.get(&request.alias).map_err(store_error)?;
                if definition.endpoint_hash() != request.endpoint_hash
                    || definition.identity() != request.repository
                {
                    return Err(SessionError::invalid(
                        "project target changed; refresh the catalog and confirm the target",
                    ));
                }
                let intent = provisioner
                    .intent(
                        &request.id,
                        &request.alias,
                        &definition,
                        &hash,
                        request.base.as_deref(),
                    )
                    .map_err(store_error)?;
                let settings = self.project_settings(&request.settings)?;
                let mut description = json!({"id":request.id,"cwd":intent.path,"settings":settings,"workspace":intent});
                if let Some(id) = &request.project_id {
                    description["project_id"] = json!(id);
                }
                self.create_raw_locked(description, environment)?
            }
        };
        {
            let mut owner = lock(&session.inner);
            while owner.saving {
                if cancellation.is_cancelled() {
                    return Err(SessionError::unavailable("project provisioning cancelled"));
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
        let result = self.provision_session(&session, &provisioner, cancellation);
        {
            let mut owner = lock(&session.inner);
            owner.saving = false;
            session.changed.notify_all();
        }
        result.map(|()| session)
    }

    pub(crate) fn project_settings(&self, requested: &RequestSettings) -> Result<Settings> {
        let provider = ev_provider::config::Store::new(
            self.config.config_directory.clone(),
            self.config.provider.codex_home.clone(),
            self.config.provider.environment.clone(),
        );
        let defaults = provider
            .defaults()
            .map_err(|error| SessionError::unavailable(error.to_string()))?;
        let name = if requested.provider.is_empty() {
            defaults.provider.clone()
        } else {
            requested.provider.clone()
        };
        let model = if requested.model.is_empty() {
            if requested.provider.is_empty() {
                defaults.model.clone()
            } else {
                provider
                    .connection(&name)
                    .map_err(|error| SessionError::invalid(error.to_string()))?
                    .models
                    .first()
                    .cloned()
                    .unwrap_or_default()
            }
        } else {
            requested.model.clone()
        };
        Ok(Settings {
            provider: name,
            model,
            effort: if requested.effort.is_empty() {
                defaults.effort
            } else {
                requested.effort.clone()
            },
            permissions: if requested.permissions.is_empty() {
                defaults.permissions
            } else {
                requested.permissions.clone()
            },
        })
    }

    fn provision_session(
        &self,
        session: &Session,
        provisioner: &Provisioner,
        cancellation: &CancellationToken,
    ) -> Result<()> {
        let cancellation = cancellation.child_token();
        let (intent, workspace) = {
            let owner = lock(&session.inner);
            (
                serde_json::from_value::<WorkspaceIntent>(
                    owner.state.session["workspace"].clone(),
                )?,
                owner.state.workspace.clone().unwrap_or_default(),
            )
        };
        let mut commit = text(&workspace, "commit").to_owned();
        let mut recipe = text(&workspace, "recipe_key").to_owned();
        let result = (|| -> Result<()> {
            if workspace["ready"].as_bool() == Some(true) {
                return provisioner.verify(&intent, &recipe).map_err(store_error);
            }
            if commit.is_empty() {
                commit = run_provision(
                    session,
                    &cancellation,
                    provisioner.select(&intent, &cancellation),
                )?;
                recipe = ev_store::project::recipe_key(&intent, &commit);
                let mut owner = lock(&session.inner);
                session.append(
                    &mut owner,
                    "workspace_base",
                    "workspace_base",
                    json!({"commit":commit,"recipe_key":recipe}),
                    AppendClass::Normal,
                )?;
            }
            run_provision(
                session,
                &cancellation,
                provisioner.checkout(&intent, &commit, &recipe, &cancellation),
            )?;
            let discovery = ev_store::instructions::discover_managed(
                Path::new(&intent.path),
                &self.config.config_directory,
            )
            .map_err(store_error)?;
            let skills = ev_tools::skills::discover(
                Path::new(&intent.path),
                &self.config.user_home,
                &self.config.config_directory,
                true,
            );
            let mut owner = lock(&session.inner);
            session.append(&mut owner,"workspace_ready","workspace_ready",json!({"id":intent.id,"path":intent.path,"branch":intent.branch,"commit":commit,"instructions":discovery.instructions,"instruction_sources":discovery.instruction_sources,"skills":skills.catalog}),AppendClass::Normal)
        })();
        if result.is_err() {
            let mut owner = lock(&session.inner);
            if owner
                .state
                .workspace
                .as_ref()
                .is_none_or(|workspace| workspace["ready"].as_bool() != Some(true))
                && owner.broken.is_none()
            {
                session.append(&mut owner,"workspace_error","workspace_error",json!({"phase":if commit.is_empty(){"selecting"}else{"materializing"},"message":"Project provisioning failed; check repository access and retry the same request"}),AppendClass::Finalization)?;
            }
        }
        result
    }
}

impl Session {
    pub(crate) fn close_with_archive(&self, client: &str, keep: Option<bool>) -> Result<()> {
        let owner = lock(&self.inner);
        let mut owner = self.settle_close(owner, client)?;
        if let Some(keep) = keep {
            match owner.state.archive.as_ref() {
                Some(archive) if archive["complete"].as_bool() == Some(true) => {
                    if archive["keep_workspace"].as_bool().unwrap_or(false) != keep {
                        return Err(SessionError::invalid(
                            "archive cleanup already completed with a different workspace choice",
                        ));
                    }
                }
                _ => self.append(
                    &mut owner,
                    "archive",
                    "archive",
                    json!({"keep_workspace":keep,"complete":true}),
                    AppendClass::Finalization,
                )?,
            }
        }
        owner.subscribers.clear();
        self.summary_changed();
        self.close_resources(owner)
    }

    fn settle_close<'a>(
        &'a self,
        mut owner: MutexGuard<'a, Inner>,
        client: &str,
    ) -> Result<MutexGuard<'a, Inner>> {
        if owner.state.closed {
            return Ok(owner);
        }
        if owner.closing {
            if client.is_empty() {
                return Err(SessionError::invalid("a client identity is required"));
            }
            if !owner.controller.is_empty() && owner.controller != client {
                return Err(SessionError::new(
                    ErrorCode::NotController,
                    "another client controls this session",
                ));
            }
        } else {
            self.action(&owner, client)?;
        }
        owner.closing = true;
        owner.stopping = true;
        self.observer_cancel.set();
        if let Some(cancel) = &owner.cancel {
            cancel.store(true, Ordering::Release);
        }
        if let Some(cancel) = &owner.side_cancel {
            cancel.store(true, Ordering::Release);
        }
        self.changed.notify_all();
        self.wake_tools();
        while owner.cancel.is_some()
            || owner.side_cancel.is_some()
            || owner.saving
            || owner.forwarding
        {
            owner = self
                .changed
                .wait(owner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
        }
        self.discard_pending(&mut owner, "the session closed")?;
        if !owner.state.closed {
            self.append(
                &mut owner,
                "close",
                "",
                Value::Null,
                AppendClass::Finalization,
            )?;
        }
        Ok(owner)
    }

    pub(crate) fn close_resources(&self, mut owner: MutexGuard<'_, Inner>) -> Result<()> {
        while owner.resource_cleanup == ResourceCleanup::Running {
            owner = self
                .changed
                .wait(owner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if owner.resource_cleanup == ResourceCleanup::Complete {
            return Ok(());
        }
        owner.resource_cleanup = ResourceCleanup::Running;
        drop(owner);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(tools) = self.tools.get() {
                tools.close();
            }
        }));
        let mut owner = lock(&self.inner);
        owner.resource_cleanup = if result.is_ok() {
            ResourceCleanup::Complete
        } else {
            ResourceCleanup::Pending
        };
        self.changed.notify_all();
        result.map_err(|_| {
            SessionError::unavailable("session resource cleanup failed; retry closing")
        })
    }

    fn approve_archive_review(
        &self,
        client: &str,
        review: Option<Value>,
        keep: bool,
    ) -> Result<()> {
        let mut owner = lock(&self.inner);
        if !owner.controller.is_empty() && owner.controller != client {
            return Err(SessionError::new(
                ErrorCode::NotController,
                "another client controls this session",
            ));
        }
        if client.is_empty() {
            return Err(SessionError::invalid("a client identity is required"));
        }
        if let Some(error) = &owner.broken {
            return Err(error.clone());
        }
        if keep && owner.state.review.is_some() {
            return Err(SessionError::invalid(
                "reviewed archives cannot keep the workspace",
            ));
        }
        if let Some(archive) = &owner.state.archive
            && archive["complete"].as_bool() == Some(true)
            && archive["keep_workspace"].as_bool().unwrap_or(false) != keep
        {
            return Err(SessionError::invalid(
                "archive cleanup already completed with a different workspace choice",
            ));
        }
        if let Some(mut review) = review {
            if let Some(previous) = &owner.state.review {
                if review_content(previous) != review_content(&review) {
                    return Err(SessionError::invalid(
                        "archive review is immutable; retry with the approved record",
                    ));
                }
            } else {
                review["client"] = json!(client);
                review["time"] = json!(now());
                self.append(
                    &mut owner,
                    "archive.review",
                    "review",
                    review,
                    AppendClass::Finalization,
                )?;
            }
        }
        Ok(())
    }

    pub fn verify_workspace(&self) -> Result<()> {
        let (description, workspace) = {
            let owner = lock(&self.inner);
            (
                json!({"workspace":owner.state.session["workspace"],"volume":owner.state.session["volume"],"discovery":owner.state.session["discovery"],"cwd":owner.state.session["cwd"]}),
                owner.state.workspace.clone(),
            )
        };
        if !description["workspace"].is_object()
            && !description["volume"].is_object()
            && !description["discovery"].is_object()
        {
            return Ok(());
        }
        self.manager()?
            .verify_lifecycle_binding(&description, workspace.as_ref())
    }
}

#[derive(Serialize, serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct RequestSettings {
    #[serde(skip_serializing_if = "String::is_empty")]
    provider: String,
    model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    effort: String,
    permissions: String,
}
#[derive(Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ProjectRequest {
    id: String,
    alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    endpoint_hash: String,
    repository: String,
    /// The organizational project the session belongs to; none leaves it
    /// ungrouped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project_id: Option<String>,
    #[serde(default)]
    settings: RequestSettings,
}
impl ProjectRequest {
    fn parse(raw: Value) -> Result<Self> {
        let request: Self = serde_json::from_value(raw)?;
        validate_id(&request.id)?;
        Ok(request)
    }
}

pub(crate) fn hash_json(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

pub(crate) fn validate_history(events: &[Value]) -> Result<AuthoritativeState> {
    let mut state = AuthoritativeState::default();
    for event in events {
        state
            .apply(event)
            .map_err(|error| SessionError::invalid(error.to_string()))?;
    }
    Ok(state)
}
fn fork_events(source: &[Value], target: &str, seq: u64) -> Result<Vec<Value>> {
    let boundary =
        usize::try_from(seq).map_err(|_| SessionError::invalid("fork boundary too large"))?;
    if boundary == 0
        || boundary > source.len()
        || source[boundary - 1]["seq"].as_u64() != Some(seq)
        || text(&source[boundary - 1], "type") != "message"
    {
        return Err(SessionError::invalid(
            "pick a recorded message of this session to fork from",
        ));
    }
    let original = validate_history(&source[..boundary])?;
    let source_id = text(&original.session, "id").to_owned();
    let mut events = Vec::new();
    let mut removed = std::collections::HashSet::new();
    let mut references = HashMap::new();
    for raw in &source[..boundary] {
        let mut event = raw.clone();
        let kind = text(&event, "type");
        if matches!(
            kind,
            "project.association"
                | "bug.report"
                | "observation"
                | "companion.exchange"
                | "companion.boundary"
                | "planning"
                | "goal"
                | "voice"
                | "delegation"
                | "mail"
                | "mail.sent"
                | "workspace_base"
                | "workspace_ready"
                | "workspace_error"
                | "pod.restart"
                | "close"
                | "delete"
        ) {
            continue;
        }
        if kind == "approval" && !text(&event["approval"], "delegation").is_empty() {
            removed.insert(text(&event["approval"], "id").to_owned());
            continue;
        }
        if kind == "decision" && removed.contains(text(&event["decision"], "approval")) {
            continue;
        }
        if kind == "session" {
            rewrite_fork_header(&mut event, &original, &source_id, target, seq)?;
        }
        references.insert(raw["seq"].as_u64().unwrap_or(0), events.len() as u64 + 1);
        if text(&event, "type") == "diagram.repair" {
            for field in ["message_seq", "replacement_seq"] {
                if let Some(old) = event["diagram_repair"][field].as_u64() {
                    event["diagram_repair"][field] =
                        json!(references.get(&old).copied().unwrap_or(0));
                }
            }
        }
        if let Some(fact) = event
            .get_mut("memory")
            .and_then(|memory| memory.get_mut("fact"))
        {
            adopt_fact(fact, &source_id, target);
        }
        if let Some(facts) = event
            .get_mut("message")
            .and_then(|message| message.get_mut("facts"))
            .and_then(|facts| facts.get_mut("memory"))
            .and_then(|memory| memory.get_mut("facts"))
            .and_then(Value::as_array_mut)
        {
            for fact in facts {
                adopt_fact(fact, &source_id, target);
            }
        }
        event["seq"] = json!(events.len() + 1);
        events.push(event);
    }
    finish_fork(&mut events, &source[boundary - 1]["time"])?;
    Ok(events)
}
fn finish_fork(events: &mut Vec<Value>, time: &Value) -> Result<()> {
    let mut state = validate_history(events)?;
    if let Some((call, parent)) = state.open_nested_call() {
        branch_event(
            events,
            &mut state,
            time,
            "codemode.result",
            "codemode_result",
            json!({"parent":parent,"call":call.id,"text":"Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.","failed":true,"interrupted":true}),
        )?;
    }
    for call in state.open_calls() {
        branch_event(
            events,
            &mut state,
            time,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":call.id,"text":"Historical call interrupted at fork; its outcome is unknown. Source side effects are not owned by this session.","failed":true}),
        )?;
    }
    if let Some(turn) = state.turn.clone() {
        branch_event(
            events,
            &mut state,
            time,
            "turn.end",
            "turn_end",
            json!({"id":turn,"status":"interrupted"}),
        )?;
    }
    for input in state.queue().to_vec() {
        branch_event(
            events,
            &mut state,
            time,
            "discard",
            "discard",
            json!({"input":input.id,"reason":"discarded at fork"}),
        )?;
    }
    Ok(())
}

fn rewrite_fork_header(
    event: &mut Value,
    original: &AuthoritativeState,
    source_id: &str,
    target: &str,
    seq: u64,
) -> Result<()> {
    let header = &mut event["session"];
    let object = header
        .as_object_mut()
        .ok_or_else(|| SessionError::invalid("fork source has no header"))?;
    object.insert("id".into(), json!(target));
    object.insert(
        "cache_key".into(),
        json!(if text(&original.session, "cache_key").is_empty() {
            source_id
        } else {
            text(&original.session, "cache_key")
        }),
    );
    object.insert("fork".into(), json!({"session":source_id,"seq":seq}));
    for field in ["instructions", "instruction_sources", "skills"] {
        if let Some(value) = original.session.get(field) {
            object.insert(field.into(), value.clone());
        }
    }
    if original.session["workspace"].is_object() {
        object.insert("discovery".into(),json!({"owner":source_id,"root":original.session["workspace"]["path"],"repository":original.session["workspace"]["repository"]}));
    }
    // a fork shares the source's directory, as with any other fork; the
    // volume stays owned by the source.
    for field in ["parent", "routine", "workspace", "volume", "pod"] {
        object.remove(field);
    }
    Ok(())
}

fn adopt_fact(fact: &mut Value, source: &str, target: &str) {
    if text(fact, "level") == "session" && text(fact, "scope") == source {
        fact["scope"] = json!(target);
    }
}
fn branch_event(
    events: &mut Vec<Value>,
    state: &mut AuthoritativeState,
    time: &Value,
    kind: &str,
    key: &str,
    payload: Value,
) -> Result<()> {
    let mut event = json!({"seq":events.len()+1,"time":time,"type":kind});
    event[key] = payload;
    state
        .apply(&event)
        .map_err(|error| SessionError::invalid(error.to_string()))?;
    events.push(event);
    Ok(())
}
fn private_directory(parent: &Path, name: &str) -> Result<PathBuf> {
    use rustix::fs::{Mode, OFlags, mkdirat, open, openat};
    let root = open(
        parent,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|error| SessionError::invalid(error.to_string()))?;
    match mkdirat(&root, name, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
        Err(error) => return Err(SessionError::invalid(error.to_string())),
    }
    let fd = openat(
        &root,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|_| {
        SessionError::invalid(
            "general session directory must be a private directory, not a symlink",
        )
    })?;
    let metadata = fs::File::from(fd).metadata()?;
    if metadata.permissions().mode() & 0o777 != 0o700 {
        return Err(SessionError::invalid(
            "general session directory must be private (mode 0700)",
        ));
    }
    let path = parent.join(name);
    let actual = fs::symlink_metadata(&path)?;
    if !actual.is_dir() || actual.dev() != metadata.dev() || actual.ino() != metadata.ino() {
        return Err(SessionError::invalid(
            "general session directory changed during allocation; retry",
        ));
    }
    fs::File::open(parent)?.sync_all()?;
    Ok(path)
}
#[derive(serde::Deserialize)]
struct ArchiveContent {
    summary: String,
    #[serde(default)]
    draft: String,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    learning: bool,
}
fn normalize_review(review: Value) -> Result<Value> {
    let review: ArchiveContent = serde_json::from_value(review)?;
    if review.summary.len() > 16 << 10 {
        return Err(SessionError::invalid(
            "archive summary must not exceed 16 KiB",
        ));
    }
    if review.draft.len() > 16 << 10 {
        return Err(SessionError::invalid(
            "archive draft must not exceed 16 KiB",
        ));
    }
    if review.labels.len() > 12 {
        return Err(SessionError::invalid("archive permits at most 12 labels"));
    }
    let mut labels = Vec::new();
    for label in review.labels {
        let label = label.trim().to_lowercase();
        if label.is_empty() || label.chars().count() > 40 {
            return Err(SessionError::invalid(
                "archive labels must contain 1 to 40 runes",
            ));
        }
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    Ok(
        json!({"summary":review.summary,"draft":review.draft,"labels":labels,"learning":review.learning}),
    )
}

fn review_content(review: &Value) -> Value {
    json!({"summary":text(review,"summary"),"draft":text(review,"draft"),"labels":review["labels"],"learning":review["learning"].as_bool().unwrap_or(false)})
}
pub(crate) fn store_error(error: ev_store::Error) -> SessionError {
    match error {
        ev_store::Error::NotFound(message) => SessionError::new(ErrorCode::NotFound, message),
        ev_store::Error::Conflict(message) | ev_store::Error::Dirty(message) => {
            SessionError::conflict(message)
        }
        ev_store::Error::Invalid(message) => SessionError::invalid(message),
        ev_store::Error::Json(error) => SessionError::invalid(error.to_string()),
        ev_store::Error::Io(error) => error.into(),
        ev_store::Error::Cancelled => SessionError::unavailable("operation cancelled"),
    }
}

pub(crate) fn run_project<T>(
    future: impl std::future::Future<Output = ev_store::Result<T>>,
) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(600), future)
            .await
            .map_err(|_| SessionError::unavailable("managed workspace operation timed out"))?
            .map_err(store_error)
    })
}
pub(crate) fn run_provision<T>(
    session: &Session,
    cancellation: &CancellationToken,
    future: impl std::future::Future<Output = ev_store::Result<T>>,
) -> Result<T> {
    run_project(async {
        tokio::pin!(future);
        tokio::select! {
            result=&mut future=>result,
            ()=async {
                loop {
                    if cancellation.is_cancelled() || lock(&session.inner).stopping {break;}
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }=>{
                // let the Git owner reap its process group before releasing the
                // session's provisioning reservation.
                cancellation.cancel();
                future.await
            },
        }
    })
}

struct RemoveStage(PathBuf);
impl Drop for RemoveStage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AtomicBool, BTreeMap, Config, Parent};

    struct Fixture {
        root: PathBuf,
        manager: Manager,
    }
    impl Fixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("ev-lifecycle-{}", new_id()));
            fs::create_dir(&root).unwrap();
            let mut config = Config::new(root.join("sessions"));
            config.user_home = root.join("user");
            config.config_directory = root.join("config");
            config.provider = Arc::new(ev_provider::Factory {
                home: config.config_directory.clone(),
                codex_home: root.join("codex"),
                version: "test".into(),
                environment: BTreeMap::new(),
            });
            fs::create_dir_all(&config.config_directory).unwrap();
            Self {
                root,
                manager: Manager::open(config).unwrap(),
            }
        }
        fn session(&self) -> Arc<Session> {
            self.manager
                .create(
                    &new_id(),
                    self.root.to_str().unwrap(),
                    Vec::new(),
                    settings(),
                    None,
                )
                .unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.manager.shutdown();
            let _ = fs::remove_dir_all(&self.root);
        }
    }
    fn settings() -> Settings {
        Settings {
            provider: "codex".into(),
            model: "test-model".into(),
            permissions: "ask".into(),
            ..Settings::default()
        }
    }
    fn record(session: &Session, kind: &str, key: &str, payload: Value) {
        let mut owner = lock(&session.inner);
        session
            .append(&mut owner, kind, key, payload, AppendClass::Normal)
            .unwrap();
    }
    fn transcript(session: &Session) -> u64 {
        let id = new_id();
        record(
            session,
            "input",
            "input",
            json!({"id":id,"text":"question","mode":"queue"}),
        );
        record(
            session,
            "turn.start",
            "turn_start",
            json!({"id":"historical-turn"}),
        );
        record(
            session,
            "message",
            "message",
            json!({"role":"user","text":"question","input":id}),
        );
        record(
            session,
            "message",
            "message",
            json!({"role":"assistant","text":"answer","tool_calls":[{"id":"unsettled","name":"shell","arguments":{"action":"run","command":"side effect"}}]}),
        );
        lock(&session.inner).state.last_seq
    }

    #[test]
    fn fork_is_idle_immutable_and_idempotent_after_source_disappears() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let boundary = transcript(&source);
        let original = source.events();
        let id = text(&source.info(), "id").to_owned();
        let target = new_id();
        let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(text(&fork.info(), "status"), "idle");
        assert!(
            fork.events()
                .iter()
                .any(
                    |event| text(&event["message"], "tool_call_id") == "unsettled"
                        && event["message"]["failed"] == true
                )
        );
        assert_eq!(source.events(), original);
        assert_eq!(
            fork.events()[0]["session"]["fork"],
            json!({"session":id,"seq":boundary})
        );
        assert!(fixture.manager.fork(&id, &target, boundary - 1).is_err());
        fs::remove_file(fixture.manager.path(&id)).unwrap();
        assert!(Arc::ptr_eq(
            &fork,
            &fixture.manager.fork(&id, &target, boundary).unwrap()
        ));
    }

    #[test]
    fn project_move_refuses_missing_archived_workflow_and_child_targets() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let source_id = text(&source.info(), "id").to_owned();
        let project = ev_protocol::WorkProject {
            archived: false,
            id: new_id(),
            name: "Work".into(),
            description: None,
        };
        let catalog = fixture.manager.work_projects().unwrap();
        let change = || ev_protocol::ProjectAssociation {
            request_id: new_id(),
            expected_revision: 0,
            project_id: project.id.clone(),
        };
        assert!(
            fixture
                .manager
                .associate_project(&source_id, "c", change())
                .is_err()
        );
        catalog.put(project.clone(), None).unwrap();
        let archived = ev_protocol::WorkProject {
            archived: true,
            ..project.clone()
        };
        catalog.put(archived.clone(), Some(&project)).unwrap();
        assert!(
            fixture
                .manager
                .associate_project(&source_id, "c", change())
                .is_err()
        );
        assert!(
            fixture
                .manager
                .create_general_in_project(&new_id(), Vec::new(), settings(), Some(&project.id))
                .is_err()
        );
        catalog.put(project.clone(), Some(&archived)).unwrap();
        for role in ["parent", "routine"] {
            let mut description = json!({"id":new_id(),"cwd":fixture.root,"settings":settings()});
            description[role] = if role == "parent" {
                json!({"session":source_id,"machine":"mac","call":"c"})
            } else {
                json!({"id":"workflow"})
            };
            let session = fixture.manager.create_raw(description, Vec::new()).unwrap();
            assert!(
                fixture
                    .manager
                    .associate_project(text(&session.info(), "id"), "c", change())
                    .is_err()
            );
            assert_eq!(session.events().len(), 1);
        }
        assert_eq!(source.events().len(), 1);
    }

    #[test]
    fn concurrent_project_moves_compare_only_association_revision() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let source_id = text(&source.info(), "id").to_owned();
        let catalog = fixture.manager.work_projects().unwrap();
        let projects = ["one", "two"].map(|name| ev_protocol::WorkProject {
            archived: false,
            id: new_id(),
            name: name.into(),
            description: None,
        });
        for project in &projects {
            catalog.put(project.clone(), None).unwrap();
        }
        let barrier = std::sync::Barrier::new(3);
        let results = std::thread::scope(|scope| {
            let workers = projects
                .iter()
                .map(|project| {
                    let barrier = &barrier;
                    let manager = &fixture.manager;
                    let id = &source_id;
                    scope.spawn(move || {
                        barrier.wait();
                        manager.associate_project(
                            id,
                            "c",
                            ev_protocol::ProjectAssociation {
                                request_id: new_id(),
                                expected_revision: 0,
                                project_id: project.id.clone(),
                            },
                        )
                    })
                })
                .collect::<Vec<_>>();
            barrier.wait();
            workers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|r| r.as_ref().is_err_and(|e| e.code == ErrorCode::Conflict))
                .count(),
            1
        );
        assert_eq!(source.info()["project_revision"], 1);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one lifecycle verifies retries, fork boundaries, and restart without losing creation intent"
    )]
    fn project_move_is_durable_retryable_and_does_not_rewrite_creation() {
        let fixture = Fixture::new();
        let catalog = fixture.manager.work_projects().unwrap();
        let a = ev_protocol::WorkProject {
            archived: false,
            id: new_id(),
            name: "a".into(),
            description: None,
        };
        let b = ev_protocol::WorkProject {
            archived: false,
            id: new_id(),
            name: "b".into(),
            description: None,
        };
        catalog.put(a.clone(), None).unwrap();
        catalog.put(b.clone(), None).unwrap();
        let id = new_id();
        let session = fixture
            .manager
            .create_general_in_project(&id, Vec::new(), settings(), Some(&a.id))
            .unwrap();
        let original = session.events()[0].clone();
        let boundary = transcript(&session);
        let request = ev_protocol::ProjectAssociation {
            request_id: new_id(),
            expected_revision: 0,
            project_id: b.id.clone(),
        };
        let ack = fixture
            .manager
            .associate_project(&id, "c", request.clone())
            .unwrap();
        assert_eq!(ack.current_revision, 1);
        assert_eq!(session.info()["project_id"], b.id);
        let fork_before_move = fixture.manager.fork(&id, &new_id(), boundary).unwrap();
        assert_eq!(
            fork_before_move.info()["project_id"],
            a.id,
            "fork uses its chosen point, not latest membership"
        );
        assert_eq!(session.events()[0], original);
        assert_eq!(session.info()["cwd"], original["session"]["cwd"]);
        record(
            &session,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"unsettled","text":"synthetic result"}),
        );
        record(
            &session,
            "message",
            "message",
            json!({"role":"assistant","text":"after the move"}),
        );
        let moved_boundary = lock(&session.inner).state.last_seq;
        let fork_after_move = fixture
            .manager
            .fork(&id, &new_id(), moved_boundary)
            .unwrap();
        assert_eq!(fork_after_move.info()["project_id"], b.id);
        assert_eq!(
            session.info()["project_revision"],
            1,
            "unrelated streaming is not an association conflict"
        );
        // retry creation continues comparing immutable intent, not current grouping.
        fixture
            .manager
            .create_general_in_project(&id, Vec::new(), settings(), Some(&a.id))
            .unwrap();
        let second = ev_protocol::ProjectAssociation {
            request_id: new_id(),
            expected_revision: 1,
            project_id: a.id.clone(),
        };
        fixture.manager.associate_project(&id, "c", second).unwrap();
        let delayed = fixture
            .manager
            .associate_project(&id, "c", request.clone())
            .unwrap();
        assert_eq!(delayed.revision, 1);
        assert_eq!(delayed.current_revision, 2);
        assert_eq!(delayed.current_project_id, a.id);
        let mut reused = request.clone();
        reused.project_id = a.id.clone();
        assert!(fixture.manager.associate_project(&id, "c", reused).is_err());
        let mut stale = request.clone();
        stale.request_id = new_id();
        assert!(fixture.manager.associate_project(&id, "c", stale).is_err());
        let fork = fixture.manager.fork(&id, &new_id(), boundary).unwrap();
        assert_eq!(fork.info()["project_id"], a.id);
        let replay = validate_history(&session.events()).unwrap();
        assert_eq!(replay.view.project_revision, 2);
        assert_eq!(replay.view.effective_project_id(), Some(a.id.as_str()));
        assert_eq!(
            fixture
                .manager
                .list()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .unwrap()["project_revision"],
            2
        );
        session.claim("another").unwrap();
        assert!(
            fixture
                .manager
                .associate_project(
                    &id,
                    "c",
                    ev_protocol::ProjectAssociation {
                        request_id: new_id(),
                        expected_revision: 2,
                        project_id: b.id
                    }
                )
                .is_err()
        );
        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        fixture.manager.shutdown().unwrap();
        let reopened = Manager::open(config).unwrap();
        let listed = reopened.list().unwrap();
        assert_eq!(
            listed.iter().find(|s| s["id"] == id).unwrap()["project_id"],
            a.id
        );
        assert_eq!(
            listed.iter().find(|s| s["id"] == id).unwrap()["project_revision"],
            2
        );
        assert!(
            lock(&reopened.sessions).is_empty(),
            "listing must not load sessions"
        );
        let loaded = reopened.get(&id).unwrap();
        assert_eq!(loaded.info()["project_id"], a.id);
        assert_eq!(loaded.events()[0], original);
        let retry = reopened.associate_project(&id, "c", request).unwrap();
        assert_eq!(retry.revision, 1);
        assert_eq!(retry.current_revision, 2);
        assert_eq!(retry.current_project_id, a.id);
        reopened.shutdown().unwrap();
    }

    #[test]
    fn organizational_project_is_durable_and_inherited_with_retry_identity() {
        let fixture = Fixture::new();
        let project = ev_protocol::WorkProject {
            archived: false,
            id: new_id(),
            name: "work".into(),
            description: None,
        };
        let catalog = fixture.manager.work_projects().unwrap();
        catalog.put(project.clone(), None).unwrap();
        let id = new_id();
        let session = fixture
            .manager
            .create_general_in_project(&id, Vec::new(), settings(), Some(&project.id))
            .unwrap();
        assert_eq!(session.events()[0]["session"]["project_id"], project.id);
        let typed: ev_protocol::Session =
            serde_json::from_value(session.events()[0]["session"].clone()).unwrap();
        assert_eq!(typed.project_id.as_deref(), Some(project.id.as_str()));
        assert_eq!(fixture.manager.list().unwrap()[0]["project_id"], project.id);
        let boundary = transcript(&session);
        let fork = fixture.manager.fork(&id, &new_id(), boundary).unwrap();
        assert_eq!(fork.info()["project_id"], project.id);
        assert!(
            fixture
                .manager
                .create_general(&id, Vec::new(), settings())
                .is_err()
        );
        assert!(
            fixture
                .manager
                .create_general_in_project(&new_id(), Vec::new(), settings(), Some(&new_id()))
                .is_err()
        );
        catalog.remove(&project).unwrap();
        // an accepted identity survives deletion of its catalog entry.
        assert!(Arc::ptr_eq(
            &session,
            &fixture
                .manager
                .create_general_in_project(&id, Vec::new(), settings(), Some(&project.id))
                .unwrap()
        ));
        let path = fixture.manager.path(&id);
        let events = Journal::snapshot(&path).unwrap();
        assert_eq!(
            validate_history(&events).unwrap().session["project_id"],
            project.id
        );
    }

    #[test]
    fn ordinary_fork_inherits_executable_context_and_archives_independently() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let boundary = transcript(&source);
        let original = source.events();
        let source_id = text(&source.info(), "id").to_owned();
        let target = new_id();
        let fork = fixture.manager.fork(&source_id, &target, boundary).unwrap();
        let header = &fork.events()[0]["session"];
        let inherited = &original[0]["session"];
        for key in [
            "cwd",
            "settings",
            "instructions",
            "instruction_sources",
            "skills",
            "discovery",
        ] {
            assert_eq!(header[key], inherited[key], "{key}");
        }
        assert_eq!(header["fork"], json!({"session":source_id,"seq":boundary}));
        assert!(
            fork.events()
                .iter()
                .any(|event| event["message"]["text"] == "question")
        );
        assert!(
            fork.events()
                .iter()
                .any(|event| event["message"]["text"] == "answer")
        );
        fork.claim("owner").unwrap();
        fixture
            .manager
            .archive(&target, "owner", true, false)
            .unwrap();
        assert_eq!(fork.info()["status"], "closed");
        assert_eq!(
            source.events(),
            original,
            "archiving a fork cannot change its source"
        );
        assert!(
            fixture.root.is_dir(),
            "the shared directory stays available"
        );
    }

    #[test]
    fn invalid_blob_never_publishes_a_fork() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let id = text(&source.info(), "id").to_owned();
        let reference = "a".repeat(64);
        let input = new_id();
        record(
            &source,
            "input",
            "input",
            json!({"id":input,"mode":"queue","text":"image"}),
        );
        record(&source, "turn.start", "turn_start", json!({"id":"turn"}));
        record(
            &source,
            "message",
            "message",
            json!({"role":"user","input":input,"text":"image","attachments":[{"ref":reference,"mime":"image/png","size":4,"width":1,"height":1}]}),
        );
        let target = new_id();
        let boundary = lock(&source.inner).state.last_seq;
        assert!(fixture.manager.fork(&id, &target, boundary).is_err());
        assert!(!fixture.manager.path(&target).exists());
        assert!(
            !fixture
                .manager
                .config
                .directory
                .join(format!("{target}.blobs"))
                .exists()
        );
    }

    #[test]
    fn general_directory_is_private_and_does_not_inherit_state_ancestor_instructions() {
        let fixture = Fixture::new();
        fs::write(
            fixture.manager.config.directory.join("AGENTS.md"),
            "do not inherit state instructions",
        )
        .unwrap();
        fs::write(
            fixture.manager.config.config_directory.join("AGENTS.md"),
            "global instruction",
        )
        .unwrap();
        let id = new_id();
        let session = fixture
            .manager
            .create_general(&id, Vec::new(), settings())
            .unwrap();
        assert_eq!(session.info()["general"], true);
        assert_eq!(
            fs::metadata(session.cwd()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let owner = lock(&session.inner);
        let instructions = text(&owner.state.session, "instructions");
        assert!(instructions.contains("global instruction"));
        assert!(!instructions.contains("state instructions"));
        drop(owner);
        assert!(Arc::ptr_eq(
            &session,
            &fixture
                .manager
                .create_general(&id, Vec::new(), settings())
                .unwrap()
        ));
        let other = fixture.session();
        assert!(
            fixture
                .manager
                .create_general(text(&other.info(), "id"), Vec::new(), settings())
                .is_err()
        );
    }

    #[test]
    fn general_allocation_rejects_symlinks_without_changing_the_target() {
        let fixture = Fixture::new();
        let target = fixture.root.join("outside");
        fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, fixture.manager.config.directory.join("general"))
            .unwrap();
        assert!(
            fixture
                .manager
                .create_general(&new_id(), Vec::new(), settings())
                .is_err()
        );
        assert!(fs::read_dir(target).unwrap().next().is_none());
    }

    #[test]
    fn reviewed_archive_allows_blank_summary() {
        let fixture = Fixture::new();
        for summary in ["", " \n\t"] {
            let session = fixture.session();
            let id = text(&session.info(), "id").to_owned();
            session.claim("owner").unwrap();
            fixture
                .manager
                .archive_reviewed(&id, "owner", json!({"summary": summary}), false)
                .unwrap();
            assert_eq!(session.info()["archive"]["complete"], true);
            assert_eq!(session.info()["review"]["summary"], summary);
            let mut replay = ev_protocol::AuthoritativeState::default();
            for event in session.events() {
                replay.apply(&event).unwrap();
            }
            assert_eq!(replay.review.unwrap()["summary"], summary);
        }
        assert!(normalize_review(json!({"summary": "x".repeat(16385)})).is_err());
    }

    #[test]
    fn reviewed_archive_normalizes_once_and_keeps_immutable_content() {
        let fixture = Fixture::new();
        let session = fixture.session();
        let id = text(&session.info(), "id").to_owned();
        session.claim("owner").unwrap();
        let review =
            json!({"summary":"finished","labels":[" Rust ","rust","Journal"],"learning":true});
        fixture
            .manager
            .archive_reviewed(&id, "owner", review.clone(), false)
            .unwrap();
        let events = session.events();
        let approval = events
            .iter()
            .position(|event| text(event, "type") == "archive.review")
            .unwrap();
        let close = events
            .iter()
            .position(|event| text(event, "type") == "close")
            .unwrap();
        assert!(approval < close);
        assert_eq!(
            events[approval]["review"]["labels"],
            json!(["rust", "journal"])
        );
        fixture
            .manager
            .archive_reviewed(&id, "owner", review, false)
            .unwrap();
        assert!(
            fixture
                .manager
                .archive_reviewed(&id, "owner", json!({"summary":"changed"}), false)
                .is_err()
        );
        assert!(fixture.manager.archive(&id, "owner", true, false).is_err());
        fixture.manager.delete(&id).unwrap();
        assert!(!fixture.manager.path(&id).exists());
        fixture.manager.delete(&id).unwrap();
    }

    #[test]
    fn deletion_requires_closed_parent_and_removes_journal_last() {
        let fixture = Fixture::new();
        let parent = fixture.session();
        let parent_id = text(&parent.info(), "id").to_owned();
        let child = fixture
            .manager
            .create(
                &new_id(),
                fixture.root.to_str().unwrap(),
                Vec::new(),
                settings(),
                Some(Parent {
                    session: parent_id.clone(),
                    call: "subagent-call".into(),
                    ..Parent::default()
                }),
            )
            .unwrap();
        let child_id = text(&child.info(), "id").to_owned();
        child.close("owner").unwrap();
        assert!(fixture.manager.delete(&child_id).is_err());
        parent.close("owner").unwrap();
        assert!(fixture.manager.delete(&parent_id).is_err());
        fixture.manager.delete(&child_id).unwrap();
        fixture.manager.delete(&parent_id).unwrap();
    }

    #[test]
    fn startup_cleans_only_owned_fork_stages() {
        let fixture = Fixture::new();
        fixture.session();
        let stale = fixture
            .manager
            .config
            .directory
            .join(format!(".fork-{}", new_id()));
        fs::create_dir(&stale).unwrap();
        fs::write(stale.join("copied-blob"), b"orphan").unwrap();
        let unrelated = fixture.manager.config.directory.join(".fork-unrelated");
        fs::create_dir(&unrelated).unwrap();
        let recovered = Manager::open((*fixture.manager.config).clone()).unwrap();
        assert!(!stale.exists());
        assert!(unrelated.exists());
        assert_eq!(
            lock(&recovered.sessions).len(),
            0,
            "ordinary sessions must stay lazy"
        );
        recovered.shutdown().unwrap();
    }

    struct BlockingClose {
        closed: AtomicBool,
        entered: std::sync::Barrier,
        release: std::sync::Barrier,
    }
    impl ev_tools::ToolExtension for BlockingClose {
        fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
            Vec::new()
        }
        fn effect(
            &self,
            _: &ev_protocol::model::ToolCall,
        ) -> Option<ev_tools::Result<Option<String>>> {
            None
        }
        fn execute(
            &self,
            _: &ev_protocol::model::ToolCall,
            _: &AtomicBool,
        ) -> Option<ev_tools::ToolResult> {
            None
        }
        fn close(&self) {
            if self.closed.swap(true, Ordering::AcqRel) {
                return;
            }
            self.entered.wait();
            self.release.wait();
        }
    }

    #[test]
    fn retained_archive_waits_for_cleanup_without_blocking_an_unrelated_fork() {
        let fixture = Fixture::new();
        let archived = fixture.session();
        let source = fixture.session();
        let boundary = transcript(&source);
        let blocker = Arc::new(BlockingClose {
            closed: AtomicBool::new(false),
            entered: std::sync::Barrier::new(2),
            release: std::sync::Barrier::new(2),
        });
        let tools = ev_tools::ToolSet::new(fixture.root.clone(), BTreeMap::new())
            .with_extension(blocker.clone());
        assert!(archived.tools.set(Arc::new(tools)).is_ok());
        let manager = fixture.manager.clone();
        let id = text(&archived.info(), "id").to_owned();
        let archive_task = std::thread::spawn(move || manager.archive(&id, "owner", true, false));
        blocker.entered.wait();
        let closing = archived.clone();
        let (closed_tx, closed_rx) = std::sync::mpsc::channel();
        let closer = std::thread::spawn(move || closed_tx.send(closing.close("owner")).unwrap());
        assert!(closed_rx.recv_timeout(Duration::from_millis(50)).is_err());
        let manager = fixture.manager.clone();
        let source_id = text(&source.info(), "id").to_owned();
        let (fork_tx, fork_rx) = std::sync::mpsc::channel();
        let forker = std::thread::spawn(move || {
            fork_tx
                .send(manager.fork(&source_id, &new_id(), boundary))
                .unwrap();
        });
        let fork = fork_rx.recv_timeout(Duration::from_secs(2));
        blocker.release.wait();
        archive_task.join().unwrap().unwrap();
        closed_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        closer.join().unwrap();
        forker.join().unwrap();
        fork.expect("retained archive must release the manager operation fence")
            .unwrap();
        assert_eq!(
            lock(&archived.inner).state.archive.as_ref().unwrap()["keep_workspace"],
            true
        );
    }

    #[test]
    fn cleanup_confirmation_waits_without_changing_archive_decisions() {
        let fixture = Fixture::new();
        let archived = fixture.session();
        let id = text(&archived.info(), "id").to_owned();
        fixture.manager.archive(&id, "owner", true, false).unwrap();
        let original = archived.events();
        lock(&archived.inner).resource_cleanup = ResourceCleanup::Pending;
        let blocker = Arc::new(BlockingClose {
            closed: AtomicBool::new(false),
            entered: std::sync::Barrier::new(2),
            release: std::sync::Barrier::new(2),
        });
        let tools = ev_tools::ToolSet::new(fixture.root.clone(), BTreeMap::new())
            .with_extension(blocker.clone());
        assert!(archived.tools.set(Arc::new(tools)).is_ok());
        let manager = fixture.manager.clone();
        let cleanup_id = id.clone();
        let cleanup = std::thread::spawn(move || manager.confirm_archive_cleanup(&cleanup_id));
        blocker.entered.wait();
        let manager = fixture.manager.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let second =
            std::thread::spawn(move || tx.send(manager.confirm_archive_cleanup(&id)).unwrap());
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        // teardown must release the global fence even while a confirmation waits.
        let manager = fixture.manager.clone();
        let (other_tx, other_rx) = std::sync::mpsc::channel();
        let unrelated = std::thread::spawn(move || {
            other_tx
                .send(manager.create(&new_id(), "/tmp", Vec::new(), settings(), None))
                .unwrap();
        });
        let other = other_rx.recv_timeout(Duration::from_secs(2));
        blocker.release.wait();
        cleanup.join().unwrap().unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        second.join().unwrap();
        unrelated.join().unwrap();
        other
            .expect("cleanup confirmation must release the global operation fence")
            .unwrap();
        assert_eq!(archived.events(), original);
        assert_eq!(archived.info()["archive"]["keep_workspace"], true);
    }

    fn git(directory: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(directory)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
            .stdin(std::process::Stdio::null())
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn project_request(fixture: &Fixture) -> Value {
        let repository = fixture.root.join("source.git");
        git(
            &fixture.root,
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                repository.to_str().unwrap(),
            ],
        );
        let tree = git(&repository, &["hash-object", "-t", "tree", "--stdin"]);
        let commit = git(&repository, &["commit-tree", &tree, "-m", "fixture"]);
        git(&repository, &["update-ref", "refs/heads/main", &commit]);
        let definition = ev_store::project::Definition {
            repository: repository.to_string_lossy().into_owned(),
            base_branch: "main".into(),
        };
        fs::write(
            fixture
                .manager
                .config
                .config_directory
                .join("settings.json"),
            serde_json::to_vec(&json!({"projects":{"fixture":definition}})).unwrap(),
        )
        .unwrap();
        fs::set_permissions(
            fixture
                .manager
                .config
                .config_directory
                .join("settings.json"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        json!({"id":new_id(),"alias":"fixture","endpoint_hash":definition.endpoint_hash(),"repository":definition.identity(),"settings":{"provider":"codex","model":"test-model","permissions":"ask"}})
    }

    #[test]
    fn project_retry_uses_recorded_target_and_force_cleanup_is_explicit() {
        let fixture = Fixture::new();
        let request = project_request(&fixture);
        let session = fixture
            .manager
            .create_project(request.clone(), Vec::new())
            .unwrap();
        let id = text(&session.info(), "id").to_owned();
        let cwd = PathBuf::from(session.cwd());
        assert!(cwd.join(".git").is_dir());
        assert_eq!(session.info()["provisioning"]["ready"], true);
        fs::write(
            fixture
                .manager
                .config
                .config_directory
                .join("settings.json"),
            b"{\"projects\":{}}",
        )
        .unwrap();
        assert!(Arc::ptr_eq(
            &session,
            &fixture
                .manager
                .create_project(request.clone(), Vec::new())
                .unwrap()
        ));
        let mut different = request;
        different["base"] = json!("main");
        assert!(
            fixture
                .manager
                .create_project(different, Vec::new())
                .is_err()
        );
        fs::write(cwd.join("untracked"), "retain unless explicitly forced").unwrap();
        assert!(fixture.manager.archive(&id, "owner", false, false).is_err());
        assert!(cwd.exists());
        assert_eq!(session.info()["archive"]["complete"], false);
        fixture.manager.archive(&id, "owner", false, true).unwrap();
        assert!(!cwd.exists());
        assert_eq!(session.info()["archive"]["complete"], true);
    }

    #[test]
    fn project_session_records_its_organizational_project() {
        let fixture = Fixture::new();
        let mut request = project_request(&fixture);
        request["project_id"] = json!(new_id());
        assert!(
            fixture
                .manager
                .create_project(request.clone(), Vec::new())
                .is_err(),
            "an unknown project is refused"
        );
        let project = ev_protocol::WorkProject {
            archived: false,
            id: new_id(),
            name: "work".into(),
            description: None,
        };
        fixture
            .manager
            .work_projects()
            .unwrap()
            .put(project.clone(), None)
            .unwrap();
        request["id"] = json!(new_id());
        request["project_id"] = json!(project.id);
        let catalog = fixture.manager.work_projects().unwrap();
        let retired = ev_protocol::WorkProject {
            archived: true,
            ..project.clone()
        };
        catalog.put(retired.clone(), Some(&project)).unwrap();
        assert!(
            fixture
                .manager
                .create_project(request.clone(), Vec::new())
                .is_err(),
            "a retired project cannot receive a new Git session"
        );
        assert!(
            !fixture
                .manager
                .config
                .directory
                .join(request["id"].as_str().unwrap())
                .exists()
        );
        catalog.put(project.clone(), Some(&retired)).unwrap();
        let session = fixture
            .manager
            .create_project(request.clone(), Vec::new())
            .unwrap();
        assert_eq!(session.events()[0]["session"]["project_id"], project.id);
        assert_eq!(fixture.manager.list().unwrap()[0]["project_id"], project.id);
        let mut other = request;
        other["project_id"] = json!(new_id());
        assert!(
            fixture.manager.create_project(other, Vec::new()).is_err(),
            "a retry names the same project"
        );
    }

    #[test]
    fn reviewed_project_cleanup_failure_survives_reload_and_retries_approval_once() {
        let fixture = Fixture::new();
        let request = project_request(&fixture);
        let session = fixture.manager.create_project(request, Vec::new()).unwrap();
        let id = text(&session.info(), "id").to_owned();
        let cwd = PathBuf::from(session.cwd());
        let review = json!({"summary":"finished","labels":[" Rust "],"learning":true});
        fs::write(cwd.join("untracked"), "keep this work").unwrap();
        let error = fixture
            .manager
            .archive_reviewed(&id, "owner", review.clone(), false)
            .unwrap_err();
        assert!(error.message.contains("uncommitted files"), "{error}");
        assert!(cwd.join("untracked").exists());
        assert!(lock(&session.inner).state.closed);
        assert_eq!(session.info()["archive"]["complete"], false);
        let approval = session
            .events()
            .into_iter()
            .find(|event| text(event, "type") == "archive.review")
            .unwrap();
        fixture.manager.shutdown().unwrap();
        drop(session);

        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        let recovered = Manager::open(config).unwrap();
        let session = recovered.get(&id).unwrap();
        assert_eq!(session.info()["archive"]["complete"], false);
        assert!(
            recovered
                .archive_reviewed(&id, "owner", json!({"summary":"changed"}), true)
                .is_err()
        );
        assert!(cwd.exists());
        fs::remove_file(cwd.join("untracked")).unwrap();
        recovered
            .archive_reviewed(&id, "owner", review.clone(), false)
            .unwrap();
        assert!(!cwd.exists());
        assert_eq!(session.info()["archive"]["complete"], true);
        recovered
            .archive_reviewed(&id, "owner", review, false)
            .unwrap();
        let approvals: Vec<_> = session
            .events()
            .into_iter()
            .filter(|event| text(event, "type") == "archive.review")
            .collect();
        assert_eq!(approvals, vec![approval]);
        recovered.shutdown().unwrap();
    }

    #[test]
    fn project_cancellation_before_admission_has_no_durable_or_git_effect() {
        let fixture = Fixture::new();
        let request = project_request(&fixture);
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert!(
            fixture
                .manager
                .create_project_cancel(request.clone(), Vec::new(), &cancellation)
                .is_err()
        );
        assert!(!fixture.manager.path(text(&request, "id")).exists());
        assert!(!fixture.root.join("managed").exists());
    }

    #[test]
    fn failed_project_retains_intent_and_retries_the_same_base_selection() {
        let fixture = Fixture::new();
        let mut request = project_request(&fixture);
        request["base"] = json!("missing-branch");
        assert!(
            fixture
                .manager
                .create_project(request.clone(), Vec::new())
                .is_err()
        );
        let session = fixture.manager.get(text(&request, "id")).unwrap();
        assert!(session.info()["workspace"].is_object());
        assert_eq!(session.info()["provisioning"]["ready"], false);
        assert_eq!(
            session.info()["provisioning"]["error"]["phase"],
            "selecting"
        );
        let source = fixture.root.join("source.git");
        let commit = git(&source, &["rev-parse", "refs/heads/main"]);
        git(
            &source,
            &["update-ref", "refs/heads/missing-branch", &commit],
        );
        let resumed = fixture.manager.create_project(request, Vec::new()).unwrap();
        assert!(Arc::ptr_eq(&session, &resumed));
        assert_eq!(resumed.info()["provisioning"]["ready"], true);
    }
}

//! Journal-driven creation, independent history branches and resource retirement.
use crate::ErrorCode;
use crate::error::dirty_as_conflict;
use crate::journal::AppendClass;
use crate::{
    Arc, AuthoritativeState, Duration, HashMap, Inner, Journal, Manager, MutexGuard, Ordering,
    Path, PathBuf, ResourceCleanup, Result, Session, SessionError, Settings, Value,
    check_controller, fs, json, lock, new_id, now, text, valid_id, validate_id,
};
use ev_protocol::ArchiveRequest;
use ev_store::project::{Provisioner, RemovalPolicy, WorkspaceIntent};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{
    DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _,
};
use tokio_util::sync::CancellationToken;

/// The identity fields used to match an ordinary session creation retry.
pub(crate) enum CreateIdentity<'a> {
    General {
        project_id: Option<&'a str>,
    },
    Directory {
        cwd: &'a str,
        parent: Option<ev_protocol::Parent>,
        project_id: Option<&'a str>,
    },
}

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

    /// Moves session `id` to a work project, answering the recorded result
    /// and the log's length read under the deciding session's lock. Grouping
    /// only: it never changes the creation intent or execution resources.
    pub fn associate_project(
        &self,
        id: &str,
        client: &str,
        request: ev_protocol::ProjectAssociation,
    ) -> Result<(ev_protocol::ProjectAssociationAck, u64)> {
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
            if owner.state.view.explicit_labels().is_some() {
                return Err(SessionError::conflict(
                    "session has explicit labels; edit labels instead",
                ));
            }
            // existing owners precede catalog admission; catalog writers never lock sessions.
            let _admission = self
                .work_projects()?
                .admit_active(&request.project_id)
                .map_err(dirty_as_conflict)?;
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
        let ack = ev_protocol::ProjectAssociationAck {
            revision: request.expected_revision + 1,
            current_revision: owner.state.view.project_revision,
            current_project_id: owner
                .state
                .view
                .effective_project_id()
                .unwrap_or_default()
                .into(),
            request,
        };
        Ok((ack, owner.state.last_seq))
    }

    pub fn work_projects(&self) -> Result<ev_store::work_project::Catalog> {
        Ok(ev_store::work_project::Catalog::open(
            self.state_directory()?.join("project-catalog/catalog.json"),
        ))
    }

    /// Match an already committed request after its provider became unavailable.
    pub fn existing_create(
        &self,
        request: &ev_protocol::CreateSession,
        cwd: &str,
    ) -> Result<Option<Arc<Session>>> {
        let session = match self.get(&request.id) {
            Ok(session) => session,
            Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let project_id = request.project_id.as_deref();
        let identity = if request.general {
            CreateIdentity::General { project_id }
        } else {
            CreateIdentity::Directory {
                cwd,
                parent: request.parent.clone(),
                project_id,
            }
        };
        self.check_create_identity(&session, &identity, request.labels.as_deref())?;
        {
            let owner = lock(&session.inner);
            let header = owner.journal.records(0).next().unwrap_or_default();
            let original = &header["session"]["settings"];
            for (field, requested) in [
                ("provider", &request.provider),
                ("model", &request.model),
                ("effort", &request.effort),
            ] {
                // old journals may lack a field; an explicit value then cannot
                // establish that this is the original request.
                if !requested.is_empty() && original[field].as_str() != Some(requested.as_str()) {
                    return Err(SessionError::conflict(
                        "session id belongs to different creation settings",
                    ));
                }
            }
        }
        Ok(Some(session))
    }

    pub(crate) fn check_create_identity(
        &self,
        session: &Session,
        identity: &CreateIdentity<'_>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<()> {
        let machine = match identity {
            CreateIdentity::Directory {
                parent: Some(_), ..
            } => crate::peers::machine_name(&self.config),
            _ => String::new(),
        };
        let owner = lock(&session.inner);
        if owner.state.delete.is_some() {
            return Err(SessionError::closed());
        }
        let header = &owner.state.session;
        let recorded = if header["labels_inherited"] == true {
            None
        } else {
            owner.state.view.session.labels.as_deref()
        };
        if recorded != labels {
            return Err(SessionError::conflict(
                "session id belongs to different creation labels",
            ));
        }
        match identity {
            CreateIdentity::General { project_id } => {
                if header["project_id"].as_str() != *project_id {
                    return Err(SessionError::conflict(
                        "session id belongs to a different project association",
                    ));
                }
                if !header["general"].as_bool().unwrap_or(false) || header["fork"].is_object() {
                    return Err(SessionError::conflict(
                        "session id belongs to a different creation mode",
                    ));
                }
            }
            CreateIdentity::Directory {
                cwd,
                parent,
                project_id,
            } => {
                let same_parent = match (parent, &owner.state.view.session.parent) {
                    (None, None) => true,
                    (Some(request), Some(recorded)) => {
                        let local =
                            |name: &str| name.is_empty() || name.eq_ignore_ascii_case(&machine);
                        request.session == recorded.session
                            && request.call == recorded.call
                            && (request.machine.eq_ignore_ascii_case(&recorded.machine)
                                || (local(&request.machine) && local(&recorded.machine)))
                    }
                    _ => false,
                };
                let project_matches = if project_id.is_some() {
                    header["project_id"].as_str() == *project_id
                } else {
                    parent.is_some() || !header["project_id"].is_string()
                };
                if text(header, "cwd") != *cwd
                    || !same_parent
                    || !project_matches
                    || header["general"].as_bool().unwrap_or(false)
                    || header["workspace"].is_object()
                    || header["volume"].is_object()
                    || header["fork"].is_object()
                {
                    return Err(SessionError::conflict(
                        "session id belongs to a different creation request",
                    ));
                }
            }
        }
        Ok(())
    }

    /// Associate an unmanaged directory at creation without allocating or copying it.
    pub fn create_in_project(
        &self,
        id: &str,
        cwd: &str,
        environment: Vec<String>,
        settings: &Settings,
        project_id: &str,
    ) -> Result<Arc<Session>> {
        validate_id(id)?;
        let identity = CreateIdentity::Directory {
            cwd,
            parent: None,
            project_id: Some(project_id),
        };
        let same = |session: Arc<Session>| {
            self.check_create_identity(&session, &identity, None)?;
            Ok(session)
        };
        let existing = {
            let _operation = self.operation();
            self.existing_lifecycle(id)?
        };
        if let Some(existing) = existing {
            return same(existing);
        }
        // refuse an archived project before discovery; the create checks
        // again under the catalog lease, after discovery.
        if self
            .work_projects()?
            .get(project_id)
            .map_err(dirty_as_conflict)?
            .archived
        {
            return Err(SessionError::invalid(
                "archived projects cannot receive sessions",
            ));
        }
        // discovery reads the directory and runs git outside the operation
        // lock, which every other create and load waits for.
        same(self.create_raw_admitted(
            json!({"id":id,"cwd":cwd,"settings":settings,"project_id":project_id}),
            environment,
            Some(project_id),
        )?)
    }

    pub fn create_general_in_project(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
        project_id: Option<&str>,
    ) -> Result<Arc<Session>> {
        self.create_general_described(id, environment, settings, project_id, None, None)
    }

    pub fn create_general_with_labels(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
        labels: &[ev_protocol::session_labels::Label],
    ) -> Result<Arc<Session>> {
        self.create_general_described(id, environment, settings, None, None, Some(labels))
    }

    /// `assistant` is what the header of an assistant's chapter says of it.
    pub(crate) fn create_general_described(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
        project_id: Option<&str>,
        assistant: Option<Value>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Arc<Session>> {
        validate_id(id)?;
        let mut description =
            json!({"id":id,"settings":serde_json::to_value(settings)?,"general":true});
        if let Some(project_id) = project_id {
            description["project_id"] = json!(project_id);
        }
        if let Some(labels) = labels {
            description["labels"] = json!(labels);
        }
        // its chapters share one folder: what it keeps there goes on.
        let folder = if let Some(assistant) = assistant {
            description["assistant"] = assistant;
            "assistant"
        } else {
            id
        };
        let session =
            self.create_with_admission(id, description, environment, project_id, |description| {
                if let Some(project_id) = project_id
                    && self
                        .work_projects()?
                        .get(project_id)
                        .map_err(dirty_as_conflict)?
                        .archived
                {
                    return Err(SessionError::invalid(
                        "archived projects cannot receive sessions",
                    ));
                }
                let general = private_directory(&self.config.directory, "general")?;
                description["cwd"] = json!(private_directory(&general, folder)?);
                self.discover_general(description)?;
                self.check_new(description)?;
                Ok(())
            })?;
        self.check_create_identity(&session, &CreateIdentity::General { project_id }, labels)?;
        Ok(session)
    }

    /// The instructions and skills of a session in its own directory.
    pub(crate) fn discover_general(&self, description: &mut Value) -> Result<()> {
        let cwd = PathBuf::from(text(description, "cwd"));
        let discovery =
            ev_store::instructions::discover_managed(&cwd, &self.config.config_directory)
                .map_err(dirty_as_conflict)?;
        let skills = ev_tools::skills::discover(
            &cwd,
            &self.config.user_home,
            &self.config.config_directory,
            true,
        );
        description["instructions"] = json!(discovery.instructions);
        description["instruction_sources"] = json!(discovery.instruction_sources);
        description["skills"] = json!(skills.catalog);
        Ok(())
    }

    pub fn fork(&self, source: &str, target: &str, seq: u64) -> Result<Arc<Session>> {
        self.fork_checked(source, target, seq, None)
    }

    /// Require the source incarnation if supplied, including on a target retry.
    pub fn fork_checked(
        &self,
        source: &str,
        target: &str,
        seq: u64,
        expected: Option<&str>,
    ) -> Result<Arc<Session>> {
        self.fork_with_labels(source, target, seq, expected, None)
    }

    pub fn fork_with_labels(
        &self,
        source: &str,
        target: &str,
        seq: u64,
        expected: Option<&str>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Arc<Session>> {
        if expected.is_some_and(|value| value.trim().is_empty()) {
            return Err(SessionError::invalid(
                "expected incarnation must be nonempty",
            ));
        }
        if !valid_id(source) || !valid_id(target) || source == target || seq == 0 {
            return Err(SessionError::invalid(
                "invalid fork source, target or sequence",
            ));
        }
        {
            let _operation = self.operation();
            if let Some(existing) = self.existing_fork(source, target, seq, expected, labels)? {
                return Ok(existing);
            }
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_FORK_STAGING.take() {
            hook();
        }
        // Admit one fresh fork before decoding history. Keep the slot through
        // publication and stage cleanup, and never wait for it under the fence.
        let _staging = lock(&self.fork_staging);
        let mut operation = self.operation();
        if let Some(existing) = self.existing_fork(source, target, seq, expected, labels)? {
            return Ok(existing);
        }
        #[cfg(test)]
        FORK_CAPTURES.set(FORK_CAPTURES.get() + 1);
        let source_events = self.capture_lifecycle(source)?;
        let header = &source_events.first().ok_or_else(SessionError::not_found)?["session"];
        let incarnation = header["incarnation"].as_str();
        crate::input::check_expected_incarnation(
            incarnation,
            expected,
            "session_incarnation_mismatch",
        )?;
        let mut source_state = validate_history(&source_events)?;
        self.verify_fork_source(header, &source_state)?;
        let (mut events, original) = fork_events(&source_events, target, seq)?;
        let references = branch_blob_references(&events);

        // Without an incarnation, the in-fence path retains the existing
        // legacy journal semantics. Only identity-fenced sources can stage.
        let staged = if let Some(incarnation) = incarnation.filter(|value| !value.is_empty())
            && !references.is_empty()
        {
            // Check for an existing volume reader before starting the copy.
            drop(self.hold_volume(header)?);
            drop(operation);
            let staged = self.stage_branch_blobs(source, &references);
            operation = self.operation();
            // A durable matching target wins even if the private copy failed.
            if let Some(existing) =
                self.existing_fork(source, target, seq, Some(incarnation), labels)?
            {
                return Ok(existing);
            }
            source_state =
                self.revalidate_fork_source(source, seq, &source_events, source_state)?;
            Some(staged?)
        } else {
            None
        };
        // Keep the source volume stable through publication, under the fence.
        let volume_hold = self.hold_volume(header)?;
        let stage = match staged {
            Some(stage) => stage,
            None if references.is_empty() => self.branch_stage()?,
            None => self.stage_branch_blobs(source, &references)?,
        };
        self.organize_fork(&mut events[0]["session"], &original, labels);
        let origin = fork_origin(&source_state, source, seq);
        let mut branch = validate_history(&events)?;
        let time = json!(now());
        branch_event(
            &mut events,
            &mut branch,
            &time,
            "meta",
            "meta",
            json!({"title":origin.fork_title,"client":"ev"}),
        )?;
        branch_event(
            &mut events,
            &mut branch,
            &time,
            ev_protocol::TYPE_FORK_ORIGIN,
            "fork_origin",
            json!(origin),
        )?;
        self.publish_branch(&stage.0, target, &events)?;
        drop(stage);
        // publishing removed its stage from the sessions directory.
        self.directory_changed();
        let fork = self.load_locked(target)?;
        self.record_fork_created(source, target, &fork, true)?;
        drop(volume_hold);
        drop(operation);
        Ok(fork)
    }

    /// Give a fork's header the labels asked for, or those of the source at
    /// the selected message, and the project older clients read.
    fn organize_fork(
        &self,
        header: &mut Value,
        original: &AuthoritativeState,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) {
        if let Some(labels) = labels {
            header["labels"] = json!(labels);
            header["fork_labels_override"] = json!(labels);
        }
        let source_project = original.view.effective_project_id();
        let project = source_project
            .map(str::to_owned)
            .or_else(|| self.fork_ancestor_project(original));
        // The ancestor fallback serves older project clients only. It must
        // not turn a source with no labels into a fork with a legacy label.
        if labels.is_none()
            && original.view.explicit_labels().is_none()
            && project.as_deref() != source_project
        {
            header["labels"] = json!(original.view.effective_labels());
        }
        if let Some(id) = project {
            header["project_id"] = json!(id);
        } else if let Some(header) = header.as_object_mut() {
            header.remove("project_id");
        }
    }

    fn existing_fork(
        &self,
        source: &str,
        target: &str,
        seq: u64,
        expected: Option<&str>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Option<Arc<Session>>> {
        let Some(existing) = self.existing_lifecycle(target)? else {
            return Ok(None);
        };
        {
            let owner = lock(&existing.inner);
            let header = &owner.state.session;
            if header["fork"] != json!({"session":source,"seq":seq})
                || header.get("fork_labels_override") != labels.map(|labels| json!(labels)).as_ref()
            {
                return Err(SessionError::conflict(
                    "target belongs to a different request",
                ));
            }
            crate::input::check_expected_incarnation(
                header["fork_source_incarnation"].as_str(),
                expected,
                "session_incarnation_mismatch",
            )?;
        }
        self.record_fork_created(source, target, &existing, false)?;
        Ok(Some(existing))
    }

    fn revalidate_fork_source(
        &self,
        source: &str,
        seq: u64,
        snapshot: &[Value],
        mut state: AuthoritativeState,
    ) -> Result<AuthoritativeState> {
        let current = self.capture_lifecycle(source)?;
        let changed = || SessionError::conflict("fork source changed during attachment staging");
        // Exact prefix equality covers the incarnation and all inputs to
        // branch construction, including its attachment references.
        let boundary =
            usize::try_from(seq).map_err(|_| SessionError::invalid("fork boundary too large"))?;
        if !current.starts_with(&snapshot[..boundary]) {
            return Err(changed());
        }
        if current.starts_with(snapshot) {
            for event in &current[snapshot.len()..] {
                state.apply(event)?;
            }
        } else {
            // A repaired tail may differ beyond the immutable fork boundary.
            state = validate_history(&current)?;
        }
        self.verify_fork_source(&snapshot[0]["session"], &state)?;
        Ok(state)
    }

    fn verify_fork_source(&self, header: &Value, state: &AuthoritativeState) -> Result<()> {
        if state.delete.is_some() {
            return Err(SessionError::closed());
        }
        if !Path::new(text(header, "cwd")).is_dir() {
            return Err(SessionError::invalid(
                "fork workspace is unavailable; retain the archived history instead",
            ));
        }
        crate::pods::refuse_open_fork(header, state)?;
        self.verify_lifecycle_binding(&state.session, state.workspace.as_ref())?;
        Ok(())
    }

    // Preserve the old project field for forks of previously unassigned
    // children. This fallback is not a label authority.
    fn fork_ancestor_project(&self, original: &AuthoritativeState) -> Option<String> {
        let source = &original.session;
        let mut parent = source
            .get("parent")?
            .as_object()
            .map(|_| source["parent"].clone())?;
        let mut seen = std::collections::HashSet::from([text(source, "id").to_owned()]);
        loop {
            let id = text(&parent, "session");
            if !text(&parent, "machine").is_empty() || !valid_id(id) || !seen.insert(id.to_owned())
            {
                return None;
            }
            let ancestor = self.listed(id).ok()?;
            if !text(&ancestor, "damaged").is_empty() {
                return None;
            }
            if ancestor["parent"].is_object() {
                parent = ancestor["parent"].clone();
            } else {
                return ancestor["project_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned);
            }
        }
    }

    fn record_fork_created(
        &self,
        source: &str,
        target: &str,
        fork: &Session,
        fresh: bool,
    ) -> Result<()> {
        let fork_owner = lock(&fork.inner);
        let origin = fork_owner
            .state
            .view
            .fork_origin
            .clone()
            .ok_or_else(|| SessionError::conflict("fork target has no recorded origin"))?;
        let incarnation = text(&fork_owner.state.session, "fork_source_incarnation").to_owned();
        drop(fork_owner);
        let session = match self.existing_lifecycle(source) {
            Ok(session) => session,
            Err(error)
                if error.code == ErrorCode::Closed && !self.stopped.load(Ordering::Acquire) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let Some(session) = session else {
            return Ok(());
        };
        let receipt = ev_protocol::ForkCreated {
            session: target.into(),
            seq: origin.seq,
            title: origin.fork_title,
        };
        let mut owner = lock(&session.inner);
        if (incarnation.is_empty() && !fresh)
            || (!incarnation.is_empty() && text(&owner.state.session, "incarnation") != incarnation)
        {
            return Ok(());
        }
        if owner.broken.is_some() {
            session.repair_storage(&mut owner)?;
        }
        if let Some(previous) = owner.state.view.fork_created.get(target) {
            return if previous == &receipt {
                Ok(())
            } else {
                Err(SessionError::conflict(
                    "fork receipt belongs to a different request",
                ))
            };
        }
        session.append(
            &mut owner,
            ev_protocol::TYPE_FORK_CREATED,
            "fork_created",
            json!(receipt),
            AppendClass::Normal,
        )
    }

    pub(crate) fn existing_lifecycle(&self, id: &str) -> Result<Option<Arc<Session>>> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let loaded = { self.loaded(id) };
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

    fn capture_loaded_lifecycle(&self, id: &str) -> Option<Result<Vec<Value>>> {
        let session = self.loaded(id)?;
        let owner = lock(&session.inner);
        if let Some(error) = &owner.broken {
            return Some(Err(error.clone()));
        }
        let lines = owner.journal.lines().to_vec();
        drop(owner);
        Some(Ok(lines
            .iter()
            .map(|line| crate::journal::decode(line))
            .collect()))
    }

    fn fold_unloaded_lifecycle(
        &self,
        id: &str,
        each: impl FnMut(&str, bytes::Bytes) -> Result<()>,
    ) -> Result<()> {
        let path = self.path(id);
        // without the writer lock: a capture must not turn away a load or
        // another reader. The next load repairs a crashed writer's tail.
        Journal::fold(&path, each).map_err(|error| {
            if path.exists() {
                error
            } else {
                SessionError::not_found()
            }
        })
    }

    pub(crate) fn capture_lifecycle(&self, id: &str) -> Result<Vec<Value>> {
        if let Some(records) = self.capture_loaded_lifecycle(id) {
            return records;
        }
        let mut records = Vec::new();
        self.fold_unloaded_lifecycle(id, |text, _| {
            records.push(serde_json::from_str(text)?);
            Ok(())
        })?;
        Ok(records)
    }

    fn branch_stage(&self) -> Result<RemoveStage> {
        let directory = self.config.directory.join(format!(".fork-{}", new_id()));
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let stage = RemoveStage(directory);
        fs::set_permissions(&stage.0, fs::Permissions::from_mode(0o700))?;
        Ok(stage)
    }

    fn stage_branch_blobs(&self, source: &str, references: &BTreeSet<&str>) -> Result<RemoveStage> {
        let staged = self.branch_stage().and_then(|stage| {
            self.copy_branch_blobs(source, &stage.0, references)?;
            Ok(stage)
        });
        #[cfg(test)]
        if let Some(hook) = AFTER_BRANCH_BLOB_COPY.take() {
            hook();
        }
        staged
    }

    fn publish_branch(&self, stage: &Path, target: &str, events: &[Value]) -> Result<()> {
        let log = stage.join("log");
        // one write and one sync, as the branch publishes all at once.
        let lines = events
            .iter()
            .map(crate::journal::encode)
            .collect::<Result<Vec<_>>>()?;
        Journal::create(&log)?.append_lines(lines, AppendClass::Normal)?;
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
        let change = self.journal_change();
        if let Err(error) = fs::hard_link(&log, self.path(target)) {
            if copied {
                let _ = fs::remove_dir_all(&blobs);
            }
            return Err(error.into());
        }
        fs::File::open(&self.config.directory)?.sync_all()?;
        change.note(target, true);
        // listed even if loading it fails.
        self.generation.fetch_add(1, Ordering::Release);
        Ok(())
    }

    fn copy_branch_blobs(
        &self,
        source: &str,
        stage: &Path,
        references: &BTreeSet<&str>,
    ) -> Result<()> {
        #[cfg(test)]
        if let Some(hook) = BEFORE_BRANCH_BLOB_COPY.take() {
            hook();
        }
        let source_dir = self.config.directory.join(format!("{source}.blobs"));
        let directory = stage.join("blobs");
        let mut total = 0;
        for (index, &reference) in references.iter().enumerate() {
            if !ev_protocol::is_lower_hex(reference, 64) {
                return Err(SessionError::invalid("invalid attachment reference"));
            }
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(source_dir.join(reference))
                .map_err(|error| {
                    SessionError::invalid(format!(
                        "the source lost attachment {}; fork from an earlier message: {error}",
                        &reference[..12]
                    ))
                })?;
            if !file.metadata()?.is_file() || file.metadata()?.len() > crate::MAX_BLOB as u64 {
                return Err(SessionError::invalid(
                    "attachment must be a bounded regular file",
                ));
            }
            let mut data = Vec::new();
            file.take((crate::MAX_BLOB + 1) as u64)
                .read_to_end(&mut data)?;
            if data.len() > crate::MAX_BLOB || format!("{:x}", Sha256::digest(&data)) != reference {
                return Err(SessionError::invalid("attachment hash mismatch"));
            }
            total += data.len();
            if total > 128 << 20 {
                return Err(SessionError::invalid("fork attachments exceed 128 MB"));
            }
            if index == 0 {
                fs::create_dir_all(&directory)?;
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
            }
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(directory.join(reference))?;
            output.write_all(&data)?;
            output.sync_all()?;
        }
        // The stage is private and nothing is published until every file
        // and the complete directory have been synced.
        sync_branch_blob_directory(&directory)
    }

    /// Confirm resource teardown for an existing archive, without changing its
    /// durable review, retention choice, or controller. Ordinary load recovery applies.
    pub fn confirm_archive_cleanup(&self, id: &str) -> Result<()> {
        self.confirm_archive_cleanup_loaded(&self.get(id)?)
    }

    /// Confirm cleanup for the same incarnation whose external owners drained.
    pub fn confirm_archive_cleanup_loaded(&self, session: &Arc<Session>) -> Result<()> {
        let id = session.id();
        let _lifecycle = lock(&session.lifecycle);
        let operation = self.operation();
        if !lock(&self.sessions)
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err(SessionError::not_found());
        }
        let owner = lock(&session.inner);
        crate::refuse_disabled_reclaim(&owner.state)?;
        if owner.unloaded || !owner.state.closed || !owner.state.archive_complete() {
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
        self.archive_with(
            id,
            client,
            ArchiveRequest {
                keep_workspace: keep,
                force,
                ..ArchiveRequest::default()
            },
        )
    }

    pub fn archive_reviewed(
        &self,
        id: &str,
        client: &str,
        review: Value,
        force: bool,
    ) -> Result<()> {
        self.archive_with(
            id,
            client,
            ArchiveRequest {
                review: Some(review),
                force,
                ..ArchiveRequest::default()
            },
        )
    }

    pub fn archive_with(&self, id: &str, client: &str, archive: ArchiveRequest) -> Result<()> {
        self.archive_loaded(&self.get(id)?, client, archive, |_| {})
    }

    /// Archive exactly the loaded session, even if its ID is reused.
    pub fn archive_loaded(
        &self,
        session: &Arc<Session>,
        client: &str,
        mut archive: ArchiveRequest,
        drain: impl FnOnce(&Arc<Session>),
    ) -> Result<()> {
        let drain = || drain(session);
        // cleanup can return the same status and code as an admission refusal.
        let after_close = |error: SessionError| SessionError {
            reason: Some("archive_closed"),
            ..error
        };
        if let Some(review) = archive.review.take() {
            // a reviewed archive always removes the owned workspace.
            archive.keep_workspace = false;
            archive.review = Some(normalize_review(review)?);
        }
        let id = session.id();
        let _lifecycle = lock(&session.lifecycle);
        {
            let owner = lock(&session.inner);
            crate::refuse_disabled_reclaim(&owner.state)?;
            // a chapter already closed can still be archived, then deleted.
            if !owner.state.closed {
                crate::assistant::refuse_close(&owner.state.session)?;
            }
        }
        if let Some(expected) = archive.expected_incarnation.as_deref() {
            Session::check_archive_incarnation(&lock(&session.inner), expected)?;
        }
        if !lock(&self.sessions)
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err(SessionError::not_found());
        }
        let _cascade = if let Some(confirmation) = archive.stop_children.take() {
            let fence = session.admit_cascade(client, None, &confirmation, Some(&mut archive))?;
            if let Some(fence) = &fence {
                if archive.keep_workspace
                    && lock(&session.inner).state.session["workspace"].is_object()
                {
                    self.check_keep_workspace(session)?;
                }
                fence.stop_children()?;
            }
            fence
        } else {
            let mut owner = lock(&session.inner);
            session.repair_archive(&mut owner, client, &mut archive)?;
            Session::admit_archive(&owner, client, &archive)?;
            None
        };
        session.preflight_subagent_close()?;
        let operation = self.operation();
        if !lock(&self.sessions)
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err(SessionError::not_found());
        }
        let (has_pod, owns_workspace) = {
            let owner = lock(&session.inner);
            (
                owner.state.has_pod(),
                owner.state.session["workspace"].is_object(),
            )
        };
        if has_pod {
            drop(operation);
            if archive.keep_workspace {
                return Err(SessionError::invalid(
                    "a pod session always keeps its volume; use --discard-workspace to skip copying the pod's files back",
                ));
            }
            let force = archive.force;
            let owner = session.settle_close(lock(&session.inner), client, Some(archive))?;
            let released = session.release_closed(owner);
            drain();
            released?;
            self.finish_pod(session, force).map_err(after_close)?;
            // cleanup completes an already committed close; do not recheck the turn.
            return session
                .close_archived(client, None, || {})
                .map_err(after_close);
        }
        if !owns_workspace || archive.keep_workspace {
            if owns_workspace {
                self.check_keep_workspace(session)?;
            }
            drop(operation);
            return session.close_archived(client, Some(archive), drain);
        }
        let force = archive.force;
        let owner = session.settle_close(lock(&session.inner), client, Some(archive))?;
        let released = session.release_closed(owner);
        drop(operation);
        // the lifecycle guard binds this workspace while its owners drain.
        drain();
        released?;
        let _operation = self.operation();
        self.archive_removing(session, &id, force)
            .map_err(after_close)
    }

    fn check_keep_workspace(&self, session: &Session) -> Result<()> {
        let (intent, recipe) = {
            let owner = lock(&session.inner);
            (
                serde_json::from_value::<WorkspaceIntent>(
                    owner.state.session["workspace"].clone(),
                )?,
                owner.state.recipe_key().to_owned(),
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
        Ok(())
    }

    /// Remove the workspace of a closed session under the operation fence.
    fn archive_removing(&self, session: &Arc<Session>, id: &str, force: bool) -> Result<()> {
        let (description, recipe, complete) = {
            let owner = lock(&session.inner);
            (
                owner.state.session.clone(),
                owner.state.recipe_key().to_owned(),
                owner.state.archive_complete(),
            )
        };
        if complete {
            return Ok(());
        }
        let provisioner = self.provisioner()?;
        let intent: WorkspaceIntent = serde_json::from_value(description["workspace"].clone())?;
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
        run_project(provisioner.remove(&intent, &recipe, policy, &CancellationToken::new()))?;
        let mut owner = lock(&session.inner);
        session.append(
            &mut owner,
            "archive",
            "archive",
            json!({"keep_workspace":false,"complete":true}),
            AppendClass::Finalization,
        )
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.delete_with(id, |_| {})
    }

    /// Drain external owners of the closed incarnation before removing its ID.
    pub fn delete_with(&self, id: &str, drain: impl FnOnce(&Arc<Session>)) -> Result<()> {
        if !valid_id(id) {
            return Err(SessionError::not_found());
        }
        let loaded = match self.get(id) {
            Ok(session) => Some(session),
            Err(error) if error.code == ErrorCode::NotFound => return Ok(()),
            Err(error) if error.code == ErrorCode::Closed => None,
            Err(error) => return Err(error),
        };
        let lifecycle = loaded.as_ref().map(|session| lock(&session.lifecycle));
        if loaded.is_some() && !self.path(id).exists() {
            return Ok(());
        }
        let loaded = loaded.clone();
        let session = if let Some(session) = loaded {
            session
        } else {
            let (journal, state) = match self.open_managed_journal(id) {
                Ok(opened) => opened,
                Err(_) if !self.path(id).exists() => return Ok(()),
                Err(error) => return Err(error),
            };
            // The earlier lookup saw a tombstone. A later archive with
            // the same ID is a different session, even if already closed.
            if state.delete.is_none() || text(&state.session, "id") != id {
                return Err(SessionError::conflict("session changed while deleting"));
            }
            let session = Session::new(self, journal, Vec::new());
            lock(&session.inner).state = state;
            session
        };
        let description = {
            let owner = lock(&session.inner);
            crate::refuse_disabled_reclaim(&owner.state)?;
            if !owner.state.closed {
                return Err(SessionError::conflict(
                    "archive the session before deleting it",
                ));
            }
            owner.state.session.clone()
        };
        // closed sessions use a fresh bounded coordination flag: their
        // observer flag was cancelled by close. Do this before the exclusive
        // manager fence, since reconciliation can load the root or a parent.
        session.preflight_subagent_delete()?;
        drain(&session);
        let operation = self.operation();
        if lifecycle.is_some() {
            if !self
                .loaded(id)
                .is_some_and(|current| Arc::ptr_eq(&current, &session))
            {
                return Ok(());
            }
        } else {
            // a recovered tombstone has no map entry to identify its owner.
            // another delete may have released its ID before this fence.
            let file = lock(&session.inner).journal.file;
            match fs::symlink_metadata(self.path(id)) {
                Ok(metadata) if (metadata.dev(), metadata.ino()) == file => {}
                Ok(_) => {
                    return Err(SessionError::conflict(
                        "session changed while deleting; refresh before retrying",
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            }
        }
        // a deleted session never loads again with the environment it had.
        lock(&self.environments).remove(id);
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
            session.end_subscriptions(&owner);
        }
        if let Some(service) = &self.config.bugs {
            service.cancel_session(id)?;
        }
        session.shutdown()?;
        session.remove_bug_receipts()?;
        let retired = self.retire_session_volume(&description)?;
        self.remove_deleted_session(&session, id)?;
        // removing a large volume's data must not hold up other sessions.
        drop(operation);
        drop(lifecycle);
        self.delete_pod(&description);
        if let Some(retired) = retired {
            retired.remove().map_err(dirty_as_conflict)?;
        }
        Ok(())
    }

    /// Retire the local files and registry entry under the lifecycle fence.
    fn remove_deleted_session(&self, session: &Session, id: &str) -> Result<()> {
        // Uploads check the tombstone under this lock before touching disk.
        let _blobs = lock(&session.blob_lock);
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
        let change = self.journal_change();
        fs::remove_file(self.path(id))?;
        fs::File::open(&self.config.directory)?.sync_all()?;
        change.note(id, false);
        lock(&self.sessions).remove(id);
        self.generation.fetch_add(1, Ordering::Release);
        // viewers waiting for a change attach again, and find it gone.
        self.release_parked(id);
        lock(&session.inner).broken = Some(SessionError::closed());
        Ok(())
    }

    /// Replay an unloaded journal without retaining every decoded record.
    /// Keep checking the physical records after an authoritative transition
    /// fails: capture previously reported read/JSON errors before fold errors.
    fn capture_lifecycle_state(&self, id: &str) -> Result<AuthoritativeState> {
        if let Some(records) = self.capture_loaded_lifecycle(id) {
            return records.and_then(|events| validate_history(&events));
        }
        let mut state = AuthoritativeState::default();
        let mut transition_error = None;
        self.fold_unloaded_lifecycle(id, |text, line| {
            if transition_error.is_none() {
                transition_error = state.apply_text(text, &line).err();
            }
            Ok(())
        })?;
        if let Some(error) = transition_error {
            return Err(error.into());
        }
        Ok(state)
    }

    pub(crate) fn check_dependents(
        &self,
        id: &str,
        description: &Value,
        active_only: bool,
    ) -> Result<()> {
        let path = if description["volume"].is_object() {
            text(description, "cwd")
        } else {
            text(&description["workspace"], "path")
        };
        for entry in fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(other) = name.to_str().and_then(|name| name.strip_suffix(".jsonl")) else {
                continue;
            };
            if !valid_id(other) || other == id {
                continue;
            }
            let dependent_in = |closed: bool, links: &Value| {
                !(active_only && closed)
                    && (text(&links["parent"], "session") == id
                        || text(&links["discovery"], "owner") == id
                        || (!path.is_empty() && Path::new(text(links, "cwd")).starts_with(path)))
            };
            let dependent = if let Some(dependent) = self.with_links(other, dependent_in) {
                dependent
            } else {
                let folded = self.capture_lifecycle_state(other);
                match folded {
                    Ok(state) => dependent_in(state.closed, &state.session),
                    // a damaged session cannot be deleted, so it holds a removal
                    // only if that may destroy its work: deleting a volume, or
                    // archiving a workspace. Other deletes leave the directory.
                    Err(error) if error.code == ErrorCode::Invalid => {
                        let removes =
                            !path.is_empty() && (active_only || description["volume"].is_object());
                        let holds = removes
                            && self.readable_state(other).map_or(true, |state| {
                                !(active_only && state.closed)
                                    && Path::new(text(&state.session, "cwd")).starts_with(path)
                            });
                        if holds {
                            return Err(SessionError::invalid(format!(
                                "session {other} may work in {path}, but its journal is damaged; repair or move {}: {error}",
                                self.path(other).display()
                            )));
                        }
                        eprintln!("ev: session {other} not checked as a dependent: {error}");
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            if dependent {
                return Err(SessionError::invalid(if active_only {
                    format!(
                        "archive active dependent session {other} before removing its workspace"
                    )
                } else {
                    format!(
                        "delete dependent session {other} before deleting its parent or workspace owner"
                    )
                }));
            }
        }
        Ok(())
    }

    /// Run `read` on whether session `other` is closed and on the value that
    /// carries its `cwd`, `parent` and `discovery`, when both are known without
    /// reading its journal. `None` leaves the caller to read the journal.
    pub(crate) fn with_links<R>(
        &self,
        other: &str,
        read: impl FnOnce(bool, &Value) -> R,
    ) -> Option<R> {
        if let Some(session) = self.loaded(other) {
            let owner = lock(&session.inner);
            // a broken session reports its error from the capture.
            // a poisoned lock can hold a half-applied change.
            if owner.broken.is_some() || session.inner.is_poisoned() {
                return None;
            }
            return Some(read(owner.state.closed, &owner.state.session));
        }
        // A miss must replay the journal anyway. Don't open it just to
        // discover that no summary exists.
        if !self.summaries().map.contains_key(other) {
            return None;
        }
        // the file a reader would open, so its stamp is the one it would read.
        let metadata = Journal::reader_metadata(&self.path(other)).ok()?;
        let stamp = crate::stamp(&metadata);
        let summary = {
            let summaries = self.summaries();
            let (kept, summary) = summaries.map.get(other)?;
            (*kept == stamp).then(|| summary.clone())?
        };
        // a damaged journal's row is a placeholder, not its links.
        if summary.get("damaged").is_some() || text(&summary, "id") != other {
            return None;
        }
        Some(read(text(&summary, "status") == "closed", &summary))
    }

    /// The state of session `id`, or of its records before any damage: the
    /// links that say where it works come first in a journal. Invalid only if
    /// those cannot be read.
    pub(crate) fn readable_state(&self, id: &str) -> Result<AuthoritativeState> {
        let error = match self.capture_lifecycle_state(id) {
            Err(error) if error.code == ErrorCode::Invalid => error,
            folded => return folded,
        };
        let mut state = AuthoritativeState::default();
        // the fold stops at the damage, which `error` has already reported.
        let _ = Journal::fold(&self.path(id), |text, line| {
            state.apply_text(text, &line).map_err(SessionError::from)
        });
        if text(&state.session, "id").is_empty() {
            return Err(error);
        }
        Ok(state)
    }

    pub(super) fn verify_lifecycle_binding(
        &self,
        description: &Value,
        workspace: Option<&Value>,
    ) -> Result<Option<PathBuf>> {
        if description["volume"].is_object() {
            if workspace.is_none_or(|workspace| workspace["ready"].as_bool() != Some(true)) {
                return Err(SessionError::unavailable("the session volume is not ready"));
            }
            self.verify_volume(description)?;
            // verify_volume compares cwd with the volume store's canonical location.
            return Ok(Some(PathBuf::from(text(description, "cwd"))));
        }
        if description["workspace"].is_object() {
            let intent: WorkspaceIntent = serde_json::from_value(description["workspace"].clone())?;
            let workspace = workspace
                .filter(|workspace| workspace["ready"].as_bool() == Some(true))
                .ok_or_else(|| SessionError::unavailable("managed workspace is not ready"))?;
            self.verifier()?
                .verify(&intent, text(workspace, "recipe_key"))
                .map_err(dirty_as_conflict)?;
            return Ok(Some(PathBuf::from(intent.path)));
        }
        if description["discovery"].is_object() {
            let discovery = &description["discovery"];
            let owner = validate_history(&self.capture_lifecycle(text(discovery, "owner"))?)?;
            let intent: WorkspaceIntent =
                serde_json::from_value(owner.session["workspace"].clone())?;
            let root = text(discovery, "root");
            if intent.path != root
                || intent.repository != text(discovery, "repository")
                || !owner.workspace_ready()
            {
                return Err(SessionError::invalid(
                    "managed discovery does not match its recorded owner",
                ));
            }
            self.verifier()?
                .verify(&intent, owner.recipe_key())
                .map_err(dirty_as_conflict)?;
            let cwd = fs::canonicalize(text(description, "cwd"))?;
            // the verifier checked the recorded root against its own canonical
            // store path; resolving it again could bless a substituted symlink.
            if !cwd.starts_with(root) {
                return Err(SessionError::invalid(
                    "session directory escapes its managed workspace",
                ));
            }
            return Ok(Some(cwd));
        }
        Ok(None)
    }

    pub(crate) fn provisioner(&self) -> Result<Provisioner> {
        Provisioner::new(self.state_directory()?.join("managed")).map_err(dirty_as_conflict)
    }

    /// The managed root for verification; unlike [`Self::provisioner`] it
    /// creates and syncs nothing, so each tool call can afford it.
    fn verifier(&self) -> Result<Provisioner> {
        Provisioner::existing(self.state_directory()?.join("managed")).map_err(dirty_as_conflict)
    }

    pub(crate) fn state_directory(&self) -> Result<&Path> {
        self.config
            .directory
            .parent()
            .ok_or_else(|| SessionError::invalid("sessions directory has no state parent"))
    }

    pub(crate) fn project_settings(&self, requested: &RequestSettings) -> Result<Settings> {
        let provider = ev_provider::config::Store::new(
            self.config.config_directory.clone(),
            self.config.provider.codex_home.clone(),
            self.config.provider.environment.clone(),
        );
        let mut settings = provider
            .volume_session_settings(&requested.provider, &requested.model, &requested.effort)
            .map_err(|error| match error {
                ev_provider::Error::Io(_) => SessionError::unavailable(error.to_string()),
                _ => SessionError::invalid(error.to_string()),
            })?;
        if !requested.permissions.is_empty() {
            settings.permissions.clone_from(&requested.permissions);
        }
        Ok(settings)
    }
}

/// Blocks new turns and delegation intents, but leaves child observers live.
struct CascadeFence<'a> {
    session: &'a Arc<Session>,
}

impl Drop for CascadeFence<'_> {
    fn drop(&mut self) {
        lock(&self.session.inner).cascading = false;
        self.session.start_turn();
    }
}

impl CascadeFence<'_> {
    fn stop_children(&self) -> Result<()> {
        let session = self.session;
        let until = std::time::Instant::now() + Duration::from_secs(5);
        let cancel = session.observer_cancel.flag();
        let mut requested = std::collections::HashSet::new();
        loop {
            let mut children = Session::child_blockers(&lock(&session.inner));
            if children.is_empty() {
                return Ok(());
            }
            if std::time::Instant::now() >= until || cancel.load(Ordering::Acquire) {
                for child in &mut children {
                    child.unverified = true;
                }
                return Err(SessionError::child_blockers(
                    "owned subagents have no confirmed terminal outcome; refresh or reconnect before retrying",
                    children,
                ));
            }
            children.retain(|child| !requested.contains(&child.id));
            let count = children.len();
            for (index, child) in children.into_iter().enumerate() {
                let now = std::time::Instant::now();
                if now >= until {
                    break;
                }
                // give each remaining child a chance even if a peer is slow.
                let left = u32::try_from(count - index).unwrap_or(u32::MAX);
                let deadline = now + ((until - now) / left).min(Duration::from_secs(1));
                // a launch in flight may not have submitted its task yet.
                if session
                    .stop_child_before(
                        &child.id,
                        true,
                        cancel,
                        &std::time::Instant::now,
                        Some(deadline),
                    )
                    .is_ok()
                    && !child.unverified
                {
                    requested.insert(child.id);
                }
            }
            let owner = lock(&session.inner);
            if Session::child_blockers(&owner).is_empty() {
                return Ok(());
            }
            drop(
                session
                    .changed
                    .wait_timeout(owner, crate::RECHECK)
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    }
}

impl Session {
    pub fn interrupt_with_children(
        self: &Arc<Self>,
        client: &str,
        expected_turn: Option<&str>,
        confirmation: &ev_protocol::StopChildren,
    ) -> Result<()> {
        let _lifecycle = lock(&self.lifecycle);
        let fence = self
            .admit_cascade(client, expected_turn, confirmation, None)?
            .ok_or_else(SessionError::closed)?;
        self.cancel_work(&lock(&self.inner));
        fence.stop_children()
    }

    fn admit_cascade<'a>(
        self: &'a Arc<Self>,
        client: &str,
        expected_turn: Option<&str>,
        confirmation: &ev_protocol::StopChildren,
        mut archive: Option<&mut ArchiveRequest>,
    ) -> Result<Option<CascadeFence<'a>>> {
        let mut owner = lock(&self.inner);
        if archive.is_none() {
            crate::check_loaded(&owner)?;
        }
        check_controller(&owner, client)?;
        if archive
            .as_ref()
            .map_or(expected_turn, |archive| archive.expected_turn.as_deref())
            .is_none()
        {
            return Err(SessionError::invalid(
                "stop_children requires a turn precondition",
            ));
        }
        let incarnation = text(&owner.state.session, "incarnation");
        if incarnation.is_empty() {
            return Err(SessionError::conflict(
                "this older session has no incarnation and cannot stop children in a batch; stop each child through its immediate parent, then retry archive without stop_children",
            ));
        }
        if confirmation.incarnation != incarnation {
            return Err(SessionError::conflict(
                "the session incarnation changed; refresh before stopping children",
            ));
        }
        if let Some(archive) = archive.as_deref_mut() {
            Self::check_cascade_children(&owner, confirmation)?;
            self.repair_archive(&mut owner, client, archive)?;
        }
        self.confirm_cascade_action(&owner, client, expected_turn, archive.as_deref())?;
        if owner.state.closed {
            return Ok(None);
        }
        if archive.is_some() && owner.closing {
            // the first attempt settled its children before fencing close.
            // do not start another cascade or bypass the refreshed turn check.
            Self::check_owned_subagents(&owner)?;
            return Ok(None);
        }
        Self::check_cascade_children(&owner, confirmation)?;
        owner.cascading = true;
        Ok(Some(CascadeFence { session: self }))
    }

    fn check_cascade_children(
        owner: &Inner,
        confirmation: &ev_protocol::StopChildren,
    ) -> Result<()> {
        if owner.state.closed {
            return Ok(());
        }
        let children = Self::child_blockers(owner);
        if children
            .iter()
            .any(|child| !confirmation.children.contains(&child.id))
        {
            return Err(SessionError::child_blockers(
                "the owned subagents changed; refresh before stopping them",
                children,
            ));
        }
        Ok(())
    }

    fn confirm_cascade_action(
        &self,
        owner: &Inner,
        client: &str,
        expected: Option<&str>,
        archive: Option<&ArchiveRequest>,
    ) -> Result<()> {
        if let Some(archive) = archive {
            Self::admit_archive(owner, client, archive)?;
            if archive.keep_workspace && owner.state.has_pod() {
                return Err(SessionError::invalid(
                    "a pod session always keeps its volume; use --discard-workspace to skip copying the pod's files back",
                ));
            }
            if owner.state.closed || owner.closing {
                return Ok(());
            }
        } else if Some(owner.state.turn.as_deref().unwrap_or_default()) != expected {
            return Err(SessionError::conflict(
                "the turn changed; reload before interrupting",
            ));
        }
        self.action(owner, client)
    }

    pub fn close(&self, client: &str) -> Result<()> {
        crate::assistant::refuse_close(&lock(&self.inner).state.session)?;
        let _lifecycle = lock(&self.lifecycle);
        self.preflight_subagent_close()?;
        self.close_preflighted(client, None)
    }

    pub(crate) fn preflight_subagent_close(&self) -> Result<()> {
        let (id, root, has_work) = {
            let owner = lock(&self.inner);
            // legacy closed parents may have stale direct observations. Their
            // root ledger still needs actual task proof before archive cleanup.
            if !owner.state.closed {
                Self::check_owned_subagents(&owner)?;
            }
            (
                owner.state.view.session.id.clone(),
                owner.state.view.session.parent.is_none(),
                !owner.state.view.delegations().is_empty()
                    || !owner.state.view.subagent_budget.reservations.is_empty(),
            )
        };
        if !has_work {
            return Ok(());
        }
        let cancel = crate::AtomicBool::new(false);
        if root {
            self.assert_subagent_tree_settled(&cancel)?;
        } else {
            let status = self.reconciled_subagent_budget(&cancel).map_err(|error|
                SessionError::conflict(format!("owned tree reservations cannot be verified; reconnect before closing or archiving: {error}")))?;
            if status.reservations.iter().any(|slot| {
                slot.parent.session == id && slot.parent.machine.is_empty() && slot.holds_slot()
            }) {
                return Err(SessionError::conflict(
                    "owned tree reservations remain unresolved; wait, stop owned work, or reconnect before closing or archiving",
                ));
            }
        }
        Ok(())
    }

    fn check_owned_subagents(owner: &Inner) -> Result<()> {
        let children = Self::child_blockers(owner);
        if children.is_empty() {
            return Ok(());
        }
        Err(SessionError::child_blockers(
            "owned subagents are not settled; stop them, wait, or reconnect before archiving",
            children,
        ))
    }

    fn child_blockers(owner: &Inner) -> Vec<ev_protocol::ChildBlocker> {
        owner
            .state
            .view
            .delegations()
            .iter()
            .filter(|child| !child.terminal())
            .map(|child| ev_protocol::ChildBlocker {
                id: child.child.clone(),
                machine: child.machine.clone(),
                status: child.status.clone(),
                unverified: child.status != "running",
            })
            .collect()
    }

    fn preflight_subagent_delete(&self) -> Result<()> {
        let (id, child, has_work) = {
            let owner = lock(&self.inner);
            (
                owner.state.view.session.id.clone(),
                owner.state.view.session.parent.is_some(),
                !owner.state.view.delegations().is_empty()
                    || !owner.state.view.subagent_budget.reservations.is_empty(),
            )
        };
        if !child && !has_work {
            return Ok(());
        }
        let status = self
            .reconciled_subagent_budget(&crate::AtomicBool::new(false))
            .map_err(|error| {
                SessionError::conflict(format!(
                    "root release acknowledgement unavailable; reconnect before deleting: {error}"
                ))
            })?;
        if child {
            let own = status
                .reservations
                .iter()
                .find(|slot| slot.child.session == id && slot.child.machine.is_empty());
            let owned_unresolved = status.reservations.iter().any(|slot| {
                slot.parent.session == id && slot.parent.machine.is_empty() && slot.holds_slot()
            });
            if own.is_some_and(ev_protocol::SubagentReservation::is_released) && !owned_unresolved {
                return self.assert_remote_subagent_journals_absent(&status);
            }
        } else if status.active == 0 && status.available {
            return self.assert_remote_subagent_journals_absent(&status);
        }
        Err(SessionError::conflict(
            "root has not acknowledged release of this member and its owned launches; wait, stop owned work, or reconnect before deleting",
        ))
    }

    pub(crate) fn close_preflighted(
        &self,
        client: &str,
        archive: Option<ArchiveRequest>,
    ) -> Result<()> {
        let owner = self.settle_close(lock(&self.inner), client, archive)?;
        self.release_closed(owner)
    }

    /// Close and record the archive complete, with `keep` as its workspace choice.
    fn close_archived(
        &self,
        client: &str,
        archive: Option<ArchiveRequest>,
        drain: impl FnOnce(),
    ) -> Result<()> {
        let keep = archive
            .as_ref()
            .is_some_and(|request| request.keep_workspace);
        let owner = self.settle_close(lock(&self.inner), client, archive)?;
        let result = self.complete_archive(owner, keep);
        drain();
        result
    }

    fn complete_archive(&self, mut owner: MutexGuard<'_, Inner>, keep: bool) -> Result<()> {
        check_workspace_choice(&owner.state, keep)?;
        if !owner.state.archive_complete() {
            self.append(
                &mut owner,
                "archive",
                "archive",
                json!({"keep_workspace":keep,"complete":true}),
                AppendClass::Finalization,
            )?;
        }
        self.release_closed(owner)
    }

    pub(crate) fn release_closed(&self, owner: MutexGuard<'_, Inner>) -> Result<()> {
        self.end_subscriptions(&owner);
        self.close_resources(owner)
    }

    pub(crate) fn settle_close<'a>(
        &'a self,
        mut owner: MutexGuard<'a, Inner>,
        client: &str,
        archive: Option<ArchiveRequest>,
    ) -> Result<MutexGuard<'a, Inner>> {
        let mut close = Value::Null;
        let archiving = archive.is_some();
        if let Some(archive) = archive {
            if let Some(turn) = &archive.expected_turn {
                close = json!({"archive":{"expected_turn":turn,"keep_workspace":archive.keep_workspace}});
            }
            Self::admit_archive(&owner, client, &archive)?;
            self.append_archive_review(&mut owner, client, archive.review)?;
        }
        if owner.state.closed {
            return Ok(owner);
        }
        if owner.closing {
            if client.is_empty() {
                return Err(SessionError::invalid("a client identity is required"));
            }
            check_controller(&owner, client)?;
        } else if !owner.cascading {
            self.action(&owner, client)?;
        }
        Self::check_owned_subagents(&owner)?;
        if owner.state.view.session.parent.is_none()
            && owner.state.view.subagent_budget.active() != 0
        {
            return Err(SessionError::conflict(
                "shared tree reservations remain; wait, stop owned work, or reconnect before closing or archiving",
            ));
        }
        // this check and the closing fence share the admission owner lock.
        owner.closing = true;
        owner.stopping = true;
        self.observer_cancel.set();
        owner.cancel_preparation();
        self.cancel_work(&owner);
        owner = self.wait_work_settled(owner);
        if archiving {
            // a new failure while draining needs a fresh archive admission.
            crate::check_loaded(&owner)?;
            if owner.state.turn.is_some() {
                // archive-only replay may have repaired worker output without
                // ending the workerless turn. Admission now permits that end.
                let usage = owner.recovery_usage;
                self.end_turn(&mut owner, usage, Some("the session closed"), true)?;
                owner.recovery_usage = ev_protocol::model::Usage::default();
                owner.opening_refusal = None;
            }
        } else if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
        }
        self.discard_pending(&mut owner, "the session closed")?;
        if !owner.state.closed {
            self.append(
                &mut owner,
                "close",
                if close.is_null() { "" } else { "close" },
                close,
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

    fn check_archive_incarnation(owner: &Inner, expected: &str) -> Result<()> {
        if expected.is_empty() {
            return Err(SessionError::invalid(
                "expected_incarnation must be nonempty",
            ));
        }
        if expected != text(&owner.state.session, "incarnation") {
            return Err(SessionError::new(
                ErrorCode::ArchiveIncarnationMismatch,
                "the session incarnation does not match; refresh the session before retrying",
            ));
        }
        Ok(())
    }

    fn repair_archive(
        &self,
        owner: &mut Inner,
        client: &str,
        archive: &mut ArchiveRequest,
    ) -> Result<()> {
        let refreshed = owner.state.turn.is_none()
            && archive.expected_turn.as_deref() == Some("")
            && archive.expected_incarnation.is_some();
        // Normalize before replay: replaying a pending completion can make the
        // archive complete before this same request reaches final admission.
        if refreshed
            && owner.state.closed
            && !owner.state.archive_complete()
            && owner.refreshed_archive_client.as_deref() == Some(client)
            && let Some(close) = &owner.state.archive_close
        {
            archive.expected_turn = Some(text(close, "expected_turn").to_owned());
        }
        if owner.broken.is_none() {
            return Ok(());
        }
        let close = {
            let mut records = owner.journal.pending_records();
            let Some(first) = records.next() else {
                return crate::check_loaded(owner);
            };
            match text(&first, "type") {
                "close" if owner.closing && !owner.state.closed && records.next().is_none() => {
                    Some(first["close"]["archive"].clone())
                }
                "archive" if owner.state.closed && records.next().is_none() => {
                    if first["archive"]["keep_workspace"].as_bool() != Some(archive.keep_workspace)
                    {
                        return Err(SessionError::invalid(
                            "pending archive has a different workspace choice",
                        ));
                    }
                    None
                }
                "archive.review" if records.next().is_none() => {
                    if text(&first["review"], "client") != client
                        || archive.review.as_ref().map(review_content)
                            != Some(review_content(&first["review"]))
                    {
                        return Err(SessionError::invalid(
                            "pending archive review requires the original client and approved record",
                        ));
                    }
                    None
                }
                // neither an input/opening nor an operation-specific receipt
                // (such as an async question reply) is archive-repairable.
                _ if owner.journal.pending_class()
                    == Some(AppendClass::ArchiveReplayableFinalization)
                    || (passive_archive_record(&first)
                        && records.all(|event| passive_archive_record(&event))) =>
                {
                    None
                }
                _ => return crate::check_loaded(owner),
            }
        };
        // A refresh can see the durable turn end before the pending close.
        let refreshed_close = close
            .as_ref()
            .map(|close| text(close, "expected_turn"))
            .filter(|turn| refreshed && !turn.is_empty());
        if let Some(turn) = refreshed_close {
            archive.expected_turn = Some(turn.to_owned());
        }
        Self::check_archive_request(owner, client, archive, close.as_ref())?;
        if archive.keep_workspace && owner.state.has_pod() {
            return Err(SessionError::invalid(
                "a pod session always keeps its volume; use --discard-workspace to skip copying the pod's files back",
            ));
        }
        self.replay_storage(owner, true)?;
        Self::admit_archive(owner, client, archive)?;
        if refreshed_close.is_some() {
            owner.refreshed_archive_client = Some(client.to_owned());
        }
        Ok(())
    }

    fn admit_archive(owner: &Inner, client: &str, archive: &ArchiveRequest) -> Result<()> {
        crate::check_loaded(owner)?;
        Self::check_archive_request(owner, client, archive, None)
    }

    fn check_archive_request(
        owner: &Inner,
        client: &str,
        archive: &ArchiveRequest,
        pending_close: Option<&Value>,
    ) -> Result<()> {
        check_controller(owner, client)?;
        if client.is_empty() {
            return Err(SessionError::invalid("a client identity is required"));
        }
        if let Some(expected) = archive.expected_incarnation.as_deref() {
            Self::check_archive_incarnation(owner, expected)?;
        }
        // closing can end the live turn before writing close. Its receipt
        // carries the original turn fence, even while the write is pending.
        let close = pending_close.or(owner.state.archive_close.as_ref());
        let turn = if owner.state.closed || pending_close.is_some() {
            close.map_or("", |close| text(close, "expected_turn"))
        } else {
            owner.state.turn.as_deref().unwrap_or_default()
        };
        if !owner.cascading
            && let Some(expected) = archive.expected_turn.as_deref()
            && expected != turn
        {
            return Err(SessionError::new(
                ErrorCode::ArchiveTurnMismatch,
                "the active turn changed before archive; refresh the session before retrying",
            ));
        }
        if archive.keep_workspace && owner.state.review.is_some() {
            return Err(SessionError::invalid(
                "reviewed archives cannot keep the workspace",
            ));
        }
        if let Some(close) = pending_close.filter(|close| !close.is_null())
            && close["keep_workspace"].as_bool() != Some(archive.keep_workspace)
        {
            return Err(SessionError::invalid(
                "pending close has a different workspace choice",
            ));
        }
        check_workspace_choice(&owner.state, archive.keep_workspace)?;
        if let (Some(review), Some(previous)) = (&archive.review, &owner.state.review)
            && review_content(previous) != review_content(review)
        {
            return Err(SessionError::invalid(
                "archive review is immutable; retry with the approved record",
            ));
        }
        Ok(())
    }

    fn append_archive_review(
        &self,
        owner: &mut Inner,
        client: &str,
        review: Option<Value>,
    ) -> Result<()> {
        if let Some(mut review) = review
            && owner.state.review.is_none()
        {
            review["client"] = json!(client);
            review["time"] = json!(now());
            self.append(
                owner,
                "archive.review",
                "review",
                review,
                AppendClass::Finalization,
            )?;
        }
        Ok(())
    }

    pub fn verify_workspace(&self) -> Result<()> {
        self.verify_workspace_path().map(|_| ())
    }

    /// Return the canonical path admitted by lifecycle verification, if managed.
    pub(crate) fn verify_workspace_path(&self) -> Result<Option<PathBuf>> {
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
            return Ok(None);
        }
        self.manager()?
            .verify_lifecycle_binding(&description, workspace.as_ref())
    }
}

// these records report prior activity; they do not admit a new input or turn.
fn passive_archive_record(event: &Value) -> bool {
    match text(event, "type") {
        "meta" | "turn.end" | "thinking" | "codemode.result" => true,
        "message" => matches!(text(&event["message"], "role"), "assistant" | "tool"),
        _ => false,
    }
}

/// A completed archive already chose what happens to its workspace.
fn check_workspace_choice(state: &AuthoritativeState, keep: bool) -> Result<()> {
    if let Some(close) = &state.archive_close
        && close["keep_workspace"].as_bool() != Some(keep)
    {
        return Err(SessionError::invalid(
            "archive close already committed with a different workspace choice",
        ));
    }
    if let Some(archive) = &state.archive
        && state.archive_complete()
        && archive["keep_workspace"].as_bool().unwrap_or(false) != keep
    {
        return Err(SessionError::invalid(
            "archive cleanup already completed with a different workspace choice",
        ));
    }
    Ok(())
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
pub(crate) fn hash_json(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

pub(crate) fn validate_history(events: &[Value]) -> Result<AuthoritativeState> {
    let mut state = AuthoritativeState::default();
    for event in events {
        state.apply(event)?;
    }
    Ok(state)
}
fn fork_events(
    source: &[Value],
    target: &str,
    seq: u64,
) -> Result<(Vec<Value>, AuthoritativeState)> {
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
        let kind = text(raw, "type");
        if matches!(
            kind,
            "project.association"
                | ev_protocol::session_labels::EVENT
                | ev_protocol::TYPE_FORK_CREATED
                | ev_protocol::TYPE_FORK_ORIGIN
                | "bug.report"
                | "observation"
                | "companion.exchange"
                | "companion.boundary"
                | "planning"
                | "goal"
                | "voice"
                | "delegation.budget"
                | "delegation"
                | ev_protocol::TYPE_MAIL
                | ev_protocol::TYPE_MAIL_SENT
                | ev_protocol::async_question::EVENT
                | "workspace_base"
                | "workspace_ready"
                | "workspace_error"
                | ev_protocol::TYPE_WORKSPACE_SOURCES
                | ev_protocol::TYPE_WORKSPACE_RETRY
                | ev_protocol::TYPE_POD_RESTART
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
        if kind == "discard"
            && original
                .view
                .async_attempt(text(&event["discard"], "input"))
                .is_some()
        {
            continue;
        }
        if kind == "message" && event["message"]["async_answer"].is_object() {
            // Keep delivered history without the source's answer or queue authority.
            let message = event["message"].as_object_mut().expect("validated message");
            message.remove("input");
            message.remove("async_answer");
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
        event["seq"] = json!(events.len() + 1);
        events.push(event);
    }
    finish_fork(&mut events, &source[boundary - 1]["time"])?;
    Ok((events, original))
}
fn branch_blob_references(events: &[Value]) -> BTreeSet<&str> {
    let mut references = BTreeSet::new();
    for event in events {
        for field in ["input", "message", "codemode_result"] {
            for attachment in event[field]["attachments"].as_array().into_iter().flatten() {
                references.insert(text(attachment, "ref"));
            }
        }
    }
    references
}

fn finish_fork(events: &mut Vec<Value>, time: &Value) -> Result<()> {
    let mut state = validate_history(events)?;
    for (call, parent) in state.open_nested_calls() {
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

fn fork_origin(
    source_state: &AuthoritativeState,
    source: &str,
    seq: u64,
) -> ev_protocol::ForkOrigin {
    let origin_title = source_state
        .view
        .meta
        .title
        .as_ref()
        .map(|title| title.text.as_str())
        .or_else(|| {
            source_state
                .view
                .label
                .as_ref()
                .map(|label| label.title.as_str())
        })
        .filter(|title| !title.trim().is_empty())
        .unwrap_or(&source_state.view.title)
        .lines()
        .next()
        .unwrap_or_default()
        .trim();
    let origin_title = if origin_title.is_empty() {
        "Untitled session"
    } else {
        origin_title
    };
    let origin_title: String = origin_title.chars().take(200).collect();
    ev_protocol::ForkOrigin {
        session: source.into(),
        seq,
        fork_title: format!("Fork of {origin_title}")
            .chars()
            .take(200)
            .collect(),
        title: origin_title,
    }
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
    object.insert("incarnation".into(), json!(crate::new_id()));
    object.insert(
        "cache_key".into(),
        json!(if text(&original.session, "cache_key").is_empty() {
            source_id
        } else {
            text(&original.session, "cache_key")
        }),
    );
    object.insert("fork".into(), json!({"session":source_id,"seq":seq}));
    object.remove("fork_source_incarnation");
    object.remove("fork_labels_override");
    object.remove("labels_inherited");
    if let Some(labels) = original.view.explicit_labels() {
        object.insert("labels".into(), json!(labels));
    }
    if let Some(incarnation) = original.session["incarnation"]
        .as_str()
        .filter(|value| !value.is_empty())
    {
        object.insert("fork_source_incarnation".into(), json!(incarnation));
    }
    for field in ["instructions", "instruction_sources", "skills"] {
        if let Some(value) = original.session.get(field) {
            object.insert(field.into(), value.clone());
        }
    }
    if original.session["workspace"].is_object() {
        object.insert("discovery".into(),json!({"owner":source_id,"root":original.session["workspace"]["path"],"repository":original.session["workspace"]["repository"]}));
    }
    // a fork shares the source's directory, as with any other fork; the
    // volume stays owned by the source. a workflow session recorded before
    // workflows were removed keeps its routine, which a fork must not run.
    for field in [
        "parent",
        "routine",
        "workspace",
        "volume",
        "pod",
        "assistant",
    ] {
        object.remove(field);
    }
    Ok(())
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
    state.apply(&event)?;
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
    Ok(json!({"summary":review.summary,"draft":review.draft,"labels":labels}))
}

fn review_content(review: &Value) -> Value {
    json!({"summary":text(review,"summary"),"draft":text(review,"draft"),"labels":review["labels"]})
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
            .map_err(dirty_as_conflict)
    })
}
#[cfg(test)]
thread_local! {
    static FORK_CAPTURES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static BEFORE_FORK_STAGING: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    pub(crate) static BEFORE_FORK_STAGING_DRAIN: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static AFTER_BRANCH_BLOB_COPY: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static BEFORE_BRANCH_BLOB_COPY: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    static BRANCH_BLOB_DIR_SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FAIL_BRANCH_BLOB_DIR_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn sync_branch_blob_directory(directory: &Path) -> Result<()> {
    #[cfg(test)]
    {
        BRANCH_BLOB_DIR_SYNCS.with(|syncs| syncs.set(syncs.get() + 1));
        if FAIL_BRANCH_BLOB_DIR_SYNC.with(|fail| fail.replace(false)) {
            return Err(std::io::Error::other("branch attachment directory sync failed").into());
        }
    }
    fs::File::open(directory)?.sync_all()?;
    Ok(())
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

        fn child(&self, parent: &Session) -> Arc<Session> {
            self.manager
                .create(
                    &new_id(),
                    self.root.to_str().unwrap(),
                    Vec::new(),
                    settings(),
                    Some(Parent {
                        session: parent.id(),
                        call: new_id(),
                        ..Default::default()
                    }),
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
    fn cold_lifecycle_fold_preserves_capture_and_validation_precedence() {
        let fixture = Fixture::new();
        let source = fixture.session();
        transcript(&source);
        let manager = &fixture.manager;
        let id = new_id();
        let mut records = manager.capture_lifecycle(&source.id()).unwrap();
        records[0]["session"]["id"] = json!(id);
        let mut journal = Vec::new();
        for record in &records {
            serde_json::to_writer(&mut journal, record).unwrap();
            journal.push(b'\n');
        }
        let path = manager.path(&id);
        let mut invalid_transition = journal.clone();
        serde_json::to_writer(&mut invalid_transition, &records[0]).unwrap();
        invalid_transition.push(b'\n');
        for (bytes, damaged_line) in [
            (journal.clone(), None),
            ([journal.as_slice(), b"{\"torn\""].concat(), None),
            (invalid_transition.clone(), Some(false)),
            (
                [invalid_transition.as_slice(), b"not JSON\n"].concat(),
                Some(true),
            ),
        ] {
            fs::write(&path, bytes).unwrap();
            assert!(manager.loaded(&id).is_none());
            let expected = manager
                .capture_lifecycle(&id)
                .and_then(|events| validate_history(&events));
            let actual = manager.capture_lifecycle_state(&id);
            match (expected, actual, damaged_line) {
                (Ok(expected), Ok(actual), None) => {
                    assert_eq!(actual.session, expected.session);
                    assert_eq!(actual.closed, expected.closed);
                    assert_eq!(actual.last_seq, expected.last_seq);
                }
                (Err(expected), Err(actual), Some(damaged_line)) => {
                    assert_eq!(actual.code, expected.code);
                    assert_eq!(actual.message, expected.message);
                    assert_eq!(actual.message.contains("line "), damaged_line);
                }
                _ => panic!("cold replay changed validation result"),
            }
        }
    }

    #[test]
    fn capturing_an_unloaded_journal_conflicts_with_no_capture_or_load() {
        let fixture = Fixture::new();
        let id = text(&fixture.session().info(), "id").to_owned();
        let unload = || while fixture.manager.unload_idle(Duration::ZERO).is_empty() {};
        unload();
        let stop = AtomicBool::new(false);
        let capturing = || {
            let mut failures = 0;
            while !stop.load(Ordering::Acquire) {
                failures += usize::from(fixture.manager.capture_lifecycle(&id).is_err());
            }
            failures
        };
        let failures = std::thread::scope(|scope| {
            let captures = [scope.spawn(capturing), scope.spawn(capturing)];
            std::thread::sleep(Duration::from_millis(100));
            stop.store(true, Ordering::Release);
            let between_captures: usize = captures.map(|c| c.join().unwrap()).iter().sum();
            stop.store(false, Ordering::Release);
            let capture = scope.spawn(capturing);
            let mut failed_loads = 0;
            for _ in 0..200 {
                match fixture.manager.get(&id) {
                    Ok(session) => {
                        drop(session);
                        unload();
                    }
                    Err(_) => failed_loads += 1,
                }
            }
            stop.store(true, Ordering::Release);
            (between_captures, capture.join().unwrap(), failed_loads)
        });
        assert_eq!(failures, (0, 0, 0));
    }

    #[test]
    fn a_fork_copies_whole_records_and_its_source_loads_without_the_tear() {
        let fixture = Fixture::new();
        let source = fixture.session();
        record(&source, "turn.start", "turn_start", json!({"id":"turn"}));
        record(
            &source,
            "message",
            "message",
            json!({"role":"assistant","text":"answer"}),
        );
        let boundary = lock(&source.inner).state.last_seq;
        record(
            &source,
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":"done"}),
        );
        let id = text(&source.info(), "id").to_owned();
        drop(source);
        while fixture.manager.unload_idle(Duration::ZERO).is_empty() {}
        let path = fixture.manager.path(&id);
        // a crashed writer's tail: a whole record no sync made durable, and
        // part of the next.
        let next = boundary + 2;
        let whole = json!({"seq":next,"time":now(),"type":"meta","meta":{"title":"tail"}});
        let kept = [
            fs::read(&path).unwrap(),
            crate::journal::encode(&whole).unwrap().to_vec(),
        ]
        .concat();
        let torn = format!("{{\"seq\":{}", next + 1);
        fs::write(&path, [&kept, torn.as_bytes()].concat()).unwrap();
        let fork = fixture.manager.fork(&id, &new_id(), boundary).unwrap();
        assert_eq!(text(&fork.info(), "status"), "idle");
        // the fork loaded its source to record it, which repaired the tail.
        let repaired = fs::read(&path).unwrap();
        assert_eq!(repaired[..kept.len()], kept);
        let source = fixture.manager.get(&id).unwrap();
        let events = source.events();
        assert_eq!(text(&events[events.len() - 2], "type"), "meta");
        assert_eq!(
            text(&events[events.len() - 1], "type"),
            ev_protocol::TYPE_FORK_CREATED
        );
        assert_eq!(events.last().unwrap()["seq"], next + 1);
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
        let source_events = source.events();
        assert_eq!(&source_events[..original.len()], original);
        assert_eq!(source_events.len(), original.len() + 1);
        assert_eq!(
            source_events.last().unwrap()["fork_created"],
            json!({
                "session":target,"seq":boundary,"title":"Fork of question"
            })
        );
        assert_eq!(
            fork.events().last().unwrap()["fork_origin"],
            json!({
                "session":id,"seq":boundary,"title":"question","fork_title":"Fork of question"
            })
        );
        assert_eq!(
            lock(&fork.inner)
                .state
                .view
                .meta
                .title
                .as_ref()
                .unwrap()
                .text,
            "Fork of question"
        );
        assert!(Arc::ptr_eq(
            &fork,
            &fixture.manager.fork(&id, &target, boundary).unwrap()
        ));
        assert_eq!(source.events(), source_events);
        assert_eq!(
            fork.events()[0]["session"]["fork"],
            json!({"session":id,"seq":boundary})
        );
        assert!(fixture.manager.fork(&id, &target, boundary - 1).is_err());
        fs::remove_file(fixture.manager.path(&id)).unwrap();
        lock(&fixture.manager.sessions).remove(&id);
        assert!(Arc::ptr_eq(
            &fork,
            &fixture.manager.fork(&id, &target, boundary).unwrap()
        ));
    }

    #[test]
    fn legacy_fork_has_no_guard_proof_but_records_fresh_receipt() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let boundary = transcript(&source);
        let id = text(&source.info(), "id").to_owned();
        drop(source);
        lock(&fixture.manager.sessions).remove(&id);
        let path = fixture.manager.path(&id);
        let legacy = legacy_journal(&fs::read(&path).unwrap());
        fs::write(&path, legacy).unwrap();

        let target = new_id();
        assert!(
            fixture
                .manager
                .fork_checked(&id, &target, boundary, Some("missing-proof"))
                .is_err()
        );
        let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
        assert!(
            fork.events()[0]["session"]
                .get("fork_source_incarnation")
                .is_none()
        );
        let source = fixture.manager.get(&id).unwrap();
        assert_eq!(
            source
                .events()
                .iter()
                .filter(|event| event["type"] == "fork.created")
                .count(),
            1
        );
        assert!(
            fixture
                .manager
                .fork_checked(&id, &target, boundary, Some("missing-proof"))
                .is_err()
        );
        fixture.manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(
            source
                .events()
                .iter()
                .filter(|event| event["type"] == "fork.created")
                .count(),
            1
        );
    }

    #[test]
    fn fork_keeps_project_association_at_boundary_after_source_moves() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let id = text(&source.info(), "id").to_owned();
        let catalog = fixture.manager.work_projects().unwrap();
        let projects = ["boundary", "latest"].map(|name| ev_protocol::WorkProject {
            id: new_id(),
            name: name.into(),
            description: None,
            archived: false,
        });
        for project in &projects {
            catalog.put(project.clone(), None).unwrap();
        }
        fixture
            .manager
            .associate_project(
                &id,
                "c",
                ev_protocol::ProjectAssociation {
                    request_id: new_id(),
                    expected_revision: 0,
                    project_id: projects[0].id.clone(),
                },
            )
            .unwrap();
        let boundary = transcript(&source);
        fixture
            .manager
            .associate_project(
                &id,
                "c",
                ev_protocol::ProjectAssociation {
                    request_id: new_id(),
                    expected_revision: 1,
                    project_id: projects[1].id.clone(),
                },
            )
            .unwrap();
        assert!(source.events()[0]["session"]["project_id"].is_null());
        assert_eq!(source.info()["project_id"], projects[1].id);

        let fork = fixture.manager.fork(&id, &new_id(), boundary).unwrap();
        assert_eq!(fork.events()[0]["session"]["project_id"], projects[0].id);
        assert_eq!(fork.info()["project_id"], projects[0].id);
    }

    #[test]
    fn fork_rejects_deleted_source_with_closed_error() {
        let fixture = Fixture::new();
        for loaded in [true, false] {
            let source = fixture.session();
            let id = text(&source.info(), "id").to_owned();
            record(&source, "turn.start", "turn_start", json!({"id":"turn"}));
            record(
                &source,
                "message",
                "message",
                json!({"role":"assistant","text":"answer"}),
            );
            let boundary = lock(&source.inner).state.last_seq;
            record(
                &source,
                "turn.end",
                "turn_end",
                json!({"id":"turn","status":"done"}),
            );
            record(&source, "close", "", Value::Null);
            record(&source, "delete", "delete", json!({}));
            if !loaded {
                lock(&fixture.manager.sessions).remove(&id);
            }
            let target = new_id();
            let error = fixture.manager.fork(&id, &target, boundary).err().unwrap();
            assert_eq!(error.code, ErrorCode::Closed);
            assert_eq!(error.message, "the session is closed");
            assert!(!fixture.manager.path(&target).exists());
        }
    }

    #[test]
    fn fork_title_uses_current_metadata_and_stays_stable_after_renames() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let boundary = transcript(&source);
        record(
            &source,
            "meta",
            "meta",
            json!({"title":"Current title","client":"person"}),
        );
        let id = text(&source.info(), "id").to_owned();
        let target = new_id();
        let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(
            lock(&fork.inner)
                .state
                .view
                .meta
                .title
                .as_ref()
                .unwrap()
                .text,
            "Fork of Current title"
        );
        record(
            &fork,
            "meta",
            "meta",
            json!({"title":"Renamed fork","client":"person"}),
        );
        record(
            &source,
            "meta",
            "meta",
            json!({"title":"Renamed origin","client":"person"}),
        );
        fixture.manager.fork(&id, &target, boundary).unwrap();
        let origin = lock(&fork.inner).state.view.fork_origin.clone().unwrap();
        assert_eq!(origin.title, "Current title");
        assert_eq!(origin.fork_title, "Fork of Current title");
        assert_eq!(
            lock(&source.inner).state.view.fork_created[&target].title,
            "Fork of Current title"
        );
    }

    #[test]
    fn fork_receipt_sync_failure_keeps_target_and_retries_once() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let boundary = transcript(&source);
        let id = text(&source.info(), "id").to_owned();
        let target = new_id();
        lock(&source.inner).journal.fail_next_sync();
        assert!(fixture.manager.fork(&id, &target, boundary).is_err());
        assert!(fixture.manager.path(&target).is_file());
        let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(text(&fork.info(), "status"), "idle");
        assert_eq!(
            source
                .events()
                .iter()
                .filter(|event| text(event, "type") == ev_protocol::TYPE_FORK_CREATED)
                .count(),
            1
        );
        let mut config = (*fixture.manager.config).clone();
        fixture.manager.shutdown().unwrap();
        config.bugs = None;
        let reopened = Manager::open(config).unwrap();
        reopened.fork(&id, &target, boundary).unwrap();
        assert_eq!(
            reopened
                .get(&id)
                .unwrap()
                .events()
                .iter()
                .filter(|event| text(event, "type") == ev_protocol::TYPE_FORK_CREATED)
                .count(),
            1
        );
        reopened.shutdown().unwrap();
    }

    #[test]
    fn fork_retry_repairs_a_published_boundary_or_refuses_a_missing_origin() {
        let fixture = Fixture::new();
        for (provenance, proof) in [(false, true), (true, true), (true, false)] {
            let source = fixture.session();
            let boundary = transcript(&source);
            let id = text(&source.info(), "id").to_owned();
            let target = new_id();
            let original = source.events();
            let (mut events, _) = fork_events(&original, &target, boundary).unwrap();
            if provenance {
                let mut state = validate_history(&events).unwrap();
                branch_event(&mut events, &mut state, &json!(now()), ev_protocol::TYPE_FORK_ORIGIN, "fork_origin", json!({
                    "session":id,"seq":boundary,"title":"Original title","fork_title":"Fork of original title"
                })).unwrap();
            }
            if !proof {
                events[0]["session"]
                    .as_object_mut()
                    .unwrap()
                    .remove("fork_source_incarnation");
            }
            fixture
                .manager
                .publish_branch(&fixture.manager.branch_stage().unwrap().0, &target, &events)
                .unwrap();
            if !provenance {
                let error = fixture.manager.fork(&id, &target, boundary).err().unwrap();
                assert_eq!(error.code, ErrorCode::Conflict);
                assert_eq!(source.events(), original);
                continue;
            }
            if !proof {
                let expected = source.info()["incarnation"].as_str().unwrap().to_owned();
                assert!(
                    fixture
                        .manager
                        .fork_checked(&id, &target, boundary, Some(&expected))
                        .is_err()
                );
                fixture.manager.fork(&id, &target, boundary).unwrap();
                assert_eq!(source.events(), original);
                continue;
            }
            let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
            assert_eq!(fork.events(), events);
            assert_eq!(source.events().len(), original.len() + 1);
            assert_eq!(
                source.events().last().unwrap()["fork_created"]["title"],
                "Fork of original title"
            );
            let settled = source.events();
            fixture.manager.fork(&id, &target, boundary).unwrap();
            assert_eq!(source.events(), settled);
        }
    }

    #[test]
    fn fork_writes_branch_and_receipt_with_constant_syncs() {
        let fixture = Fixture::new();
        let mut syncs = Vec::new();
        for extra in [0, 20] {
            let source = fixture.session();
            let id = text(&source.info(), "id").to_owned();
            for n in 0..extra {
                record(&source, "future.contract", "future", json!({"n":n}));
            }
            let boundary = transcript(&source);
            let before = crate::journal::RECORD_SYNCS.with(std::cell::Cell::get);
            let fork = fixture.manager.fork(&id, &new_id(), boundary).unwrap();
            syncs.push(crate::journal::RECORD_SYNCS.with(std::cell::Cell::get) - before);
            let written: Vec<u8> = fork
                .events()
                .iter()
                .flat_map(|event| crate::journal::encode(event).unwrap())
                .collect();
            let path = fixture.manager.path(text(&fork.info(), "id"));
            assert_eq!(fs::read(path).unwrap(), written);
        }
        // the longer second source costs no more.
        assert_eq!(syncs, [2, 2]);
    }

    #[test]
    fn unmanaged_creation_can_explicitly_associate_without_owning_the_directory() {
        let fixture = Fixture::new();
        let project = ev_protocol::WorkProject {
            id: new_id(),
            name: "Research".into(),
            description: None,
            archived: false,
        };
        fixture
            .manager
            .work_projects()
            .unwrap()
            .put(project.clone(), None)
            .unwrap();
        let id = new_id();
        let cwd = fixture.root.to_str().unwrap();
        let session = fixture
            .manager
            .create_in_project(&id, cwd, Vec::new(), &settings(), &project.id)
            .unwrap();
        let header = session.events()[0]["session"].clone();
        assert_eq!(header["project_id"], project.id);
        assert_eq!(header["cwd"], cwd);
        assert!(!header["workspace"].is_object());
        assert!(!header["volume"].is_object());
        fixture
            .manager
            .work_projects()
            .unwrap()
            .remove(&project)
            .unwrap();
        assert!(Arc::ptr_eq(
            &session,
            &fixture
                .manager
                .create_in_project(&id, cwd, Vec::new(), &settings(), &project.id)
                .unwrap()
        ));
        assert!(
            fixture
                .manager
                .create(&id, cwd, Vec::new(), settings(), None)
                .is_err(),
            "retrying without the creation association must refuse"
        );
        assert!(
            fixture
                .manager
                .create_in_project(&id, cwd, Vec::new(), &settings(), &new_id())
                .is_err()
        );
        assert!(
            fixture
                .manager
                .create_in_project(&new_id(), cwd, Vec::new(), &settings(), &project.id)
                .is_err()
        );
        fixture
            .manager
            .archive(&id, "client", false, false)
            .unwrap();
        assert!(fixture.root.is_dir());
    }

    /// A project and whether a separate descriptor finds the catalog lease
    /// free; a test of lease order must not block on it.
    fn leased_project(fixture: &Fixture) -> (ev_protocol::WorkProject, impl Fn() -> bool + use<>) {
        let project = ev_protocol::WorkProject {
            id: new_id(),
            name: "Research".into(),
            description: None,
            archived: false,
        };
        fixture
            .manager
            .work_projects()
            .unwrap()
            .put(project.clone(), None)
            .unwrap();
        let lock = fixture
            .manager
            .state_directory()
            .unwrap()
            .join("project-catalog/catalog.lock");
        let free = move || match fs::File::open(&lock).unwrap().try_lock() {
            Ok(()) => true,
            Err(fs::TryLockError::WouldBlock) => false,
            Err(error) => panic!("{error:?}"),
        };
        (project, free)
    }

    #[test]
    fn project_archived_during_discovery_refuses_the_creation() {
        let fixture = Fixture::new();
        let (project, free) = leased_project(&fixture);
        let catalog = fixture.manager.work_projects().unwrap();
        crate::AFTER_DISCOVERY.set(Some(Box::new({
            let (catalog, project) = (catalog.clone(), project.clone());
            move || {
                // discovery runs without the lease other projects share.
                assert!(free(), "discovery held the catalog lease");
                let archived = ev_protocol::WorkProject {
                    archived: true,
                    ..project.clone()
                };
                catalog.put(archived, Some(&project)).unwrap();
            }
        })));
        let id = new_id();
        let cwd = fixture.root.to_str().unwrap();
        let refused =
            fixture
                .manager
                .create_in_project(&id, cwd, Vec::new(), &settings(), &project.id);
        assert!(crate::AFTER_DISCOVERY.take().is_none(), "discovery ran");
        let error = refused.err().expect("an archived project refuses");
        assert_eq!(error.code, ErrorCode::Invalid, "{error:?}");
        assert!(!fixture.manager.path(&id).exists());
        assert!(
            fixture
                .manager
                .create_in_project(&id, cwd, Vec::new(), &settings(), &project.id)
                .is_err()
        );
        assert!(!fixture.manager.path(&id).exists());
    }

    #[test]
    fn project_creation_holds_the_catalog_lease_through_its_first_record() {
        let fixture = Fixture::new();
        let (project, free) = leased_project(&fixture);
        let catalog = fixture.manager.work_projects().unwrap();
        let id = new_id();
        let (sender, archive) = std::sync::mpsc::channel();
        let mut queued = Some((catalog, project.clone(), id.clone()));
        crate::BEFORE_NOTE.set(Some(Box::new(move |noted: &str| {
            let Some((catalog, project, id)) = queued.take() else {
                return;
            };
            assert_eq!(noted, id);
            // the ordering proof: the first record is durable, and the
            // lease is still held.
            assert!(!free(), "the lease was released before the first record");
            // an archive queued now proceeds only after the create releases.
            sender
                .send(std::thread::spawn(move || {
                    let archived = ev_protocol::WorkProject {
                        archived: true,
                        ..project.clone()
                    };
                    catalog.put(archived, Some(&project)).unwrap();
                }))
                .unwrap();
        })));
        let cwd = fixture.root.to_str().unwrap();
        let created =
            fixture
                .manager
                .create_in_project(&id, cwd, Vec::new(), &settings(), &project.id);
        crate::BEFORE_NOTE.take();
        let session = created.unwrap();
        archive.recv().unwrap().join().unwrap();
        assert!(Arc::ptr_eq(
            &session,
            &fixture
                .manager
                .create_in_project(&id, cwd, Vec::new(), &settings(), &project.id)
                .unwrap()
        ));
        let other = new_id();
        assert!(
            fixture
                .manager
                .create_in_project(&other, cwd, Vec::new(), &settings(), &project.id)
                .is_err()
        );
        assert!(!fixture.manager.path(&other).exists());
    }

    #[test]
    fn project_move_refuses_missing_archived_and_child_targets() {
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
        {
            let mut description = json!({"id":new_id(),"cwd":fixture.root,"settings":settings()});
            description["parent"] = json!({"session":source_id,"machine":"mac","call":"c"});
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
            .unwrap()
            .0;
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
            .unwrap()
            .0;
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
        let (retry, _) = reopened.associate_project(&id, "c", request).unwrap();
        assert_eq!(retry.revision, 1);
        assert_eq!(retry.current_revision, 2);
        assert_eq!(retry.current_project_id, a.id);
        reopened.shutdown().unwrap();
    }

    #[test]
    fn child_fork_inherits_the_current_local_root_project() {
        let fixture = Fixture::new();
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
        let root = fixture
            .manager
            .create_general_in_project(&new_id(), Vec::new(), settings(), Some(&project.id))
            .unwrap();
        let child = fixture.child(&fixture.child(&root));
        let boundary = transcript(&child);
        let fork = fixture
            .manager
            .fork(&child.id(), &new_id(), boundary)
            .unwrap();
        assert_eq!(fork.info()["project_id"], project.id);
        assert!(fork.info()["parent"].is_null());
        assert!(child.info()["project_id"].is_null());
        let moved = ev_protocol::WorkProject {
            id: new_id(),
            name: "moved".into(),
            ..project.clone()
        };
        let catalog = fixture.manager.work_projects().unwrap();
        catalog.put(moved.clone(), None).unwrap();
        fixture
            .manager
            .associate_project(
                &root.id(),
                "owner",
                ev_protocol::ProjectAssociation {
                    request_id: new_id(),
                    expected_revision: 0,
                    project_id: moved.id.clone(),
                },
            )
            .unwrap();
        let fork = fixture
            .manager
            .fork(&child.id(), &new_id(), boundary)
            .unwrap();
        assert_eq!(fork.info()["project_id"], moved.id);
        assert_eq!(fork.info()["labels"], child.info()["labels"]);
        assert_eq!(
            fork.info()["labels"][0]["id"],
            format!("project:{}", project.id)
        );
        catalog.remove(&moved).unwrap();
        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        fixture.manager.shutdown().unwrap();
        let reopened = Manager::open(config).unwrap();
        let fork = reopened.fork(&child.id(), &new_id(), boundary).unwrap();
        assert_eq!(fork.info()["project_id"], moved.id);
        assert!(
            reopened.loaded(&root.id()).is_none(),
            "forking must not load the ancestor"
        );
        reopened.shutdown().unwrap();
    }

    #[test]
    fn child_forks_with_remote_missing_or_cyclic_ancestry_keep_source_labels() {
        let fixture = Fixture::new();
        let cycle = [new_id(), new_id()];
        let missing = new_id();
        let cases = [
            (
                new_id(),
                Parent {
                    session: missing.clone(),
                    machine: "remote".into(),
                    call: "c".into(),
                },
            ),
            (
                new_id(),
                Parent {
                    session: missing,
                    call: "c".into(),
                    ..Default::default()
                },
            ),
            (
                cycle[0].clone(),
                Parent {
                    session: cycle[1].clone(),
                    call: "c".into(),
                    ..Default::default()
                },
            ),
            (
                cycle[1].clone(),
                Parent {
                    session: cycle[0].clone(),
                    call: "c".into(),
                    ..Default::default()
                },
            ),
        ];
        let mut sources = Vec::new();
        for (id, parent) in cases {
            // legacy journals can outlive a parent or contain cyclic links.
            let child = fixture
                .manager
                .write_new(
                    &id,
                    json!({
                        "id":id, "cwd":fixture.root, "settings":settings(), "parent":parent,
                        "project_id":new_id(),
                    }),
                    Vec::new(),
                )
                .unwrap();
            let boundary = transcript(&child);
            fixture.manager.publish_loaded(&id, &child).unwrap();
            sources.push((child, boundary));
        }
        let nested = fixture.child(&sources[0].0);
        let boundary = transcript(&nested);
        sources.push((nested, boundary));
        for (child, boundary) in sources {
            let fork = fixture
                .manager
                .fork(&child.id(), &new_id(), boundary)
                .unwrap();
            let source = child.info();
            assert_ne!(
                source["labels"].as_array().unwrap().as_slice(),
                [] as [Value; 0]
            );
            assert_eq!(fork.info()["labels"], source["labels"]);
            assert_eq!(fork.info()["project_id"], source["project_id"]);
            assert!(fork.info()["parent"].is_null());
        }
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
                .create_general_in_project(&id, Vec::new(), settings(), None)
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
        let before_archive = source.events();
        fork.claim("owner").unwrap();
        fixture
            .manager
            .archive(&target, "owner", true, false)
            .unwrap();
        assert_eq!(fork.info()["status"], "closed");
        assert_eq!(
            source.events(),
            before_archive,
            "archiving a fork cannot change its source"
        );
        assert!(
            fixture.root.is_dir(),
            "the shared directory stays available"
        );
    }

    fn attachment_source(fixture: &Fixture) -> (Arc<Session>, u64, String) {
        let source = fixture.session();
        let (boundary, reference) = record_attachment(&source);
        (source, boundary, reference)
    }

    fn record_attachment(source: &Session) -> (u64, String) {
        let bytes = b"attachment";
        let reference = format!("{:x}", Sha256::digest(bytes));
        fs::create_dir(source.blob_directory()).unwrap();
        fs::write(source.blob_directory().join(&reference), bytes).unwrap();
        let input = new_id();
        record(
            source,
            "input",
            "input",
            json!({"id":input,"mode":"queue","text":"image"}),
        );
        record(source, "turn.start", "turn_start", json!({"id":"turn"}));
        record(
            source,
            "message",
            "message",
            json!({"role":"user","input":input,"text":"image","attachments":[{"ref":reference,"mime":"image/png","size":bytes.len(),"width":1,"height":1}]}),
        );
        let boundary = lock(&source.inner).state.last_seq;
        (boundary, reference)
    }

    const FORK_TEST_WAIT: Duration = Duration::from_secs(5);

    fn fork_test_task<T: Send + 'static>(
        run: impl FnOnce() -> T + Send + 'static,
    ) -> std::sync::mpsc::Receiver<T> {
        let (done, result) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = done.send(run());
        });
        result
    }

    type ForkHook = std::thread::LocalKey<std::cell::Cell<Option<Box<dyn FnOnce()>>>>;
    type HeldFork = (
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::SyncSender<()>,
        std::sync::mpsc::Receiver<Result<Arc<Session>>>,
    );

    fn hold_fork_copy(
        hook: &'static ForkHook,
        manager: Manager,
        source: String,
        target: String,
        boundary: u64,
    ) -> HeldFork {
        let (enter, entered) = std::sync::mpsc::sync_channel(1);
        let (release, resume) = std::sync::mpsc::sync_channel(1);
        let result = fork_test_task(move || {
            hook.set(Some(Box::new(move || {
                enter.send(()).unwrap();
                resume.recv_timeout(FORK_TEST_WAIT * 4).unwrap();
            })));
            manager.fork(&source, &target, boundary)
        });
        (entered, release, result)
    }

    #[test]
    fn fork_copy_allows_an_unrelated_dormant_load() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let dormant = fixture.session().id();
        assert_eq!(
            manager.unload_idle(Duration::ZERO).as_slice(),
            std::slice::from_ref(&dormant)
        );
        assert!(manager.loaded(&dormant).is_none());
        assert!(manager.path(&dormant).is_file());
        let warm = fixture.session();
        let warm_id = warm.id();
        let (source, boundary, reference) = attachment_source(&fixture);
        let (entered, release, fork) = hold_fork_copy(
            &BEFORE_BRANCH_BLOB_COPY,
            manager.clone(),
            source.id(),
            new_id(),
            boundary,
        );
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let warm_manager = manager.clone();
        let warmed = fork_test_task(move || warm_manager.get(&warm_id));
        let cold_manager = manager.clone();
        let dormant_id = dormant.clone();
        let loaded = fork_test_task(move || cold_manager.get(&dormant_id));
        let warm_result = warmed.recv_timeout(FORK_TEST_WAIT);
        let cold_result = loaded.recv_timeout(FORK_TEST_WAIT);
        let _ = release.send(());
        entry.unwrap();
        assert_eq!(
            fork.recv_timeout(FORK_TEST_WAIT)
                .unwrap()
                .unwrap()
                .blob(&reference)
                .unwrap(),
            b"attachment"
        );
        assert!(Arc::ptr_eq(&warm_result.unwrap().unwrap(), &warm));
        assert_eq!(
            cold_result
                .expect("unrelated dormant load waited for the fork copy")
                .unwrap()
                .id(),
            dormant
        );
    }

    fn has_fork_stages(manager: &Manager) -> bool {
        fs::read_dir(&manager.config.directory)
            .unwrap()
            .any(|entry| {
                entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".fork-")
            })
    }

    fn assert_no_fork_stages(manager: &Manager) {
        assert!(!has_fork_stages(manager));
    }

    #[test]
    fn shutdown_drains_private_fork_staging_before_reopen() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let (source, boundary, reference) = attachment_source(&fixture);
        let id = source.id();
        let target = new_id();
        let (entered, release, fork) = hold_fork_copy(
            &AFTER_BRANCH_BLOB_COPY,
            manager.clone(),
            id.clone(),
            target.clone(),
            boundary,
        );
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let stage_held = has_fork_stages(manager);
        let (draining, drain_started) = std::sync::mpsc::sync_channel(0);
        let shutdown_manager = manager.clone();
        let shutdown = fork_test_task(move || {
            BEFORE_FORK_STAGING_DRAIN.set(Some(Box::new(move || {
                draining.send(()).unwrap();
            })));
            let result = shutdown_manager.shutdown();
            (result, has_fork_stages(&shutdown_manager))
        });
        let drain = drain_started.recv_timeout(FORK_TEST_WAIT);
        let early = shutdown.recv_timeout(Duration::from_millis(250));
        let _ = release.send(());
        let waited = matches!(early, Err(std::sync::mpsc::RecvTimeoutError::Timeout));
        let finished = if waited {
            shutdown.recv_timeout(FORK_TEST_WAIT)
        } else {
            early
        };
        let forked = fork.recv_timeout(FORK_TEST_WAIT);
        // A lock-order regression must fail within the timeout instead of
        // calling shutdown again from Fixture::drop on the deadlocked manager.
        if matches!(finished, Err(std::sync::mpsc::RecvTimeoutError::Timeout))
            || matches!(forked, Err(std::sync::mpsc::RecvTimeoutError::Timeout))
        {
            std::mem::forget(fixture);
            panic!("fork and shutdown did not both finish after releasing the copy");
        }
        entry.unwrap();
        assert!(stage_held, "fork did not create a private stage");
        drain.unwrap();
        assert!(waited, "shutdown returned while a private stage was held");
        let (result, stage_at_shutdown_return) = finished.unwrap();
        result.unwrap();
        assert!(
            !stage_at_shutdown_return,
            "shutdown returned while a private stage was held"
        );
        let error = forked
            .unwrap()
            .err()
            .expect("shutdown allowed a fork to publish");
        assert_eq!(error.code, ErrorCode::Closed);
        assert!(!manager.path(&target).exists());
        assert!(
            !manager
                .config
                .directory
                .join(format!("{target}.blobs"))
                .exists()
        );
        assert_no_fork_stages(manager);
        assert!(
            !source
                .events()
                .iter()
                .any(|event| text(event, "type") == ev_protocol::TYPE_FORK_CREATED)
        );
        let mut config = (*manager.config).clone();
        config.bugs = None;
        let reopened = Manager::open(config).unwrap();
        let retry = reopened.fork(&id, &target, boundary).unwrap();
        assert_eq!(retry.blob(&reference).unwrap(), b"attachment");
        reopened.shutdown().unwrap();
    }

    #[test]
    fn fork_staging_rechecks_volume_reader_before_publication() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let id = new_id();
        let source = manager.create_volumes(
            json!({"id":id,"inputs":[],"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
            Vec::new(), false, &CancellationToken::new(), &|_| {},
        ).unwrap();
        let (boundary, reference) = record_attachment(&source);
        record(
            &source,
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":"done"}),
        );
        let handle = text(&lock(&source.inner).state.session["volume"], "handle").to_owned();
        let target = new_id();
        let (entered, release, fork) = hold_fork_copy(
            &AFTER_BRANCH_BLOB_COPY,
            manager.clone(),
            id.clone(),
            target.clone(),
            boundary,
        );
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let read_manager = manager.clone();
        let read = fork_test_task(move || {
            read_manager
                .volume_store()?
                .reader(&handle)
                .map_err(dirty_as_conflict)
        });
        let reader = read.recv_timeout(FORK_TEST_WAIT);
        let _ = release.send(());
        entry.unwrap();
        let reader = reader
            .expect("a volume reader could not enter during the private copy")
            .unwrap();
        let error = fork
            .recv_timeout(FORK_TEST_WAIT)
            .unwrap()
            .err()
            .expect("fork published while the volume reader was held");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.message,
            "the volume is being copied or exported; retry the fork"
        );
        assert!(!manager.path(&target).exists());
        assert!(
            !manager
                .config
                .directory
                .join(format!("{target}.blobs"))
                .exists()
        );
        assert!(
            !source
                .events()
                .iter()
                .any(|event| text(event, "type") == ev_protocol::TYPE_FORK_CREATED)
        );
        assert_no_fork_stages(manager);
        drop(reader);
        let retry = manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(retry.blob(&reference).unwrap(), b"attachment");
        assert_no_fork_stages(manager);
    }

    #[test]
    fn fork_staging_serializes_same_target_retry_and_uses_current_title() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let (source, boundary, reference) = attachment_source(&fixture);
        let target = new_id();
        let (entered, release, first) = hold_fork_copy(
            &AFTER_BRANCH_BLOB_COPY,
            manager.clone(),
            source.id(),
            target.clone(),
            boundary,
        );
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let slot_busy = manager.fork_staging.try_lock().is_err();
        let (enter, retry_entered) = std::sync::mpsc::sync_channel(1);
        let retry_manager = manager.clone();
        let retry_target = target.clone();
        let source_id = source.id();
        let retry = fork_test_task(move || {
            BEFORE_FORK_STAGING.set(Some(Box::new(move || {
                enter.send(FORK_CAPTURES.get()).unwrap();
            })));
            let result = retry_manager.fork(&source_id, &retry_target, boundary);
            (result, FORK_CAPTURES.get())
        });
        let captures_before_wait = retry_entered.recv_timeout(FORK_TEST_WAIT);
        record(
            &source,
            "meta",
            "meta",
            json!({"title":"Renamed during staging","client":"person"}),
        );
        let _ = release.send(());
        entry.unwrap();
        assert!(slot_busy);
        let first = first.recv_timeout(FORK_TEST_WAIT).unwrap().unwrap();
        let (retry, captures) = retry.recv_timeout(FORK_TEST_WAIT).unwrap();
        assert_eq!(captures_before_wait.unwrap(), 0);
        assert_eq!(captures, 0);
        let retry = retry.unwrap();
        assert!(Arc::ptr_eq(&first, &retry));
        assert_eq!(retry.id(), target);
        assert_eq!(retry.blob(&reference).unwrap(), b"attachment");
        assert_eq!(
            retry.events().last().unwrap()["fork_origin"]["title"],
            "Renamed during staging"
        );
        assert_eq!(
            source
                .events()
                .iter()
                .filter(|event| { text(event, "type") == ev_protocol::TYPE_FORK_CREATED })
                .count(),
            1
        );
        assert_no_fork_stages(manager);
    }

    #[test]
    fn fork_staging_rejects_a_recreated_source() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let (source, boundary, _) = attachment_source(&fixture);
        let id = source.id();
        let target = new_id();
        let (entered, release, fork) = hold_fork_copy(
            &AFTER_BRANCH_BLOB_COPY,
            manager.clone(),
            id.clone(),
            target.clone(),
            boundary,
        );
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let mutate_manager = manager.clone();
        let cwd = fixture.root.to_str().unwrap().to_owned();
        let mutate = fork_test_task(move || -> Result<_> {
            mutate_manager.archive(&id, "owner", true, false)?;
            mutate_manager.delete(&id)?;
            mutate_manager.create(&id, &cwd, Vec::new(), settings(), None)
        });
        let replacement = mutate.recv_timeout(FORK_TEST_WAIT);
        let _ = release.send(());
        entry.unwrap();
        let replacement = replacement.unwrap().unwrap();
        assert_ne!(
            replacement.info()["incarnation"],
            source.info()["incarnation"]
        );
        let error = fork.recv_timeout(FORK_TEST_WAIT).unwrap().err().unwrap();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.message,
            "fork source changed during attachment staging"
        );
        assert!(!manager.path(&target).exists());
        assert!(
            !manager
                .config
                .directory
                .join(format!("{target}.blobs"))
                .exists()
        );
        assert_no_fork_stages(manager);
    }

    #[test]
    fn fork_staging_reports_source_deletion_when_copy_fails() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let (source, boundary, reference) = attachment_source(&fixture);
        let id = source.id();
        let target = new_id();
        let (entered, release, fork) = hold_fork_copy(
            &BEFORE_BRANCH_BLOB_COPY,
            manager.clone(),
            id.clone(),
            target.clone(),
            boundary,
        );
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let delete_manager = manager.clone();
        let delete = fork_test_task(move || {
            delete_manager.archive(&id, "owner", true, false)?;
            delete_manager.delete(&id)
        });
        let deleted = delete.recv_timeout(FORK_TEST_WAIT);
        let _ = release.send(());
        entry.unwrap();
        deleted.unwrap().unwrap();
        assert!(!source.blob_directory().join(reference).exists());
        let error = fork.recv_timeout(FORK_TEST_WAIT).unwrap().err().unwrap();
        assert_eq!(error.code, ErrorCode::NotFound, "{error}");
        assert!(!manager.path(&target).exists());
        assert_no_fork_stages(manager);
    }

    fn legacy_journal(bytes: &[u8]) -> Vec<u8> {
        let (header, tail) = bytes.split_at(bytes.iter().position(|&byte| byte == b'\n').unwrap());
        let mut header: Value = serde_json::from_slice(header).unwrap();
        header["session"]
            .as_object_mut()
            .unwrap()
            .remove("incarnation");
        [header.to_string().as_bytes(), tail].concat()
    }

    #[test]
    fn legacy_attachment_fork_keeps_existing_retry_semantics() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let (source, boundary, reference) = attachment_source(&fixture);
        let id = source.id();
        drop(source);
        lock(&manager.sessions).remove(&id);
        let path = manager.path(&id);
        fs::write(&path, legacy_journal(&fs::read(&path).unwrap())).unwrap();
        let target = new_id();
        let first = manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(first.blob(&reference).unwrap(), b"attachment");
        assert!(
            first.events()[0]["session"]
                .get("fork_source_incarnation")
                .is_none()
        );
        assert!(Arc::ptr_eq(
            &first,
            &manager.fork(&id, &target, boundary).unwrap()
        ));
        assert_no_fork_stages(manager);
    }

    #[test]
    fn fork_staging_leaves_a_competing_target_intact() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let (source, boundary, _) = attachment_source(&fixture);
        let target = new_id();
        let (entered, release, fork) = hold_fork_copy(
            &AFTER_BRANCH_BLOB_COPY,
            manager.clone(),
            source.id(),
            target.clone(),
            boundary,
        );
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let compete_manager = manager.clone();
        let compete_target = target.clone();
        let cwd = fixture.root.clone();
        let competing = fork_test_task(move || {
            let session = compete_manager.create(
                &compete_target,
                cwd.to_str().unwrap(),
                Vec::new(),
                settings(),
                None,
            )?;
            Ok::<_, SessionError>((fs::read(compete_manager.path(&compete_target))?, session))
        });
        let published = competing.recv_timeout(FORK_TEST_WAIT);
        let _ = release.send(());
        entry.unwrap();
        let (journal, competing) = published.unwrap().unwrap();
        let error = fork.recv_timeout(FORK_TEST_WAIT).unwrap().err().unwrap();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(error.message, "target belongs to a different request");
        assert_eq!(fs::read(manager.path(&target)).unwrap(), journal);
        assert!(!competing.blob_directory().exists());
        assert_no_fork_stages(manager);
    }

    #[test]
    fn fork_staging_error_yields_to_a_durable_matching_target() {
        let fixture = Fixture::new();
        let manager = &fixture.manager;
        let (source, boundary, reference) = attachment_source(&fixture);
        let target = new_id();
        let first = manager.fork(&source.id(), &target, boundary).unwrap();
        let incarnation = first.info()["incarnation"].clone();
        drop(first);
        assert_eq!(
            manager.unload_idle(Duration::ZERO).as_slice(),
            std::slice::from_ref(&target)
        );
        // Make the already synced journal visible only at the final target check.
        let journal = manager.path(&target);
        let kept = fixture.root.join("kept-fork");
        fs::rename(&journal, &kept).unwrap();
        let (enter, entered) = std::sync::mpsc::sync_channel(1);
        let (release, resume) = std::sync::mpsc::sync_channel(1);
        let retry_manager = manager.clone();
        let id = source.id();
        let retry = fork_test_task(move || {
            FAIL_BRANCH_BLOB_DIR_SYNC.set(true);
            AFTER_BRANCH_BLOB_COPY.set(Some(Box::new(move || {
                assert!(!FAIL_BRANCH_BLOB_DIR_SYNC.get());
                enter.send(()).unwrap();
                resume.recv_timeout(FORK_TEST_WAIT * 4).unwrap();
            })));
            retry_manager.fork(&id, &target, boundary)
        });
        let entry = entered.recv_timeout(FORK_TEST_WAIT);
        let restored = fs::rename(kept, journal);
        let _ = release.send(());
        entry.unwrap();
        restored.unwrap();
        let retry = retry.recv_timeout(FORK_TEST_WAIT).unwrap().unwrap();
        assert_eq!(retry.info()["incarnation"], incarnation);
        assert_eq!(retry.blob(&reference).unwrap(), b"attachment");
        assert_eq!(
            source
                .events()
                .iter()
                .filter(|event| { text(event, "type") == ev_protocol::TYPE_FORK_CREATED })
                .count(),
            1
        );
        assert_no_fork_stages(manager);
    }

    #[test]
    fn fork_copies_large_attachment() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let id = text(&source.info(), "id").to_owned();
        let bytes = vec![42_u8; (8 << 20) + 1];
        let reference = format!("{:x}", Sha256::digest(&bytes));
        fs::create_dir_all(source.blob_directory()).unwrap();
        fs::write(source.blob_directory().join(&reference), &bytes).unwrap();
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
            json!({"role":"user","input":input,"text":"image","attachments":[{"ref":reference,"mime":"image/png","size":bytes.len(),"width":1,"height":1}]}),
        );
        let boundary = lock(&source.inner).state.last_seq;
        let fork = fixture.manager.fork(&id, &new_id(), boundary).unwrap();
        assert_eq!(fork.blob(&reference).unwrap(), bytes);
    }

    #[test]
    fn fork_syncs_attachment_directory_once_and_retries_after_sync_failure() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let id = source.id();
        let values = [b"first".as_slice(), b"second", b""];
        fs::create_dir_all(source.blob_directory()).unwrap();
        let mut attachments = Vec::new();
        let mut refs = Vec::new();
        for bytes in values {
            let reference = format!("{:x}", Sha256::digest(bytes));
            fs::write(source.blob_directory().join(&reference), bytes).unwrap();
            attachments.push(
                json!({"ref":reference,"mime":"image/png","size":bytes.len(),"width":1,"height":1}),
            );
            refs.push(reference);
        }
        attachments.push(attachments[0].clone());
        let input = new_id();
        record(
            &source,
            "input",
            "input",
            json!({"id":input,"mode":"queue","text":"images"}),
        );
        record(&source, "turn.start", "turn_start", json!({"id":"turn"}));
        record(
            &source,
            "message",
            "message",
            json!({"role":"user","input":input,"text":"images","attachments":attachments}),
        );
        let boundary = lock(&source.inner).state.last_seq;
        let original = source.events();
        let target = new_id();
        FAIL_BRANCH_BLOB_DIR_SYNC.with(|fail| fail.set(true));
        assert!(fixture.manager.fork(&id, &target, boundary).is_err());
        assert_eq!(source.events(), original);
        assert!(!fixture.manager.path(&target).exists());
        assert!(
            !fixture
                .manager
                .config
                .directory
                .join(format!("{target}.blobs"))
                .exists()
        );
        assert!(
            !fs::read_dir(&fixture.manager.config.directory)
                .unwrap()
                .any(|entry| entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".fork-"))
        );

        BRANCH_BLOB_DIR_SYNCS.with(|syncs| syncs.set(0));
        let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(BRANCH_BLOB_DIR_SYNCS.with(std::cell::Cell::get), 1);
        assert_eq!(
            fs::read_dir(fork.blob_directory()).unwrap().count(),
            values.len()
        );
        for (reference, bytes) in refs.iter().zip(values) {
            assert_eq!(fork.blob(reference).unwrap(), bytes);
        }
        let mut config = (*fixture.manager.config).clone();
        fixture.manager.shutdown().unwrap();
        config.bugs = None;
        let reopened = Manager::open(config).unwrap();
        let fork = reopened.fork(&id, &target, boundary).unwrap();
        for (reference, bytes) in refs.iter().zip(values) {
            assert_eq!(fork.blob(reference).unwrap(), bytes);
        }
        assert_eq!(
            reopened
                .get(&id)
                .unwrap()
                .events()
                .iter()
                .filter(|event| text(event, "type") == ev_protocol::TYPE_FORK_CREATED)
                .count(),
            1
        );
        reopened.shutdown().unwrap();
    }

    #[test]
    fn fork_without_attachments_does_not_sync_a_blob_directory() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let boundary = transcript(&source);
        BRANCH_BLOB_DIR_SYNCS.with(|syncs| syncs.set(0));
        let fork = fixture
            .manager
            .fork(&source.id(), &new_id(), boundary)
            .unwrap();
        assert_eq!(BRANCH_BLOB_DIR_SYNCS.with(std::cell::Cell::get), 0);
        assert!(!fork.blob_directory().exists());
    }

    #[test]
    fn missing_first_blob_is_reported_before_destination_setup() {
        let fixture = Fixture::new();
        let stage = fixture.root.join("stage");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("blobs"), b"not a directory").unwrap();
        let events = [json!({"message":{"attachments":[{"ref":"a".repeat(64)}]}})];
        let error = fixture
            .manager
            .copy_branch_blobs(&new_id(), &stage, &branch_blob_references(&events))
            .unwrap_err();
        assert_eq!(error.code, crate::ErrorCode::Invalid);
        assert!(error.message.contains("the source lost attachment"));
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
    fn a_general_create_does_not_block_an_unrelated_dormant_load() {
        use std::sync::mpsc;
        use std::time::Duration;

        let fixture = Fixture::new();
        let dormant = fixture.session().id();
        assert_eq!(
            fixture.manager.unload_idle(Duration::ZERO).as_slice(),
            std::slice::from_ref(&dormant)
        );
        let general = new_id();
        std::thread::scope(|scope| {
            let (entered_tx, entered) = mpsc::sync_channel(0);
            let (resume, resume_rx) = mpsc::channel();
            let manager = &fixture.manager;
            let create = scope.spawn(move || {
                let expected = general.clone();
                crate::BEFORE_NOTE.set(Some(Box::new(move |id| {
                    assert_eq!(id, expected);
                    entered_tx.send(()).unwrap();
                    resume_rx.recv().unwrap();
                })));
                manager
                    .create_general_in_project(&general, Vec::new(), settings(), None)
                    .unwrap()
            });
            entered.recv().unwrap();

            let (loaded_tx, loaded) = mpsc::channel();
            let load = scope.spawn(move || {
                let result = manager.get(&dormant).map(|session| session.id());
                loaded_tx.send(result).unwrap();
                dormant
            });
            let before_release = loaded.recv_timeout(Duration::from_secs(2));
            resume.send(()).unwrap();
            assert_eq!(create.join().unwrap().info()["general"], true);
            let dormant = load.join().unwrap();
            assert_eq!(
                before_release
                    .expect("unrelated dormant load waited for General publication")
                    .unwrap(),
                dormant
            );
        });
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
            .create_general_in_project(&id, Vec::new(), settings(), None)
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
                .create_general_in_project(&id, Vec::new(), settings(), None)
                .unwrap()
        ));
        let other = fixture.session();
        assert!(
            fixture
                .manager
                .create_general_in_project(text(&other.info(), "id"), Vec::new(), settings(), None)
                .is_err()
        );
    }

    #[test]
    fn general_creation_refuses_a_fork_id() {
        let fixture = Fixture::new();
        let source = fixture
            .manager
            .create_general_in_project(&new_id(), Vec::new(), settings(), None)
            .unwrap();
        let boundary = transcript(&source);
        let target = new_id();
        fixture
            .manager
            .fork(&source.id(), &target, boundary)
            .unwrap();
        let error = fixture
            .manager
            .create_general_in_project(&target, Vec::new(), settings(), None)
            .err()
            .expect("fork must not match general creation");
        assert_eq!(error.code, ErrorCode::Conflict);
    }

    #[test]
    fn unavailable_provider_retry_matches_original_settings() {
        let fixture = Fixture::new();
        let mut initial = settings();
        initial.effort = "medium".into();
        let session = fixture
            .manager
            .create(
                &new_id(),
                fixture.root.to_str().unwrap(),
                Vec::new(),
                initial,
                None,
            )
            .unwrap();
        session
            .configure(
                "owner",
                crate::Change {
                    provider: "other".into(),
                    model: "new-model".into(),
                    effort: "high".into(),
                },
            )
            .unwrap();
        fixture
            .manager
            .archive(&session.id(), "owner", true, false)
            .unwrap();
        let request = ev_protocol::CreateSession {
            id: session.id(),
            cwd: fixture.root.to_string_lossy().into_owned(),
            provider: "codex".into(),
            model: "test-model".into(),
            effort: "medium".into(),
            ..Default::default()
        };
        assert!(
            fixture
                .manager
                .existing_create(&request, &request.cwd)
                .unwrap()
                .is_some()
        );
        for (field, bad) in [
            ("provider", "unknown"),
            ("model", "bad-model"),
            ("effort", "bad-effort"),
        ] {
            let mut changed = request.clone();
            match field {
                "provider" => changed.provider = bad.into(),
                "model" => changed.model = bad.into(),
                _ => changed.effort = bad.into(),
            }
            let error = fixture
                .manager
                .existing_create(&changed, &request.cwd)
                .err()
                .expect("changed creation settings must conflict");
            assert_eq!(error.code, ErrorCode::Conflict, "{field}");
        }
    }

    #[test]
    fn unavailable_provider_retry_does_not_guess_missing_legacy_settings() {
        let fixture = Fixture::new();
        let id = new_id();
        fixture
            .manager
            .create_raw(
                json!({"id":id,"cwd":fixture.root,"settings":{"permissions":"ask"}}),
                Vec::new(),
            )
            .unwrap();
        let mut request = ev_protocol::CreateSession {
            id,
            cwd: fixture.root.to_string_lossy().into_owned(),
            ..Default::default()
        };
        assert!(
            fixture
                .manager
                .existing_create(&request, &request.cwd)
                .unwrap()
                .is_some()
        );
        request.provider = "codex".into();
        let error = fixture
            .manager
            .existing_create(&request, &request.cwd)
            .err()
            .expect("missing legacy settings cannot establish a match");
        assert_eq!(error.code, ErrorCode::Conflict);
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
                .create_general_in_project(&new_id(), Vec::new(), settings(), None)
                .is_err()
        );
        assert!(fs::read_dir(target).unwrap().next().is_none());
    }

    #[test]
    fn archive_checks_again_at_the_close_fence() {
        let fixture = Fixture::new();
        let session = fixture.session();
        let archive = ArchiveRequest {
            expected_turn: Some(text(&session.info(), "turn").to_owned()),
            review: Some(json!({"summary":"stale confirmation"})),
            ..ArchiveRequest::default()
        };
        assert_eq!(archive.expected_turn.as_deref(), Some(""));
        session.preflight_subagent_close().unwrap();
        // a turn is admitted after preflight, before archive takes the owner lock.
        record(
            &session,
            "turn.start",
            "turn_start",
            json!({"id":"new-turn"}),
        );
        let error = session
            .close_archived("owner", Some(archive), || {})
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::ArchiveTurnMismatch);
        let owner = lock(&session.inner);
        assert!(!owner.closing);
        assert!(!owner.stopping);
        assert!(!owner.state.closed);
        assert!(owner.state.archive.is_none());
        assert!(owner.state.review.is_none());
        assert_eq!(owner.state.turn.as_deref(), Some("new-turn"));
    }

    #[test]
    fn a_stale_archive_retry_does_not_drain_a_closed_session() {
        let fixture = Fixture::new();
        let session = fixture.session();
        let archive = ArchiveRequest {
            expected_turn: Some(String::new()),
            ..ArchiveRequest::default()
        };
        fixture
            .manager
            .archive_loaded(&session, "owner", archive, |closed| {
                assert!(closed.is_closed());
                assert!(Arc::ptr_eq(closed, &session));
            })
            .unwrap();
        for (request, expected_error) in [
            (
                ArchiveRequest {
                    expected_turn: Some("different-turn".into()),
                    ..ArchiveRequest::default()
                },
                ErrorCode::ArchiveTurnMismatch,
            ),
            (
                ArchiveRequest {
                    expected_incarnation: Some("previous-life".into()),
                    ..ArchiveRequest::default()
                },
                ErrorCode::ArchiveIncarnationMismatch,
            ),
        ] {
            let error = fixture
                .manager
                .archive_loaded(&session, "owner", request, |_| {
                    panic!("a stale archive must not drain terminals");
                })
                .unwrap_err();
            assert_eq!(error.code, expected_error);
        }
    }

    #[test]
    fn pending_archive_review_requires_the_matching_request() {
        let fixture = Fixture::new();
        let session = fixture.session();
        let review = json!({"summary":"approved","labels":[" Rust "]});
        let request = |review| ArchiveRequest {
            review,
            expected_turn: Some(String::new()),
            ..ArchiveRequest::default()
        };
        let archive = |client, review| {
            fixture
                .manager
                .archive_loaded(&session, client, request(review), |_| {
                    assert!(session.is_closed());
                })
        };
        let seq = session.last_seq();
        lock(&session.inner).journal.fail_next_sync();
        assert_eq!(
            archive("owner", Some(review.clone())).unwrap_err().code,
            ErrorCode::Unavailable
        );
        for (client, candidate) in [
            ("other", Some(review.clone())),
            ("owner", None),
            ("owner", Some(json!({"summary":"different"}))),
        ] {
            assert_eq!(
                archive(client, candidate).unwrap_err().code,
                ErrorCode::Invalid
            );
            assert_eq!(session.last_seq(), seq);
            assert!(!session.is_closed());
        }
        archive(
            "owner",
            Some(json!({"summary":"approved","labels":["rust"]})),
        )
        .unwrap();
        assert_eq!(session.info()["archive"]["complete"], true);
        assert_eq!(session.info()["review"]["labels"], json!(["rust"]));
        assert_eq!(session.last_seq(), seq + 3);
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
        let review = json!({"summary":"finished","labels":[" Rust ","rust","Journal"]});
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
    fn deletion_requires_root_release_ack_and_removes_journal_last() {
        let fixture = Fixture::new();
        let parent = fixture.session();
        let parent_id = text(&parent.info(), "id").to_owned();
        let call = "subagent-call";
        let child_id = ev_protocol::child_id(&parent_id, call);
        {
            let mut owner = lock(&parent.inner);
            parent
                .append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    json!({
                        "action":"start","child":child_id,"call":call,"task":"task",
                        "permissions":"full-access","status":"starting","tree_budget":true
                    }),
                    AppendClass::Normal,
                )
                .unwrap();
        }
        parent
            .reserve_subagent_intent(
                ev_protocol::peer::PeerAddress {
                    session: child_id.clone(),
                    machine: String::new(),
                },
                call,
                &AtomicBool::new(false),
            )
            .unwrap()
            .unwrap();
        let child = fixture
            .manager
            .create(
                &child_id,
                fixture.root.to_str().unwrap(),
                Vec::new(),
                settings(),
                Some(Parent {
                    session: parent_id.clone(),
                    call: call.into(),
                    ..Default::default()
                }),
            )
            .unwrap();
        {
            let mut owner = lock(&child.inner);
            child.append(&mut owner,"input","input",json!({"id":crate::delegation::derive(&format!("{child_id}/task")),"text":"task","mode":"queue"}),AppendClass::Normal).unwrap();
        }
        child.close("owner").unwrap();
        // closed accepted input is terminal proof, not mere parent closure.
        // deletion obtains and journals the root acknowledgement even while
        // the parent remains open.
        fixture.manager.delete(&child_id).unwrap();
        assert_eq!(parent.subagent_budget_snapshot().unwrap().active(), 0);
        {
            let mut owner = lock(&parent.inner);
            parent
                .append(
                    &mut owner,
                    "delegation",
                    "delegation",
                    json!({"action":"update","child":child_id,"status":"interrupted"}),
                    AppendClass::Normal,
                )
                .unwrap();
        }
        parent.close("owner").unwrap();
        fixture.manager.delete(&parent_id).unwrap();
    }

    #[test]
    fn recovered_delete_checks_its_tombstone_under_the_fence() {
        for replace in [false, true] {
            let fixture = Fixture::new();
            let original = fixture.session();
            let id = original.id();
            original.close("owner").unwrap();
            record(&original, "delete", "delete", json!({}));
            fixture.manager.shutdown().unwrap();
            let mut config = (*fixture.manager.config).clone();
            config.bugs = None;
            let manager = Manager::open(config.clone()).unwrap();
            let result = manager.delete_with(&id, |stale| {
                // Model another delete finishing after this one opened the
                // tombstone but before it acquired the manager fence.
                lock(&stale.inner).journal.close().unwrap();
                manager.delete(&id).unwrap();
                if replace {
                    manager
                        .create(
                            &id,
                            fixture.root.to_str().unwrap(),
                            vec![],
                            settings(),
                            None,
                        )
                        .unwrap();
                }
            });
            if replace {
                assert_eq!(result.unwrap_err().code, ErrorCode::Conflict);
            } else {
                result.unwrap();
            }
            manager.shutdown().unwrap();
            let reopened = Manager::open(config).unwrap();
            if replace {
                assert!(!reopened.get(&id).unwrap().is_closed());
            } else {
                assert!(!reopened.path(&id).exists());
            }
            reopened.shutdown().unwrap();
        }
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
}

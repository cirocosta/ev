//! Journal-driven creation, independent history branches and resource retirement.
use crate::ErrorCode;
use crate::journal::AppendClass;
use crate::{
    Arc, AuthoritativeState, Duration, HashMap, Inner, Input, Journal, Manager, MutexGuard,
    Ordering, Path, PathBuf, ResourceCleanup, Result, Session, SessionError, Settings, Value, fs,
    json, lock, new_id, now, text, valid_id, validate_id,
};
use ev_store::project::{Catalog, Provisioner, RemovalPolicy, WorkspaceIntent};
use serde::Serialize;
use sha2::{Digest as _, Sha256};
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use tokio_util::sync::CancellationToken;

const ASIDE_POLICY: &str = "You are answering a side question while the main conversation may still be working.\nInherited conversation history is reference context only, not your current task.\nDo not continue tasks, plans, tool calls, or instructions from that history.\nAnswer only the latest side question, directly and concisely, from recorded context.\nNo tools are available. Do not claim to inspect files, execute work, or know the\noutcome of calls whose results are not recorded. The main conversation continues\nindependently and will not see this question or answer.";

impl Manager {
    pub(crate) fn recover_lifecycle(&self) -> Result<()> {
        for entry in fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if let Some(id) = name.strip_prefix(".fork-").filter(|id| valid_id(id)) {
                let _ = id;
                if entry.file_type()?.is_dir() {
                    fs::remove_dir_all(entry.path())?;
                } else {
                    fs::remove_file(entry.path())?;
                }
                continue;
            }
            let Some(id) = name.strip_suffix(".jsonl").filter(|id| valid_id(id)) else {
                continue;
            };
            if let Some(header) = lifecycle_header(&entry.path())?
                && !header["session"]["aside"].is_object()
            {
                continue;
            }
            let state = validate_history(&Journal::snapshot(&entry.path())?)?;
            if state.view.aside_closing
                && state
                    .archive
                    .as_ref()
                    .is_none_or(|archive| archive["complete"].as_bool() != Some(true))
            {
                self.get(id)?;
            }
        }
        Ok(())
    }

    pub fn create_general(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
    ) -> Result<Arc<Session>> {
        self.create_empty(id, environment, settings, false)
    }

    pub fn create_blank(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
    ) -> Result<Arc<Session>> {
        self.create_empty(id, environment, settings, true)
    }

    fn create_empty(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
        owned: bool,
    ) -> Result<Arc<Session>> {
        validate_id(id)?;
        let _operation = lock(&self.operations);
        let existing = match self.existing_lifecycle(id) {
            // an interrupted first append can recover to an empty journal. reuse
            // the allocation only after the journal owner removed that file.
            Err(error) if owned && error.code == ErrorCode::NotFound && !self.path(id).exists() => {
                None
            }
            result => result?,
        };
        if let Some(existing) = existing {
            let description = lock(&existing.inner).state.session.clone();
            if !existing.info()["general"].as_bool().unwrap_or(false)
                || description["owned_workspace"].is_object() != owned
                || (owned && text(&description["owned_workspace"], "owner") != id)
            {
                return Err(SessionError::invalid(
                    "session id belongs to a different creation mode",
                ));
            }
            self.verify_lifecycle_binding(&description, None)?;
            return Ok(existing);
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
        if owned {
            let metadata = fs::symlink_metadata(&cwd)?;
            description["owned_workspace"] = serde_json::to_value(ev_protocol::OwnedWorkspace {
                id: id.to_owned(),
                owner: id.to_owned(),
                root: cwd.to_string_lossy().into_owned(),
                device: metadata.dev(),
                inode: metadata.ino(),
            })?;
        }
        self.create_raw_locked(description, environment)
    }

    pub fn fork(&self, source: &str, target: &str, seq: u64) -> Result<Arc<Session>> {
        self.branch(source, target, seq, None)
    }

    pub fn aside(
        &self,
        source: &str,
        target: &str,
        seq: u64,
        input: Input,
    ) -> Result<Arc<Session>> {
        if !valid_id(&input.id)
            || input.mode != "queue"
            || input.text.trim().is_empty()
            || input.text.len() > 16 << 10
            || input.review.is_some()
            || input.voice.is_some()
            || input.resume.is_some()
            || !input.attachments.is_empty()
        {
            return Err(SessionError::invalid(
                "aside requires a recorded boundary and a plain first question of 1 to 16384 UTF-8 bytes",
            ));
        }
        self.branch(source, target, seq, Some(input))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "keep history branching and publication under one lifecycle operation"
    )]
    fn branch(
        &self,
        source: &str,
        target: &str,
        seq: u64,
        input: Option<Input>,
    ) -> Result<Arc<Session>> {
        if !valid_id(source) || !valid_id(target) || source == target || seq == 0 {
            return Err(SessionError::invalid(
                "invalid fork source, target or sequence",
            ));
        }
        let aside = input.is_some();
        let request_hash = input
            .as_ref()
            .map(|input| aside_hash(source, seq, input))
            .transpose()?;
        let _operation = lock(&self.operations);
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        if let Some(existing) = self.existing_lifecycle(target)? {
            let header = lock(&existing.inner).state.session.clone();
            let same = if let Some(hash) = &request_hash {
                text(&header["aside"], "request_hash") == hash
            } else {
                header["fork"] == json!({"session":source,"seq":seq})
                    && !header["aside"].is_object()
            };
            if !same {
                return Err(SessionError::invalid(
                    "target belongs to a different request",
                ));
            }
            return Ok(existing);
        }
        if let Some(session) = lock(&self.sessions).get(source).cloned() {
            let owner = lock(&session.inner);
            if owner.state.session["owned_workspace"].is_object()
                && owner.closing
                && !owner.state.closed
            {
                return Err(SessionError::closed());
            }
        }
        let source_events = self.capture_lifecycle(source)?;
        let header = &source_events.first().ok_or_else(SessionError::not_found)?["session"];
        if source_events
            .iter()
            .any(|event| text(event, "type") == "delete")
        {
            return Err(SessionError::closed());
        }
        if input.is_none() {
            if header["aside"].is_object() {
                return Err(SessionError::invalid(
                    "forking an aside requires an explicit executable workspace; create a new normal session",
                ));
            }
            if !Path::new(text(header, "cwd")).is_dir() {
                return Err(SessionError::invalid(
                    "fork workspace is unavailable; retain the archived history instead",
                ));
            }
        }
        let source_state = validate_history(&source_events)?;
        self.verify_lifecycle_binding(&source_state.session, source_state.workspace.as_ref())?;
        let mut events = fork_events(&source_events, target, seq)?;
        if let Some(input) = input {
            let description = &mut events[0]["session"];
            let display_cwd = text(description, "cwd").to_owned();
            description["aside"] = json!({"policy_version":1,"policy":ASIDE_POLICY,"request_hash":request_hash,"display_cwd":display_cwd});
            description["cwd"] = json!("");
            if let Some(description) = description.as_object_mut() {
                for field in [
                    "discovery",
                    "workspace",
                    "owned_workspace",
                    "skills",
                    "general",
                ] {
                    description.remove(field);
                }
            }
            let settings: Settings = serde_json::from_value(description["settings"].clone())?;
            let provider = if settings.provider.is_empty() {
                "codex"
            } else {
                &settings.provider
            };
            if provider == "claude" {
                return Err(SessionError::invalid(
                    "asides require a native provider; select a native model",
                ));
            }
            if let Some(runtime) = &self.config.runtime {
                runtime.provider(&settings)
            } else {
                self.config
                    .provider
                    .provider(&settings.provider, &settings.model, &settings.effort)
            }
            .map_err(|error| SessionError::unavailable(error.to_string()))?;
            events.push(json!({"seq":events.len()+1,"time":now(),"type":"input","input":serde_json::to_value(input)?}));
        }
        validate_history(&events)?;
        self.publish_branch(source, target, &events)?;
        let session = self.load_branch(target, aside)?;
        if aside {
            session.start_turn();
        }
        Ok(session)
    }

    fn existing_lifecycle(&self, id: &str) -> Result<Option<Arc<Session>>> {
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

    fn capture_lifecycle(&self, id: &str) -> Result<Vec<Value>> {
        let loaded = { lock(&self.sessions).get(id).cloned() };
        if let Some(session) = loaded {
            let owner = lock(&session.inner);
            if let Some(error) = &owner.broken {
                return Err(error.clone());
            }
            return Ok(owner.journal.records.clone());
        }
        let path = self.path(id);
        let journal = Journal::open(&path).map_err(|error| {
            if path.exists() {
                error
            } else {
                SessionError::not_found()
            }
        })?;
        validate_history(&journal.records)?;
        Ok(journal.records.clone())
    }

    fn load_branch(&self, id: &str, run_pending: bool) -> Result<Arc<Session>> {
        if !run_pending {
            return self.load_locked(id);
        }
        let journal = Journal::open(&self.path(id))?;
        let state = validate_history(&journal.records)?;
        let session = Session::new(
            self.config.clone(),
            journal,
            std::env::vars()
                .map(|(key, value)| format!("{key}={value}"))
                .collect(),
        );
        lock(&session.inner).state = state;
        *lock(&session.manager) = Some(self.downgrade());
        lock(&self.sessions).insert(id.into(), session.clone());
        Ok(session)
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
                journal.append(event.clone(), AppendClass::Normal)?;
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
        Ok(())
    }

    fn copy_branch_blobs(&self, source: &str, stage: &Path, events: &[Value]) -> Result<()> {
        let source_dir = self.config.directory.join(format!("{source}.blobs"));
        let mut references = std::collections::BTreeSet::new();
        for event in events {
            for field in ["input", "message"] {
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
        let operation = lock(&self.operations);
        if !lock(&self.sessions)
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, &session))
        {
            return Err(SessionError::not_found());
        }
        if lock(&session.inner).state.session["aside"].is_object() {
            return session.close_aside(client);
        }
        session.approve_archive_review(client, review, keep)?;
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
        let loaded = match self.get(id) {
            Ok(session) => Some(session),
            Err(error) if error.code == ErrorCode::NotFound => return Ok(()),
            Err(error) if error.code == ErrorCode::Closed => None,
            Err(error) => return Err(error),
        };
        let _lifecycle = loaded.as_ref().map(|session| lock(&session.lifecycle));
        let _operation = lock(&self.operations);
        if loaded.is_some() && !self.path(id).exists() {
            return Ok(());
        }
        let loaded = loaded.clone();
        let session = if let Some(session) = loaded {
            session
        } else {
            let journal = match Journal::open(&self.path(id)) {
                Ok(journal) => journal,
                Err(_) if !self.path(id).exists() => return Ok(()),
                Err(error) => return Err(error),
            };
            let state = validate_history(&journal.records)?;
            let session = Session::new(self.config.clone(), journal, Vec::new());
            lock(&session.inner).state = state;
            *lock(&session.manager) = Some(self.downgrade());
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
        if text(&description["owned_workspace"], "owner") == id {
            return Err(SessionError::invalid(
                "owned workspace is retained; owner deletion is unsupported",
            ));
        }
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
        let mut owner = lock(&session.inner);
        owner.broken = Some(SessionError::closed());
        Ok(())
    }

    fn check_dependents(&self, id: &str, description: &Value, active_only: bool) -> Result<()> {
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
            let path = text(&description["workspace"], "path");
            let dependent = text(&links["owned_workspace"], "owner") == id
                || text(&links["parent"], "session") == id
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

    pub(crate) fn verify_lifecycle_binding(
        &self,
        description: &Value,
        workspace: Option<&Value>,
    ) -> Result<()> {
        if description["aside"].is_object() {
            return Ok(());
        }
        if description["owned_workspace"].is_object() {
            let binding: ev_protocol::OwnedWorkspace =
                serde_json::from_value(description["owned_workspace"].clone())?;
            let metadata = fs::symlink_metadata(&binding.root)?;
            if !metadata.is_dir()
                || metadata.dev() != binding.device
                || metadata.ino() != binding.inode
            {
                return Err(SessionError::unavailable(
                    "owned workspace directory changed; restore the recorded binding",
                ));
            }
            if binding.owner != text(description, "id") {
                let owner = validate_history(&self.capture_lifecycle(&binding.owner)?)?;
                if owner.session["owned_workspace"] != description["owned_workspace"] {
                    return Err(SessionError::invalid(
                        "inherited workspace does not match its owner",
                    ));
                }
            }
            let cwd = fs::canonicalize(text(description, "cwd"))?;
            if !cwd.starts_with(fs::canonicalize(&binding.root)?)
                && !self.ready_attachment_contains(&binding, &cwd)?
            {
                return Err(SessionError::invalid(
                    "cwd is outside the inherited owned workspace",
                ));
            }
            return Ok(());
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

    fn provisioner(&self) -> Result<Provisioner> {
        let state = self
            .config
            .directory
            .parent()
            .ok_or_else(|| SessionError::invalid("sessions directory has no state parent"))?;
        Provisioner::new(state.join("managed")).map_err(store_error)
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
            let _operation = lock(&self.operations);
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
                self.create_raw_locked(json!({"id":request.id,"cwd":intent.path,"settings":settings,"workspace":intent}),environment)?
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

    fn project_settings(&self, requested: &RequestSettings) -> Result<Settings> {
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
        let description = {
            let owner = lock(&self.inner);
            (!owner.state.closed).then(|| owner.state.session.clone())
        };
        if let Some(description) = description
            && text(&description["owned_workspace"], "owner") == text(&description, "id")
        {
            let manager = self.manager()?;
            let _operation = lock(&manager.operations);
            manager.check_dependents(text(&description, "id"), &description, true)?;
            let mut owner = lock(&self.inner);
            if !owner.closing {
                self.action(&owner, client)?;
                owner.closing = true;
                owner.stopping = true;
            }
        }
        self.cancel_attachment_work()?;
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
        self.observer_cancel.store(true, Ordering::Release);
        if let Some(cancel) = &owner.cancel {
            cancel.store(true, Ordering::Release);
        }
        if let Some(cancel) = &owner.side_cancel {
            cancel.store(true, Ordering::Release);
        }
        self.changed.notify_all();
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

    pub fn executable_workspace(&self) -> Result<()> {
        if lock(&self.inner).state.session["aside"].is_object() {
            return Err(SessionError::invalid(
                "asides have no executable workspace; open the source or a normal session",
            ));
        }
        self.verify_workspace()
    }

    pub(crate) fn verify_workspace(&self) -> Result<()> {
        let (description, workspace) = {
            let owner = lock(&self.inner);
            (
                json!({"id":owner.state.session["id"],"owned_workspace":owner.state.session["owned_workspace"],"workspace":owner.state.session["workspace"],"discovery":owner.state.session["discovery"],"cwd":owner.state.session["cwd"],"aside":owner.state.session["aside"]}),
                owner.state.workspace.clone(),
            )
        };
        if !description["workspace"].is_object()
            && !description["discovery"].is_object()
            && !description["owned_workspace"].is_object()
        {
            return Ok(());
        }
        self.manager()?
            .verify_lifecycle_binding(&description, workspace.as_ref())
    }

    pub fn close_aside(&self, client: &str) -> Result<()> {
        let mut owner = lock(&self.inner);
        if !owner.state.session["aside"].is_object() {
            return Err(SessionError::invalid("session is not an aside"));
        }
        if client.is_empty() {
            return Err(SessionError::invalid("a client identity is required"));
        }
        if !owner.controller.is_empty() && owner.controller != client {
            return Err(SessionError::new(
                ErrorCode::NotController,
                "another client controls this session",
            ));
        }
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
        }
        if !owner.state.view.aside_closing {
            self.action(&owner, client)?;
            self.append(
                &mut owner,
                "aside.close",
                "",
                Value::Null,
                AppendClass::Finalization,
            )?;
        } else if !owner.controller.is_empty() && owner.controller != client {
            return Err(SessionError::new(
                ErrorCode::NotController,
                "another client controls this session",
            ));
        }
        self.discard_pending(&mut owner, "aside is closing")?;
        self.finish_aside(&mut owner)
    }

    pub(crate) fn finish_aside(&self, owner: &mut Inner) -> Result<()> {
        if !owner.state.view.aside_closing || owner.state.turn.is_some() {
            return Ok(());
        }
        if !owner.state.closed {
            self.append(owner, "close", "", Value::Null, AppendClass::Finalization)?;
        }
        if owner
            .state
            .archive
            .as_ref()
            .is_none_or(|archive| archive["complete"].as_bool() != Some(true))
        {
            self.append(
                owner,
                "archive",
                "archive",
                json!({"keep_workspace":false,"complete":true}),
                AppendClass::Finalization,
            )?;
        }
        owner.subscribers.clear();
        Ok(())
    }
}

#[derive(Serialize, serde::Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct RequestSettings {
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

fn hash_json(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn aside_hash(source: &str, seq: u64, input: &Input) -> Result<String> {
    #[derive(Serialize)]
    struct Identity<'a> {
        source: &'a str,
        seq: u64,
        input: &'a Input,
    }
    hash_json(&Identity { source, seq, input })
}
fn validate_history(events: &[Value]) -> Result<AuthoritativeState> {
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
            "aside.close"
                | "bug.report"
                | "observation"
                | "companion.exchange"
                | "companion.boundary"
                | "planning"
                | "goal"
                | "voice"
                | "delegation"
                | "workspace_base"
                | "workspace_ready"
                | "workspace_error"
                | "attachment"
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
    for input in state.queue.clone() {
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
    for field in ["aside", "parent", "routine", "workspace"] {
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
fn lifecycle_header(path: &Path) -> Result<Option<Value>> {
    use std::io::BufRead as _;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.len() > crate::journal::MAX_LOG_BYTES + crate::journal::ENDING_HEADROOM
    {
        return Err(SessionError::invalid(
            "session journal must be a bounded regular file",
        ));
    }
    let mut reader = std::io::BufReader::new(file.take((1 << 20) + 1));
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line)?;
    if line.len() > 1 << 20 {
        return Ok(None);
    }
    Ok(serde_json::from_slice::<Value>(&line)
        .ok()
        .filter(|header| text(header, "type") == "session"))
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
    if review.summary.trim().is_empty() || review.summary.len() > 16 << 10 {
        return Err(SessionError::invalid(
            "archive summary is required and must not exceed 16 KiB",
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
fn store_error(error: ev_store::Error) -> SessionError {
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

fn run_project<T>(future: impl std::future::Future<Output = ev_store::Result<T>>) -> Result<T> {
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
fn run_provision<T>(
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
    fn blank_workspace_is_bound_without_git_retained_and_delete_protected() {
        let fixture = Fixture::new();
        let id = new_id();
        let session = fixture
            .manager
            .create_blank(&id, Vec::new(), settings())
            .unwrap();
        let binding = session.info()["owned_workspace"].clone();
        assert_eq!(binding["owner"], id);
        assert!(fs::read_dir(session.cwd()).unwrap().next().is_none());
        fs::write(Path::new(&session.cwd()).join("notes.txt"), "keep me").unwrap();
        let retry = fixture
            .manager
            .create_blank(&id, Vec::new(), settings())
            .unwrap();
        assert_eq!(retry.info()["owned_workspace"], binding);
        assert!(
            fixture
                .manager
                .create_general(&id, Vec::new(), settings())
                .is_err()
        );
        session.claim("owner").unwrap();
        fixture.manager.archive(&id, "owner", false, false).unwrap();
        assert_eq!(
            fs::read_to_string(Path::new(&session.cwd()).join("notes.txt")).unwrap(),
            "keep me"
        );
        assert!(
            fixture
                .manager
                .delete(&id)
                .unwrap_err()
                .message
                .contains("retained")
        );
        let replay =
            validate_history(&Journal::snapshot(&fixture.manager.path(&id)).unwrap()).unwrap();
        assert_eq!(replay.session["owned_workspace"], binding);
        assert!(replay.closed);
        assert!(fixture.manager.path(&id).exists());
    }

    #[test]
    fn blank_restart_preserves_binding_and_scratch() {
        let fixture = Fixture::new();
        let id = new_id();
        let session = fixture
            .manager
            .create_blank(&id, Vec::new(), settings())
            .unwrap();
        let binding = session.info()["owned_workspace"].clone();
        fs::write(Path::new(&session.cwd()).join("scratch"), "retained").unwrap();
        fixture.manager.shutdown().unwrap();
        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        let reopened = Manager::open(config).unwrap();
        let resumed = reopened.create_blank(&id, Vec::new(), settings()).unwrap();
        assert_eq!(resumed.info()["owned_workspace"], binding);
        resumed.executable_workspace().unwrap();
        assert_eq!(
            fs::read_to_string(Path::new(&resumed.cwd()).join("scratch")).unwrap(),
            "retained"
        );
        reopened.shutdown().unwrap();
    }

    #[test]
    fn blank_forks_and_local_children_inherit_reference_not_ownership() {
        let fixture = Fixture::new();
        let id = new_id();
        let session = fixture
            .manager
            .create_blank(&id, Vec::new(), settings())
            .unwrap();
        let binding = session.info()["owned_workspace"].clone();
        record(
            &session,
            "attachment",
            "attachment",
            json!({"action":"accept","request":{"operation":"op","source":{"id":"source","revision":1,"alias":"api","endpoint":"https://example.com/api.git","default_branch":"main"},"server":"test","branch":"main","destination":"api"}}),
        );
        session.executable_workspace().unwrap();
        let boundary = transcript(&session);
        let fork_id = new_id();
        let fork = fixture.manager.fork(&id, &fork_id, boundary).unwrap();
        assert_eq!(fork.info()["owned_workspace"], binding);
        assert!(lock(&fork.inner).state.attachment.is_none());
        assert!(lock(&session.inner).state.attachment.is_some());
        fork.executable_workspace().unwrap();
        assert!(
            fixture
                .manager
                .create_blank(&fork_id, Vec::new(), settings())
                .is_err()
        );
        let child = fixture
            .manager
            .create(
                &new_id(),
                &session.cwd(),
                Vec::new(),
                settings(),
                Some(Parent {
                    session: id.clone(),
                    call: "child-call".into(),
                    ..Parent::default()
                }),
            )
            .unwrap();
        assert_eq!(child.info()["owned_workspace"], binding);
        child.executable_workspace().unwrap();
        session.claim("owner").unwrap();
        assert!(fixture.manager.archive(&id, "owner", false, false).is_err());
        fork.claim("owner").unwrap();
        fork.close("owner").unwrap();
        child.claim("owner").unwrap();
        child.close("owner").unwrap();
        record(
            &session,
            "attachment",
            "attachment",
            json!({"action":"cancel","operation":"op"}),
        );
        record(
            &session,
            "attachment",
            "attachment",
            json!({"action":"canceled","operation":"op"}),
        );
        fixture.manager.archive(&id, "owner", false, false).unwrap();
        assert!(Path::new(&session.cwd()).is_dir());
    }

    #[test]
    fn blank_failed_creation_retains_unpublished_allocation_for_same_id_retry() {
        let fixture = Fixture::new();
        let id = new_id();
        let mut invalid = settings();
        invalid.permissions = "invalid".into();
        assert!(
            fixture
                .manager
                .create_blank(&id, Vec::new(), invalid)
                .is_err()
        );
        assert!(!fixture.manager.path(&id).exists());
        assert!(!lock(&fixture.manager.sessions).contains_key(&id));
        let root = fixture.manager.config.directory.join("general").join(&id);
        let inode = fs::metadata(&root).unwrap().ino();
        fs::write(root.join("retained"), "not discarded").unwrap();
        fs::write(fixture.manager.path(&id), b"{\"seq\":1").unwrap();
        let session = fixture
            .manager
            .create_blank(&id, Vec::new(), settings())
            .unwrap();
        assert_eq!(session.info()["owned_workspace"]["inode"], inode);
        assert_eq!(
            fs::read_to_string(root.join("retained")).unwrap(),
            "not discarded"
        );
    }

    #[test]
    fn blank_binding_rejects_replaced_directory_and_symlink_allocation() {
        let fixture = Fixture::new();
        let id = new_id();
        let session = fixture
            .manager
            .create_blank(&id, Vec::new(), settings())
            .unwrap();
        let cwd = PathBuf::from(session.cwd());
        fs::rename(&cwd, cwd.with_extension("retained")).unwrap();
        fs::create_dir(&cwd).unwrap();
        assert!(
            fixture
                .manager
                .create_blank(&id, Vec::new(), settings())
                .is_err()
        );
        assert!(session.verify_workspace().is_err());
        let other = new_id();
        std::os::unix::fs::symlink(
            &fixture.root,
            fixture
                .manager
                .config
                .directory
                .join("general")
                .join(&other),
        )
        .unwrap();
        assert!(
            fixture
                .manager
                .create_blank(&other, Vec::new(), settings())
                .is_err()
        );
        assert!(!fixture.manager.path(&other).exists());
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
    fn aside_close_finishes_after_turn_without_cancelling_it() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let boundary = transcript(&source);
        let target = new_id();
        let mut events = fork_events(&source.events(), &target, boundary).unwrap();
        let cwd = text(&events[0]["session"], "cwd").to_owned();
        events[0]["session"]["aside"] = json!({"policy_version":1,"policy":ASIDE_POLICY,"request_hash":"a".repeat(64),"display_cwd":cwd});
        events[0]["session"]["cwd"] = json!("");
        let state = validate_history(&events).unwrap();
        let path = fixture.manager.path(&target);
        let mut journal = Journal::create(&path).unwrap();
        for event in events {
            journal.append(event, AppendClass::Normal).unwrap();
        }
        let session = Session::new(fixture.manager.config.clone(), journal, Vec::new());
        lock(&session.inner).state = state;
        session.claim("owner").unwrap();
        let id = new_id();
        record(
            &session,
            "input",
            "input",
            json!({"id":id,"text":"aside question","mode":"queue"}),
        );
        record(
            &session,
            "turn.start",
            "turn_start",
            json!({"id":"aside-turn"}),
        );
        let cancel = Arc::new(AtomicBool::new(false));
        lock(&session.inner).cancel = Some(cancel.clone());
        session.close_aside("owner").unwrap();
        assert!(!cancel.load(Ordering::Acquire));
        assert!(!lock(&session.inner).state.closed);
        {
            let mut owner = lock(&session.inner);
            session
                .end_turn(
                    &mut owner,
                    ev_protocol::model::Usage::default(),
                    None,
                    false,
                )
                .unwrap();
            owner.cancel = None;
            session.finish_aside(&mut owner).unwrap();
        }
        assert!(lock(&session.inner).state.closed);
        assert_eq!(
            lock(&session.inner).state.archive,
            Some(json!({"keep_workspace":false,"complete":true}))
        );
    }
    #[test]
    fn startup_finishes_accepted_aside_close_and_cleans_only_owned_fork_stages() {
        let fixture = Fixture::new();
        let source = fixture.session();
        let target = new_id();
        let boundary = transcript(&source);
        let mut events = fork_events(&source.events(), &target, boundary).unwrap();
        events[0]["session"]["aside"] = json!({"policy_version":1,"policy":ASIDE_POLICY,"request_hash":"b".repeat(64),"display_cwd":fixture.root});
        events[0]["session"]["cwd"] = json!("");
        // Recovery must inspect beyond the bounded fast header path.
        events[0]["session"]["instructions"] = json!("x".repeat((1 << 20) + 1));
        events.push(json!({"seq":events.len()+1,"time":now(),"type":"aside.close"}));
        validate_history(&events).unwrap();
        let mut journal = Journal::create(&fixture.manager.path(&target)).unwrap();
        for event in events {
            journal.append(event, AppendClass::Normal).unwrap();
        }
        drop(journal);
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
            1,
            "ordinary sessions must stay lazy"
        );
        let aside = recovered.get(&target).unwrap();
        let owner = lock(&aside.inner);
        assert!(owner.state.closed);
        assert_eq!(owner.state.archive.as_ref().unwrap()["complete"], true);
        drop(owner);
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

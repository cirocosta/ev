//! Create ordinary sessions and match their durable retry identity.

#[cfg(test)]
use crate::BEFORE_NOTE;
use crate::error::dirty_as_conflict;
use crate::journal::AppendClass;
use crate::{
    Arc, ErrorCode, Manager, Parent, Path, PathBuf, Result, Session, SessionError, Settings, Value,
    fs, json, lock, text, validate_id,
};
use crate::{Journal, Ordering, managed, new_id, peers};

use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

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

/// The identity fields used to match an ordinary session creation retry.
enum CreateIdentity<'a> {
    General,
    PrimaryChapter,
    Directory {
        cwd: &'a str,
        parent: Option<ev_protocol::Parent>,
    },
}

/// Whether a creation names the recorded parent, which either may place
/// on this `machine` by its name or by none.
fn same_parent(
    machine: &str,
    request: Option<&ev_protocol::Parent>,
    recorded: Option<&ev_protocol::Parent>,
) -> bool {
    let (request, recorded) = match (request, recorded) {
        (Some(request), Some(recorded)) => (request, recorded),
        (request, recorded) => return request.is_none() && recorded.is_none(),
    };
    let local = |name: &str| name.is_empty() || name.eq_ignore_ascii_case(machine);
    request.session == recorded.session
        && request.call == recorded.call
        && (request.machine.eq_ignore_ascii_case(&recorded.machine)
            || (local(&request.machine) && local(&recorded.machine)))
}

/// The error for a parent that this server does not have. A caller that
/// names the parent's machine by this server's own name most likely runs on
/// another machine with that name. Asking again cannot help it, so it gets a
/// conflict that says what to change.
fn missing_parent(description: &Value, error: SessionError) -> SessionError {
    let machine = text(&description["parent"], "machine");
    if error.code != ErrorCode::NotFound || machine.is_empty() {
        return error;
    }
    SessionError::conflict(format!(
        "this machine is also named {machine:?} and does not have the parent session; give the two machines different names to start a subagent on this one"
    ))
}

impl Manager {
    /// Create a session, or return the one `id` already names. Discovery,
    /// `git config`, and the journal's creation and first record run
    /// outside the operation lock, under a reservation of `id`.
    #[doc(hidden)]
    pub fn create_raw(&self, description: Value, environment: Vec<String>) -> Result<Arc<Session>> {
        let id = self.check_new(&description)?;
        self.create_with_admission(&id, description, environment, |_| Ok(()))
    }

    /// Prepare a new journal only after reserving its ID. Retries return
    /// the existing journal without running preparation again.
    pub(crate) fn create_with_admission(
        &self,
        id: &str,
        mut description: Value,
        environment: Vec<String>,
        prepare: impl FnOnce(&mut Value) -> Result<()>,
    ) -> Result<Arc<Session>> {
        let parent_id = self.local_parent(&description);
        let (reservation, mut running, parent) = loop {
            let operation = self.admit(id);
            if self.stopped.load(Ordering::Acquire) {
                return Err(SessionError::closed());
            }
            if let Some(session) = self.loaded(id) {
                return Ok(session);
            }
            let reservation = self.operations.reserve(operation, id);
            // file work stays outside the lock. A fence (fork, volumes) may
            // create `id` while this waits for a slot, so check after it;
            // while this runs, no other create, load, or fence adds the
            // journal of `id`.
            let running = reservation.run();
            if self.stopped.load(Ordering::Acquire) {
                return Err(SessionError::closed());
            }
            if let Some(session) = self.loaded(id) {
                return Ok(session);
            }
            if self.path(id).exists() {
                drop(running);
                drop(reservation);
                match self.get(id) {
                    Ok(session) => return Ok(session),
                    // an empty journal a crash left behind was removed.
                    Err(error) if error.code == ErrorCode::NotFound && !self.path(id).exists() => {
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            }
            // read the parent on each pass: the one a previous pass loaded
            // may have been archived or unloaded since.
            let mut parent = None;
            if let Some(parent_id) = parent_id {
                parent = self.loaded(parent_id);
                if parent.is_none() {
                    // the load needs a slot of its own; holding this one
                    // could exhaust the bound and deadlock.
                    drop(running);
                    drop(reservation);
                    self.get(parent_id)
                        .map_err(|error| missing_parent(&description, error))?;
                    continue;
                }
            }
            break (reservation, running, parent);
        };
        // Preparation and discovery do filesystem work under the slot.
        // The journal needs no bound: each loaded session keeps it open.
        prepare(&mut description)?;
        self.discover(&mut description)?;
        running.leave_slot();
        // the parent's state lock can be held across a sync, so check it
        // while running, as late as possible: archive closes the parent
        // after it releases the fence.
        if let Some(parent) = &parent {
            Self::admit_child(parent, &mut description)?;
        }
        let session = self.write_new(id, description, environment)?;
        self.insert_loaded(id, &session);
        drop(running);
        drop(reservation);
        Ok(session)
    }
    /// `create_raw` for a caller that holds the operation fence.
    pub(crate) fn create_raw_locked(
        &self,
        mut description: Value,
        environment: Vec<String>,
    ) -> Result<Arc<Session>> {
        let id = self.check_new(&description)?;
        if let Some(session) = self.loaded(&id) {
            return Ok(session);
        }
        let path = self.path(&id);
        if path.exists() {
            match self.load_locked(&id) {
                Ok(session) => return Ok(session),
                Err(error) if error.code == ErrorCode::NotFound && !path.exists() => {}
                Err(error) => return Err(error),
            }
        }
        let mut parent = None;
        if let Some(parent_id) = self.local_parent(&description) {
            let loaded = self.loaded(parent_id);
            parent = Some(match loaded {
                Some(parent) => parent,
                None => self
                    .load_locked(parent_id)
                    .map_err(|error| missing_parent(&description, error))?,
            });
        }
        self.discover(&mut description)?;
        if let Some(parent) = &parent {
            Self::admit_child(parent, &mut description)?;
        }
        let session = self.write_new(&id, description, environment)?;
        self.insert_loaded(&id, &session);
        Ok(session)
    }
    /// Refuse a child while its parent is closing or closed.
    fn admit_child(parent: &Session, child: &mut Value) -> Result<()> {
        let parent = lock(&parent.inner);
        if parent.ending() {
            return Err(SessionError::closed());
        }
        if child.get("labels").is_none()
            && let Some(labels) = parent.state.view.explicit_labels()
        {
            child["labels"] = json!(labels);
            child["labels_inherited"] = json!(true);
        }
        Ok(())
    }
    /// The parent session on this server that a new session's description
    /// names, if any: one with no machine, or with this server's own name.
    /// A parent on another machine cannot be read here, so its child is
    /// admitted on the caller's word.
    fn local_parent<'a>(&self, description: &'a Value) -> Option<&'a str> {
        let parent = &description["parent"];
        let machine = text(parent, "machine");
        (parent.is_object()
            && (machine.is_empty()
                || machine.eq_ignore_ascii_case(&peers::machine_name(&self.config))))
        .then(|| text(parent, "session"))
    }
    /// Check a new session's description; returns its id.
    pub(crate) fn check_new(&self, description: &Value) -> Result<String> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let id = text(description, "id").to_owned();
        validate_id(&id)?;
        // raw creation must use the current shape even though replay can read
        // older journal headers.
        if let Some(labels) = description.get("labels") {
            use serde::Deserialize as _;
            Vec::<ev_protocol::session_labels::Label>::deserialize(labels)?;
        }
        let cwd = text(description, "cwd");
        if !Path::new(cwd).is_absolute() {
            return Err(SessionError::invalid(
                "session directory must be an existing absolute directory",
            ));
        }
        if description["parent"].is_object() {
            validate_id(text(&description["parent"], "session"))?;
            if text(&description["parent"], "call").is_empty() {
                return Err(SessionError::invalid("parent needs a call id"));
            }
        }
        Ok(id)
    }
    /// Only a new journal needs its workspace to still exist. A retry
    /// can recover the original session after the directory has gone.
    pub(crate) fn discover(&self, description: &mut Value) -> Result<()> {
        if !managed(description) && !Path::new(text(description, "cwd")).is_dir() {
            return Err(SessionError::invalid(
                "session directory must be an existing absolute directory",
            ));
        }
        self.discover_with(description, |cwd| self.origins.origin(cwd))
    }
    /// `discover`, with `origin` answering for the repository.
    pub(crate) fn discover_with(
        &self,
        description: &mut Value,
        origin: impl FnOnce(&str) -> Option<String>,
    ) -> Result<()> {
        if managed(description) {
            return Ok(());
        }
        let cwd = text(description, "cwd").to_owned();
        if description.get("instructions").is_none() {
            let discovery = ev_store::instructions::discover(
                Path::new(&cwd),
                &self.config.user_home,
                &self.config.config_directory,
            )
            .map_err(crate::error::dirty_as_invalid)?;
            description["instructions"] = json!(discovery.instructions);
            description["instruction_sources"] = json!(discovery.instruction_sources);
            let skills = ev_tools::skills::discover(
                Path::new(&cwd),
                &self.config.user_home,
                &self.config.config_directory,
                false,
            );
            description["skills"] = json!(skills.catalog);
            for warning in skills.warnings {
                let instructions = text(description, "instructions").to_owned();
                description["instructions"] = json!(format!(
                    "{instructions}\nSkill discovery warning (skipped): {warning}"
                ));
            }
        }
        if description.get("repository").is_none()
            && let Some(origin) = origin(&cwd)
        {
            description["repository"] = json!(ev_store::project::normalize_repository(&origin));
        }
        Ok(())
    }
    /// Create the journal of `id` and record its session; the caller holds
    /// the fence or a reservation of `id`.
    pub(crate) fn write_new(
        &self,
        id: &str,
        mut description: Value,
        environment: Vec<String>,
    ) -> Result<Arc<Session>> {
        description["incarnation"] = json!(new_id());
        let path = self.path(id);
        let journal = Journal::create(&path)?;
        let session = Session::new(self, journal, environment);
        let recorded = session.append(
            &mut lock(&session.inner),
            "session",
            "session",
            description,
            AppendClass::Normal,
        );
        if let Err(error) = recorded {
            // no session has this id, but its file would count as one that
            // may work anywhere, and keep every workspace from being removed.
            let error = lock(&session.inner).journal.abort_create(&path, error);
            self.catalog_changed(id);
            return Err(error);
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_NOTE.take() {
            hook(id);
        }
        self.catalog_changed(id);
        Ok(session)
    }

    pub fn create(
        &self,
        id: &str,
        cwd: &str,
        environment: Vec<String>,
        settings: Settings,
        parent: Option<Parent>,
    ) -> Result<Arc<Session>> {
        self.create_with_labels(id, cwd, environment, settings, parent, None)
    }

    pub fn create_with_labels(
        &self,
        id: &str,
        cwd: &str,
        environment: Vec<String>,
        settings: Settings,
        parent: Option<Parent>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Arc<Session>> {
        let mut description = json!({"id": id, "cwd": cwd, "parent": parent});
        description["settings"] = serde_json::to_value(settings)?;
        if let Some(labels) = labels {
            description["labels"] = json!(labels);
        }
        let session = self.create_raw(description, environment)?;
        self.check_create_identity(&session, &CreateIdentity::Directory { cwd, parent }, labels)?;
        Ok(session)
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
        let identity = if request.general {
            CreateIdentity::General
        } else {
            CreateIdentity::Directory {
                cwd,
                parent: request.parent.clone(),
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

    fn check_create_identity(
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
            header.get("labels")
        };
        if recorded != labels.map(|pairs| json!(pairs)).as_ref() {
            return Err(SessionError::conflict(
                "session id belongs to different creation labels",
            ));
        }
        let assistant = crate::assistant::owner(header);
        let is_assistant = crate::assistant::is_assistant(header);
        let general = header["general"].as_bool().unwrap_or(false);
        let forked = header["fork"].is_object();
        match identity {
            CreateIdentity::General if general && !forked && !is_assistant => Ok(()),
            CreateIdentity::PrimaryChapter
                if general
                    && !forked
                    && assistant == Some(ev_protocol::assistants::AssistantId::Default) =>
            {
                Ok(())
            }
            CreateIdentity::General | CreateIdentity::PrimaryChapter => Err(
                SessionError::conflict("session id belongs to a different creation mode"),
            ),
            CreateIdentity::Directory { cwd, parent }
                if text(header, "cwd") == *cwd
                    && !is_assistant
                    && !general
                    && !forked
                    && !header["volume"].is_object()
                    && same_parent(
                        &machine,
                        parent.as_ref(),
                        owner.state.view.session.parent.as_ref(),
                    ) =>
            {
                Ok(())
            }
            CreateIdentity::Directory { .. } => Err(SessionError::conflict(
                "session id belongs to a different creation request",
            )),
        }
    }

    pub fn create_general(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Arc<Session>> {
        self.create_general_described(id, environment, settings, None, labels)
    }

    /// `assistant` is what the header of an assistant's chapter says of it.
    pub(crate) fn create_general_described(
        &self,
        id: &str,
        environment: Vec<String>,
        settings: Settings,
        assistant: Option<Value>,
        labels: Option<&[ev_protocol::session_labels::Label]>,
    ) -> Result<Arc<Session>> {
        validate_id(id)?;
        let mut description =
            json!({"id":id,"settings":serde_json::to_value(settings)?,"general":true});
        if let Some(labels) = labels {
            description["labels"] = json!(labels);
        }
        // its chapters share one folder: what it keeps there goes on.
        let (folder, identity) = if let Some(assistant) = assistant {
            description["assistant"] = assistant;
            ("assistant", CreateIdentity::PrimaryChapter)
        } else {
            (id, CreateIdentity::General)
        };
        let session = self.create_with_admission(id, description, environment, |description| {
            description["cwd"] = json!(self.allocate_general_directory(folder)?);
            self.discover_general(description)?;
            self.check_new(description)?;
            Ok(())
        })?;
        self.check_create_identity(&session, &identity, labels)?;
        Ok(session)
    }

    /// Allocate one folder under the private general root. The caller supplies a
    /// single component derived from a validated ID or a fixed folder name.
    pub(crate) fn allocate_general_directory(&self, folder: &str) -> Result<PathBuf> {
        let general = private_directory(&self.config.directory, "general")?;
        private_directory(&general, folder)
    }

    /// The instructions and skills that a directory the server made offers.
    pub(crate) fn discover_managed(
        &self,
        cwd: &Path,
    ) -> Result<(
        ev_store::instructions::Discovery,
        ev_tools::skills::Discovery,
    )> {
        let config = &self.config;
        Ok((
            ev_store::instructions::discover_managed(cwd, &config.config_directory)
                .map_err(dirty_as_conflict)?,
            ev_tools::skills::discover(cwd, &config.user_home, &config.config_directory, true),
        ))
    }

    /// The instructions and skills of a session in its own directory.
    pub(crate) fn discover_general(&self, description: &mut Value) -> Result<()> {
        let (instructions, skills) = self.discover_managed(Path::new(text(description, "cwd")))?;
        description["instructions"] = json!(instructions.instructions);
        description["instruction_sources"] = json!(instructions.instruction_sources);
        description["skills"] = json!(skills.catalog);
        Ok(())
    }
}

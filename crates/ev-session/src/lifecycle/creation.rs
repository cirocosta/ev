//! Create ordinary sessions and match their durable retry identity.

use crate::error::dirty_as_conflict;
use crate::{
    Arc, ErrorCode, Manager, Parent, Path, PathBuf, Result, Session, SessionError, Settings, Value,
    fs, json, lock, text, validate_id,
};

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
    Directory {
        cwd: &'a str,
        parent: Option<ev_protocol::Parent>,
    },
}

impl Manager {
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
            owner.state.view.session.labels.as_deref()
        };
        if recorded != labels {
            return Err(SessionError::conflict(
                "session id belongs to different creation labels",
            ));
        }
        match identity {
            CreateIdentity::General => {
                if !header["general"].as_bool().unwrap_or(false)
                    || header["fork"].is_object()
                    || matches!(
                        crate::assistant::owner(header),
                        Some(ev_protocol::assistants::AssistantId::Named(_))
                    )
                {
                    return Err(SessionError::conflict(
                        "session id belongs to a different creation mode",
                    ));
                }
            }
            CreateIdentity::Directory { cwd, parent } => {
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
                if text(header, "cwd") != *cwd
                    || !same_parent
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
        let folder = if let Some(assistant) = assistant {
            description["assistant"] = assistant;
            "assistant"
        } else {
            id
        };
        let session = self.create_with_admission(id, description, environment, |description| {
            description["cwd"] = json!(self.allocate_general_directory(folder)?);
            self.discover_general(description)?;
            self.check_new(description)?;
            Ok(())
        })?;
        self.check_create_identity(&session, &CreateIdentity::General, labels)?;
        Ok(session)
    }

    /// Allocate one folder under the private general root. The caller supplies a
    /// single component derived from a validated ID or a fixed folder name.
    pub(crate) fn allocate_general_directory(&self, folder: &str) -> Result<PathBuf> {
        let general = private_directory(&self.config.directory, "general")?;
        private_directory(&general, folder)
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
}

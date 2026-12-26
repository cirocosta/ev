//! Read lifecycle history and dependencies without loading a journal owner.

use crate::{
    AuthoritativeState, ErrorCode, Journal, Manager, Path, Result, SessionError, Value, fs, lock,
    text, valid_id,
};

/// Replay already decoded records in order, returning the first transition error.
pub(crate) fn validate_history(events: &[Value]) -> Result<AuthoritativeState> {
    let mut state = AuthoritativeState::default();
    for event in events {
        state.apply(event)?;
    }
    Ok(state)
}

impl Manager {
    fn capture_loaded_lines(&self, id: &str) -> Option<Result<Vec<bytes::Bytes>>> {
        let session = self.loaded(id)?;
        let owner = lock(&session.inner);
        if let Some(error) = &owner.broken {
            return Some(Err(error.clone()));
        }
        Some(Ok(owner.journal.lines().to_vec()))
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
        if let Some(lines) = self.capture_loaded_lines(id) {
            return Ok(lines?
                .iter()
                .map(|line| crate::journal::decode(line))
                .collect());
        }
        let mut records = Vec::new();
        self.fold_unloaded_lifecycle(id, |text, _| {
            records.push(serde_json::from_str(text)?);
            Ok(())
        })?;
        Ok(records)
    }

    /// Replay a journal without retaining every decoded record.
    /// Keep checking the physical records after an authoritative transition
    /// fails: capture previously reported read/JSON errors before fold errors.
    pub(crate) fn capture_lifecycle_state(&self, id: &str) -> Result<AuthoritativeState> {
        let mut state = AuthoritativeState::default();
        if let Some(lines) = self.capture_loaded_lines(id) {
            for line in lines? {
                state.apply(&crate::journal::decode(&line))?;
            }
            return Ok(state);
        }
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
        let id = crate::catalog::SessionId::parse(other)?;
        // The catalog can only reuse a positive, undamaged row for the
        // exact file a journal reader would open. Otherwise the caller folds.
        let metadata = Journal::reader_metadata(&self.path(other)).ok()?;
        let summary = self
            .catalog
            .kept(id, crate::catalog::FileKey::of(&metadata))?;
        if text(&summary, "id") != other {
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
}

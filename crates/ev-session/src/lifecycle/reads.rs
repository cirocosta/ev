//! Read lifecycle history and dependencies without loading a journal owner.

use crate::{
    AuthoritativeState, ErrorCode, Journal, Manager, Path, Result, SessionError, Value, fs, lock,
    text, valid_id,
};

/// A retired journal cannot prove a volume settled. Only a known, disjoint
/// binding rules it out as a possible user of the volume.
pub(crate) fn retired_header_may_use(header: &Value, volume: &Path) -> bool {
    let may_overlap = |name: &str| {
        let path = Path::new(name);
        !path.is_absolute() || path.starts_with(volume)
    };
    may_overlap(text(header, "cwd"))
        || !header["workspace"].is_null() && may_overlap(text(&header["workspace"], "path"))
        || !header["discovery"].is_null() && may_overlap(text(&header["discovery"], "root"))
}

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
        Ok(self.capture_lifecycle_lines(id)?.0)
    }

    /// Every record of a session, decoded, and the journal line of each.
    pub(super) fn capture_lifecycle_lines(
        &self,
        id: &str,
    ) -> Result<(Vec<Value>, Vec<bytes::Bytes>)> {
        if let Some(lines) = self.capture_loaded_lines(id) {
            let lines = lines?;
            let records = lines.iter().map(|line| crate::journal::decode(line));
            return Ok((records.collect(), lines));
        }
        let (mut records, mut lines) = (Vec::new(), Vec::new());
        self.fold_unloaded_lifecycle(id, |text, line| {
            records.push(serde_json::from_str(text)?);
            lines.push(line);
            Ok(())
        })?;
        Ok((records, lines))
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

    pub(crate) fn check_dependents(&self, id: &str, description: &Value) -> Result<()> {
        let path = description["volume"]
            .is_object()
            .then(|| text(description, "cwd"));
        for entry in fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(other) = name.to_str().and_then(|name| name.strip_suffix(".jsonl")) else {
                continue;
            };
            if !valid_id(other) || other == id {
                continue;
            }
            let dependent_in = |_: bool, links: &Value| {
                text(&links["parent"], "session") == id
                    || path.is_some_and(|path| Path::new(text(links, "cwd")).starts_with(path))
            };
            let dependent = if let Some(dependent) = self.with_links(other, dependent_in) {
                dependent
            } else {
                let folded = self.capture_lifecycle_state(other);
                match folded {
                    Ok(state) => dependent_in(state.closed, &state.session),
                    // A damaged journal must not let us delete a volume it may use.
                    // Deleting a plain session does not remove its directory.
                    Err(error) if error.code == ErrorCode::Invalid => {
                        if let Some(header) = self.retired_dependency_header(other) {
                            if text(&header["parent"], "session") == id
                                || text(&header["discovery"], "owner") == id
                                || path.is_some_and(|path| {
                                    retired_header_may_use(&header, Path::new(path))
                                })
                            {
                                return Err(SessionError::invalid(format!(
                                    "retired session {other} may depend on {id}: {error}"
                                )));
                            }
                            continue;
                        }
                        if let Some(path) = path
                            && self.readable_state(other).map_or(true, |state| {
                                Path::new(text(&state.session, "cwd")).starts_with(path)
                            })
                        {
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
                return Err(SessionError::invalid(format!(
                    "delete dependent session {other} before deleting its parent or volume owner"
                )));
            }
        }
        Ok(())
    }

    /// Run `read` on whether `other` is closed and on its links, when both
    /// are known without reading its journal. `None` requires replay.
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

    /// Negative dependency evidence only; a retired session is never loaded.
    pub(crate) fn retired_dependency_header(&self, id: &str) -> Option<Value> {
        let (event, _) = crate::volumes::passive_volume_header(&self.path(id))?;
        let header = event.get("session")?;
        (text(header, "id") == id
            && ["pod", "workspace", "discovery"]
                .iter()
                .any(|field| header.get(field).is_some_and(|value| !value.is_null())))
        .then(|| header.clone())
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

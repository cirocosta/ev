//! Metadata edits on a loaded owner or directly on a dormant journal.
use crate::journal::AppendClass;
use crate::{
    AuthoritativeState, Manager, Ordering, Result, Session, SessionError, json, lock, now, text,
    validate_id,
};
use ev_protocol::session_labels::{EVENT, Label, PAYLOAD, Receipt, SetLabels, canonicalize};
use serde::Deserialize as _;

impl Manager {
    /// Set labels without loading or recovering a dormant session.
    pub fn set_labels(&self, id: &str, mut edit: SetLabels) -> Result<Receipt> {
        validate_id(id)?;
        validate_id(&edit.request_id)?;
        if !edit.expected_incarnation.is_empty() {
            validate_id(&edit.expected_incarnation)?;
        }
        canonicalize(&mut edit.labels).map_err(SessionError::invalid)?;
        // what is committed carries the names the request had none for.
        let mut named = edit.clone();
        self.name_projects(&mut named.labels);
        let operation = self.admit(id);
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        if let Some(session) = self.loaded(id) {
            drop(operation);
            return session.set_labels(&edit, &named);
        }
        let reservation = self.operations.reserve(operation, id);
        let running = reservation.run();
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        if let Some(session) = self.loaded(id) {
            drop(running);
            drop(reservation);
            return session.set_labels(&edit, &named);
        }
        let (mut journal, state) = self.open_managed_journal(id).map_err(|error| {
            if matches!(self.path(id).try_exists(), Ok(false)) {
                SessionError::not_found()
            } else {
                error
            }
        })?;
        if text(&state.session, "id") != id || state.view.session.companion.is_some() {
            return Err(SessionError::not_found());
        }
        let appended = admit(&state, &edit)?;
        if appended {
            let mut event = json!({"seq":state.last_seq+1,"time":now(),"type":EVENT});
            event[PAYLOAD] = json!(named);
            state.validate_event(&event)?;
            journal.append(&event, AppendClass::Normal)?;
        }
        drop(journal);
        // The open may have synced a complete record whose earlier append
        // had uncertain durability. Refresh passive readers on retry too.
        lock(&self.stamped).loaded.insert(id.to_owned());
        self.generation.fetch_add(1, Ordering::Release);
        drop(running);
        drop(reservation);
        self.signal_changed(id);
        if appended && let Some(callback) = &self.config.changed {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(id, EVENT)));
        }
        Ok(receipt(&state, &named, appended))
    }

    /// the catalog work projects left behind, read for their names.
    pub fn work_projects(&self) -> Result<ev_store::work_project::Catalog> {
        Ok(ev_store::work_project::Catalog::open(
            self.state_directory()?.join("project-catalog/catalog.json"),
        ))
    }

    /// Give migrated labels their project's name before they are written
    /// down. An id the catalog cannot name keeps standing in for itself.
    pub(crate) fn name_projects(&self, labels: &mut [Label]) {
        for label in labels {
            if let Some(project) = label.unnamed_project()
                && let Ok(project) = self.work_projects().and_then(|catalog| {
                    catalog
                        .get(project)
                        .map_err(crate::error::dirty_as_conflict)
                })
            {
                label.name = project.name;
            }
        }
    }
}

impl Session {
    fn set_labels(&self, edit: &SetLabels, named: &SetLabels) -> Result<Receipt> {
        let mut owner = lock(&self.inner);
        crate::refuse_disabled_reclaim(&owner.state)?;
        if owner.broken.is_some() {
            // Only repair this metadata receipt, never an interrupted opening
            // that would resume work. `true` restricts replay to journal repair.
            if owner.journal.pending_first().is_some_and(|event| {
                text(&event, "type") == EVENT
                    && SetLabels::deserialize(&event[PAYLOAD])
                        .is_ok_and(|pending| pending.answers(edit))
            }) {
                self.replay_storage(&mut owner, true)?;
            } else {
                crate::check_loaded(&owner)?;
            }
        }
        if admit(&owner.state, edit)? {
            self.append(
                &mut owner,
                EVENT,
                PAYLOAD,
                json!(named),
                AppendClass::Normal,
            )?;
        }
        Ok(receipt(&owner.state, named, false))
    }
}

/// Returns false for an already committed exact retry. Never recover work.
fn admit(state: &AuthoritativeState, edit: &SetLabels) -> Result<bool> {
    crate::refuse_disabled_reclaim(state)?;
    if state.delete.is_some() {
        return Err(SessionError::closed());
    }
    // a journal from before incarnations matches a request that names none.
    let recorded = state.view.session.incarnation.as_deref();
    if recorded.unwrap_or_default() != edit.expected_incarnation {
        return Err(SessionError {
            reason: Some("session_incarnation_mismatch"),
            ..SessionError::conflict("the command belongs to another session incarnation")
        });
    }
    if let Some(previous) = state.view.label_request(&edit.request_id) {
        return if previous.answers(edit) {
            Ok(false)
        } else {
            Err(SessionError::conflict(
                "label request identity belongs to different content",
            ))
        };
    }
    if state.view.label_revision() != edit.expected_revision || edit.expected_revision == u64::MAX {
        return Err(SessionError::conflict(
            "session labels changed; reload before editing",
        ));
    }
    Ok(true)
}

fn receipt(state: &AuthoritativeState, edit: &SetLabels, just_appended: bool) -> Receipt {
    let revision = edit.expected_revision + 1;
    // a retry answers with what was committed, not with what it named.
    let committed = state.view.label_request(&edit.request_id).unwrap_or(edit);
    Receipt {
        request_id: edit.request_id.clone(),
        revision,
        current_revision: if just_appended {
            revision
        } else {
            state.view.label_revision()
        },
        labels: committed.labels.clone(),
    }
}

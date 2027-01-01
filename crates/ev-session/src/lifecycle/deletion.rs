//! Retire closed sessions and resume cleanup from durable tombstones.
//!
//! Root acknowledgement and external drain precede the manager fence. Recheck
//! the loaded owner or recovered journal identity before retiring its files.

use std::os::unix::fs::MetadataExt as _;

use crate::error::dirty_as_conflict;
use crate::journal::AppendClass;
use crate::{
    Arc, ErrorCode, Manager, Result, Session, SessionError, fs, json, lock, text, valid_id,
};

impl Manager {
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
        self.catalog.load_cache();
        let lifecycle = loaded.as_ref().map(|session| lock(&session.lifecycle));
        if loaded.is_some() && !self.path(id).exists() {
            return Ok(());
        }
        let session = match &loaded {
            Some(session) => session.clone(),
            None => match self.recover_deleted(id)? {
                Some(session) => session,
                None => return Ok(()),
            },
        };
        let description = deletion_description(&lock(&session.inner).state)?;
        // closed sessions use a fresh bounded coordination flag: their
        // observer flag was cancelled by close. Do this before the exclusive
        // manager fence, since reconciliation can load the root or a parent.
        session.preflight_subagent_delete()?;
        drain(&session);
        let operation = self.operation();
        if !self.still_deletes(id, &session, lifecycle.is_some())? {
            return Ok(());
        }
        self.check_dependents(id, &description)?;
        let volume = self.session_volume_for_delete(
            id,
            text(&description["volume"], "handle"),
            text(&description, "cwd"),
        )?;
        if let Some(volume) = &volume {
            // A session preparing from this checkout can have a sibling cwd.
            // Leave the journal readable until that consumer has finished.
            self.check_reclaim_users(id, &volume.path)?;
        }
        // a deleted session never loads again with the environment it had.
        lock(&self.environments).remove(id);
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
        let retired = match volume {
            Some(volume) => self.retire_session_volume(&volume)?,
            None => None,
        };
        self.remove_deleted_session(&session, id)?;
        // removing a large volume's data must not hold up other sessions.
        drop(operation);
        drop(lifecycle);
        if let Some(retired) = retired {
            retired.remove().map_err(dirty_as_conflict)?;
        }
        Ok(())
    }

    /// The closed session that the tombstone of `id` names; none once its
    /// journal is gone.
    fn recover_deleted(&self, id: &str) -> Result<Option<Arc<Session>>> {
        let (journal, state) = match self.open_managed_journal(id) {
            Ok(opened) => opened,
            Err(_) if !self.path(id).exists() => return Ok(None),
            Err(error) => return Err(error),
        };
        // The earlier lookup saw a tombstone. A later archive with
        // the same ID is a different session, even if already closed.
        if state.delete.is_none() || text(&state.session, "id") != id {
            return Err(SessionError::conflict("session changed while deleting"));
        }
        let session = Session::new(self, journal, Vec::new());
        lock(&session.inner).state = state;
        Ok(Some(session))
    }

    /// Whether `id` still names `session`, checked under the manager fence.
    fn still_deletes(&self, id: &str, session: &Arc<Session>, loaded: bool) -> Result<bool> {
        if loaded {
            return Ok(self
                .loaded(id)
                .is_some_and(|current| Arc::ptr_eq(&current, session)));
        }
        // a recovered tombstone has no map entry to identify its owner.
        // another delete may have released its ID before this fence.
        let file = lock(&session.inner).journal.file;
        match fs::symlink_metadata(self.path(id)) {
            Ok(metadata) if (metadata.dev(), metadata.ino()) == file => Ok(true),
            Ok(_) => Err(SessionError::conflict(
                "session changed while deleting; refresh before retrying",
            )),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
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
        fs::remove_file(self.path(id))?;
        fs::File::open(&self.config.directory)?.sync_all()?;
        lock(&self.sessions).remove(id);
        self.catalog_changed(id);
        // viewers waiting for a change attach again, and find it gone.
        self.release_parked(id);
        lock(&session.inner).broken = Some(SessionError::closed());
        Ok(())
    }
}

fn deletion_description(state: &crate::AuthoritativeState) -> Result<serde_json::Value> {
    crate::refuse_disabled_reclaim(state)?;
    crate::assistant::refuse_delete(&state.session)?;
    if !state.closed {
        return Err(SessionError::conflict(
            "archive the session before deleting it",
        ));
    }
    let mut description = state.session.clone();
    match state.archive_volume_cleanup() {
        // no proof of creation was recorded, as when the server died between
        // publishing the workspace and recording it, or on a filesystem
        // without extended attributes. archive then keeps the workspace for
        // good, so an explicit delete removes it, as after an older archive.
        Some("pending") if state.creation_ownership().is_none() => {}
        Some("pending" | "retired") => {
            return Err(SessionError::conflict(
                "complete archived workspace cleanup before deleting the session",
            ));
        }
        Some("reclaimed" | "absent") => description["volume"] = serde_json::Value::Null,
        _ => {}
    }
    Ok(description)
}

impl Session {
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
}

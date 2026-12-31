//! Load, recover, and publish a live session owner.

use crate::{
    AppendClass, Arc, Inner, Manager, Ordering, Result, Session, SessionError, fs, json, lock,
    recorded_usage, text, validate_id,
};

impl Manager {
    /// The loaded session `id`, loading it if needed. The journal is read,
    /// replayed, and recovered outside the operation lock, under a
    /// reservation of `id`.
    pub fn get(&self, id: &str) -> Result<Arc<Session>> {
        validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            return Ok(session);
        }
        let operation = self.admit(id);
        if let Some(session) = self.loaded(id) {
            return Ok(session);
        }
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let reservation = self.operations.reserve(operation, id);
        let running = reservation.run();
        // a fence (fork, delete) may have loaded `id` while this waited for
        // a slot.
        if let Some(session) = self.loaded(id) {
            return Ok(session);
        }
        let session = self.open_and_publish(id);
        drop(running);
        drop(reservation);
        session
    }

    /// Load under a running reservation or the exclusive operation fence.
    pub(super) fn open_and_publish(&self, id: &str) -> Result<Arc<Session>> {
        let session = self.open_session(id)?;
        self.publish_loaded(id, &session)?;
        Ok(session)
    }

    /// `get` for a caller that holds the operation fence.
    pub(super) fn load_locked(&self, id: &str) -> Result<Arc<Session>> {
        self.open_and_publish(id)
    }

    /// Load an existing session if needed. The caller holds `self.operation()`.
    /// A missing file is distinct from a load error.
    pub(super) fn load_existing_under_fence(&self, id: &str) -> Result<Option<Arc<Session>>> {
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

    /// Open, replay, and recover the journal of `id`.
    pub(super) fn open_session(&self, id: &str) -> Result<Arc<Session>> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let path = self.path(id);
        let (journal, state) = match self.open_managed_journal(id) {
            Ok(opened) => opened,
            Err(_) if matches!(path.try_exists(), Ok(false)) => {
                return Err(SessionError::not_found());
            }
            Err(error) => return Err(error),
        };
        if journal.is_empty() {
            drop(journal);
            fs::remove_file(self.path(id))?;
            self.catalog_changed(id);
            return Err(SessionError::not_found());
        }
        // a session unloaded while idle keeps its environment.
        let kept = lock(&self.environments).get(id).cloned();
        let environment =
            kept.unwrap_or_else(|| self.share_environment(ev_provider::environment().collect()));
        let session = Session::with_environment(self, journal, environment);
        {
            let mut owner = lock(&session.inner);
            owner.state = state;
            self.refresh_assistant(&mut owner.state.session);
            // a session unloaded while idle keeps its controller.
            owner.controller = self.dormancy.controller(id);
            if text(&owner.state.session, "id") != id {
                return Err(SessionError::invalid(
                    "journal session id does not match its filename",
                ));
            }
            if owner.state.session["companion"].is_object() {
                return Err(SessionError::not_found());
            }
            if owner.state.delete.is_some() {
                return Err(SessionError::closed());
            }
            session.recover(&mut owner)?;
        }
        Ok(session)
    }
    /// Record the end of a turn that a stopped server left running, without
    /// keeping the session loaded. A load would also start the subagents
    /// that the turn had asked for but not started; those wait for `get`.
    /// The turn of a loaded session runs, and the journal's writer lock
    /// refuses one that another process still runs.
    pub(crate) fn end_abandoned_turn(&self, id: &str) -> Result<()> {
        let operation = self.admit(id);
        if self.loaded(id).is_some() {
            return Ok(());
        }
        let reservation = self.operations.reserve(operation, id);
        let running = reservation.run();
        if self.loaded(id).is_some() {
            return Ok(());
        }
        let session = self.open_session(id)?;
        let closed = session.shutdown();
        drop(session);
        self.catalog_changed(id);
        drop(running);
        drop(reservation);
        self.signal_changed(id);
        closed
    }
    /// Make a recovered session visible, then resume its children and
    /// bug reports.
    fn publish_loaded(&self, id: &str, session: &Arc<Session>) -> Result<()> {
        if lock(&session.inner)
            .state
            .view
            .delegations()
            .iter()
            .any(|child| !child.machine.is_empty() && !child.terminal())
        {
            self.start_remote_launches()?;
        }
        session.capture_recovered_stops();
        self.insert_loaded(id, session);
        lock(&self.environments).remove(id);
        session.resume_delegations();
        if let Some(service) = &self.config.bugs {
            service.resume(session)?;
        }
        // a terminal result can survive a crash before its follower opens
        // the delivery turn; reload does not start followers for those children.
        session.start_turn();
        self.resume_preparation(session);
        Ok(())
    }
}

impl Session {
    pub(super) fn recover(&self, owner: &mut Inner) -> Result<()> {
        let unfinished: Vec<_> = owner
            .state
            .view
            .shell_processes
            .values()
            .filter(|process| process.end.is_none())
            .map(|process| process.id.clone())
            .collect();
        for id in unfinished {
            self.append(
                owner,
                ev_protocol::TYPE_SHELL_LIFECYCLE,
                "shell_lifecycle",
                json!(ev_protocol::ShellLifecycle {
                    id,
                    time: chrono::Utc::now().into(),
                    phase: ev_protocol::ShellPhase::TrackingLost {
                        reason: "the server restarted; process exit is unknown".into()
                    }
                }),
                AppendClass::Finalization,
            )?;
        }
        if owner.state.turn.is_some() {
            let usage = recorded_usage(owner);
            self.end_turn(
                owner,
                usage,
                Some("the server restarted during this turn"),
                true,
            )?;
        }
        self.recover_voice(owner)?;
        if owner.awaits_first_turn() {
            return Ok(());
        }
        if !owner.state.closed {
            self.discard_interrupted(owner, "the server restarted before this input ran")?;
        }
        self.pause_goal_after_restart(owner)
    }
}

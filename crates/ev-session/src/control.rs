//! Claim or release a session's controller.

use crate::{
    Inner, Result, Session, SessionError, SessionGuard, frame, input, json, lock,
    refuse_disabled_reclaim,
};

/// Whether a client may claim the session.
fn claimable(owner: &Inner) -> bool {
    // a closed pod session whose workspace has not come back is claimed
    // to close it again; nothing else runs in it. closing left it
    // stopping, so that alone does not refuse.
    let unfinished = owner.state.closed
        && owner.state.delete.is_none()
        && owner.state.has_pod()
        && !owner.state.archive_complete();
    !owner.unloaded && (unfinished || !(owner.stopping || owner.state.closed))
}

impl Session {
    pub fn claim(&self, client: &str) -> Result<()> {
        self.claim_guarded(client, None)
    }
    pub fn claim_guarded(&self, client: &str, expected: Option<&str>) -> Result<()> {
        if client.is_empty() {
            return Err(SessionError::invalid("a client identity is required"));
        }
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        refuse_disabled_reclaim(&owner.state)?;
        if owner.cascading {
            return Err(SessionError::conflict("a child stop is in progress"));
        }
        if !claimable(&owner) {
            return Err(SessionError::closed());
        }
        self.claim_locked(&mut owner, client);
        Ok(())
    }
    /// Gives control back, so the next client needs no takeover. Nothing
    /// changes unless `client` holds it: another may have taken it since.
    pub fn release(&self, client: &str, guard: &SessionGuard) -> Result<()> {
        let expected = guard.expected_incarnation.as_deref();
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
        if !client.is_empty() && owner.controller == client {
            self.claim_locked(&mut owner, "");
        }
        Ok(())
    }
    pub(super) fn claim_locked(&self, owner: &mut Inner, client: &str) {
        let changed = owner.controller != client;
        if changed {
            owner.controller_revision += 1;
        }
        client.clone_into(&mut owner.controller);
        lock(&self.subscribers).active = std::time::Instant::now();
        self.summary_changed();
        self.broadcast_live(
            owner,
            frame("control", "control", json!({"client":client})),
            changed,
        );
    }
}

//! Signal cancellation and wait for active session work to settle.

use crate::{Inner, Session};
use std::sync::{MutexGuard, atomic::Ordering};

impl Session {
    /// Cancel the turn and wake whatever waits on it.
    pub(super) fn cancel_work(&self, owner: &Inner) {
        if let Some(cancel) = &owner.cancel {
            cancel.store(true, Ordering::Release);
        }
        self.changed.notify_all();
        self.wake_tools();
    }
    /// Wait until no turn, save or forwarded decision is running.
    pub(super) fn wait_work_settled<'a>(
        &'a self,
        mut owner: MutexGuard<'a, Inner>,
    ) -> MutexGuard<'a, Inner> {
        while owner.cancel.is_some() || owner.saving || owner.forwarding {
            owner = self
                .changed
                .wait(owner)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        owner
    }
    /// Wake tool waits, such as shell observations, and provider calls
    /// to see a cancel flag just set.
    pub(super) fn wake_tools(&self) {
        if let Some(tools) = self.tools.get() {
            tools.wake();
        }
        ev_provider::wake_cancelled();
    }
}

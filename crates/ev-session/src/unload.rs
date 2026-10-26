//! Unloading idle sessions: a loaded session nothing uses leaves the
//! manager's map and closes its journal; the next `get` loads it again
//! through the normal path, where recovery then has nothing to do.
//!
//! An unload holds a reservation of the session's id and runs, as a load
//! does, so no create, load, or fence works on that id meanwhile. With
//! the map locked, it takes the session out only while the map holds its
//! only strong reference, so no caller of `get` still uses it, and only
//! when the session's lock is free and shows it idle. It marks the session
//! unloaded under that lock: an unloaded session appends, publishes, and
//! subscribes nothing, which covers a weak reference upgraded after the
//! check. Its journal releases the writer lock and descriptor before the
//! reservation ends, so the next load opens the journal itself.
use crate::{Arc, Duration, Inner, Manager, Session, lock, operations, text};

/// How long a loaded session stays idle before the background sweep
/// unloads it. Loading a 10k-record journal again takes about 50 ms, so
/// sessions people return to within minutes stay loaded, and finished
/// subagents and left sessions release their memory and descriptor.
pub const UNLOAD_AFTER: Duration = Duration::from_mins(10);

impl Manager {
    /// Unload the loaded sessions idle for at least `idle`; returns how
    /// many it unloaded.
    pub fn unload_idle(&self, idle: Duration) -> usize {
        let candidates: Vec<String> = lock(&self.sessions)
            .iter()
            .filter(|(_, session)| Arc::strong_count(session) == 1)
            .map(|(id, _)| id.clone())
            .collect();
        candidates.iter().filter(|id| self.unload(id, idle)).count()
    }

    /// Unload session `id` if it is loaded and idle for at least `idle`.
    fn unload(&self, id: &str, idle: Duration) -> bool {
        if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        let operation = self.admit(id);
        if !lock(&self.sessions).contains_key(id) {
            return false;
        }
        let reservation = self.operations.reserve(operation, id);
        // fences wait for the run, so lifecycle work never finds the
        // session gone from the map with its journal still open.
        let running = reservation.run();
        let unloaded = self.unload_reserved(id, idle, &running);
        drop(running);
        drop(reservation);
        unloaded
    }

    fn unload_reserved(
        &self,
        id: &str,
        idle: Duration,
        _running: &operations::Running<'_>,
    ) -> bool {
        if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return false;
        }
        let mut sessions = lock(&self.sessions);
        // the map's reference and this one: no caller of `get` holds it.
        let Some(session) = sessions
            .get(id)
            .filter(|session| Arc::strong_count(session) == 1)
            .cloned()
        else {
            return false;
        };
        // a busy session is not idle; never wait for it while running.
        let owner = match session.inner.try_lock() {
            Ok(owner) => Some(owner),
            Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        // a weak reference upgraded since the map check counts too.
        let Some(mut owner) =
            owner.filter(|owner| Arc::strong_count(&session) == 2 && session.idle(owner, idle))
        else {
            return false;
        };
        sessions.remove(id);
        drop(sessions);
        owner.unloaded = true;
        owner.stopping = true;
        session
            .observer_cancel
            .store(true, std::sync::atomic::Ordering::Release);
        owner.journal.detach();
        let summary = std::fs::symlink_metadata(self.path(id))
            .ok()
            .map(|metadata| {
                (
                    crate::stamp(&metadata),
                    crate::summarize(&owner.state, "", 0, "", false),
                )
            });
        // closes the tools' shells and integrations, as shutdown does.
        let _ = session.close_resources(owner);
        if let Some(summary) = summary {
            // listings describe it without folding the journal again.
            let mut peeks = lock(&self.peeks);
            peeks.map.insert(id.to_owned(), summary);
            peeks.changed = true;
        }
        true
    }
}

impl Session {
    /// Whether nothing uses this session and nothing would change when
    /// it loads again: no turn, side question, audit, or forwarded
    /// decision; no subscriber; no queued input or unstarted workflow; no
    /// running child; no live voice, working goal, or pending bug report;
    /// no running shell; no pod; and no activity for `idle`.
    fn idle(&self, owner: &Inner, idle: Duration) -> bool {
        let state = &owner.state;
        let quiet = !owner.unloaded
            && !owner.stopping
            && !owner.closing
            && !owner.saving
            && !owner.auditing
            && !owner.forwarding
            && owner.broken.is_none()
            && !owner.journal.pending()
            && owner.cancel.is_none()
            && owner.side_cancel.is_none()
            && owner.resource_cleanup != crate::ResourceCleanup::Running
            && owner.subscribers.is_empty()
            && owner.active.elapsed() >= idle;
        let settled = state.turn.is_none()
            && state.queue().is_empty()
            && state.voice_live.is_none()
            && state
                .view
                .delegations
                .iter()
                .all(|delegation| delegation.terminal() && delegation.delivered)
            && state
                .view
                .goal
                .as_ref()
                .is_none_or(|goal| goal.status != "working")
            && state
                .bug_reports
                .iter()
                .all(|report| matches!(text(report, "phase"), "submitted" | "dismissed"))
            && state
                .workspace
                .as_ref()
                .is_none_or(|workspace| workspace["ready"] == true)
            && (!state.session["routine"]["input"].is_object()
                || state.seen(text(&state.session["routine"]["input"], "id")))
            // a pod holds remote work and a runner; it stays loaded.
            && !state.session["pod"].is_object();
        quiet
            && settled
            && self
                .tools
                .get()
                .is_none_or(|tools| tools.shell_list().iter().all(|shell| !shell.running))
    }
}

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
//! reservation ends, so the next load opens the journal itself. The
//! session's environment, which its journal does not keep, waits in the
//! manager for that load.
use crate::{
    Arc, AuthoritativeState, Duration, Inner, Manager, ResourceCleanup, Session, lock, operations,
};
use std::sync::{MutexGuard, TryLockError};

/// How long a loaded session stays idle before the background sweep
/// unloads it. Loading a 10k-record journal again takes about 84 ms
/// (`Real 10002`) or 28 ms (`Small 10005`), as `session.load` case
/// `Manager::get` of `bench_server_session_load` measures, so sessions
/// people return to within minutes stay loaded, and finished subagents
/// and left sessions release their memory and descriptor.
pub const UNLOAD_AFTER: Duration = Duration::from_mins(10);

impl Manager {
    /// Unload the loaded sessions idle for at least `idle`; returns the
    /// ids it unloaded.
    pub fn unload_idle(&self, idle: Duration) -> Vec<String> {
        // only the map's reference: no caller of `get` uses these. Weak,
        // so the check below leaves that count as the unload finds it.
        let loaded: Vec<_> = lock(&self.sessions)
            .iter()
            .filter(|(_, session)| Arc::strong_count(session) == 1)
            .map(|(id, session)| (id.clone(), Arc::downgrade(session)))
            .collect();
        // a busy or recent session is skipped without reserving its id;
        // checked outside the map's lock, which every `get` takes.
        let candidates: Vec<String> = loaded
            .into_iter()
            .filter(|(_, session)| {
                session.upgrade().is_some_and(|session| {
                    try_lock(&session).is_some_and(|(owner, _)| session.idle(&owner, idle))
                })
            })
            .map(|(id, _)| id)
            .collect();
        candidates
            .into_iter()
            .filter(|id| self.unload(id, idle))
            .collect()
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
        let Some(session) = unloaded else {
            return false;
        };
        // closing integrations can be slow; the journal is already
        // released, so it needs no slot and holds no fence back.
        let _ = session.close_resources(lock(&session.inner));
        true
    }

    fn unload_reserved(
        &self,
        id: &str,
        idle: Duration,
        _running: &operations::Running<'_>,
    ) -> Option<Arc<Session>> {
        if self.stopped.load(std::sync::atomic::Ordering::Acquire) {
            return None;
        }
        let mut sessions = lock(&self.sessions);
        // the map's reference and this one: no caller of `get` holds it.
        let session = sessions
            .get(id)
            .filter(|session| Arc::strong_count(session) == 1)
            .cloned()?;
        {
            // a busy session is not idle; never wait for it while running.
            let (mut owner, poisoned) = try_lock(&session)?;
            // a weak reference upgraded since the map check counts too.
            if Arc::strong_count(&session) != 2 || !session.idle(&owner, idle) {
                return None;
            }
            sessions.remove(id);
            drop(sessions);
            owner.unloaded = true;
            owner.stopping = true;
            let metadata = owner.journal.metadata();
            // listings and returning viewers describe it without folding
            // the journal again; a poisoned lock may hold a half-applied
            // change, so a listing folds the journal instead.
            if let Some(metadata) = metadata.as_ref().filter(|_| !poisoned) {
                let summary = Arc::new(crate::summarize_durable(&owner.state));
                let mut summaries = self.summaries();
                summaries
                    .map
                    .insert(id.to_owned(), (crate::stamp(metadata), summary));
                summaries.changed = true;
            }
            if let Some(metadata) = &metadata {
                self.dormancy
                    .park(id, &owner.controller, &owner.journal, metadata);
            }
            self.mark(id);
            // once the listing can describe the session unloaded. moved
            // before its summary was kept, a listing in between took the
            // summary kept before it last loaded, and kept showing it, as
            // nothing else would move the generation.
            self.generation
                .fetch_add(1, std::sync::atomic::Ordering::Release);
            // passive subscribers drain their queues, then attach again.
            session.end_subscriptions(&owner);
            session.observer_cancel.set();
            owner.journal.detach();
            lock(&self.environments).insert(id.to_owned(), owner.environment.clone());
            session.changed.notify_all();
        }
        Some(session)
    }
}

/// Whether `state` leaves nothing to do when its session loads: no turn,
/// queued input; no live voice, running child,
/// working goal, or pending bug report; no unready workspace; no pod,
/// which holds remote work and a runner.
pub(crate) fn settled(state: &AuthoritativeState) -> bool {
    state
        .view
        .shell_processes
        .values()
        .all(|process| process.end.is_some())
        && state.turn.is_none()
        && state.queue().is_empty()
        && state.voice_live.is_none()
        && state
            .view
            .delegations()
            .iter()
            .all(|delegation| delegation.terminal() && delegation.delivered)
        && state
            .view
            .goal
            .as_ref()
            .is_none_or(|goal| goal.status != "working")
        && state.bug_reports.iter().all(crate::bugs::finished)
        && !state.workspace_pending()
        && !state.has_pod()
}
/// The session's lock if it is free, and whether it was poisoned.
fn try_lock(session: &Session) -> Option<(MutexGuard<'_, Inner>, bool)> {
    match session.inner.try_lock() {
        Ok(owner) => Some((owner, false)),
        Err(TryLockError::Poisoned(error)) => Some((error.into_inner(), true)),
        Err(TryLockError::WouldBlock) => None,
    }
}

impl Session {
    /// Whether nothing uses this session and nothing would change when
    /// it loads again: no turn, audit, or forwarded
    /// decision; no subscriber but passive ones, such as viewers, whom
    /// the unload ends; no queued input; no
    /// running child; no live voice, working goal, or pending bug report;
    /// no shell running or with output not yet read; no open browser or
    /// desktop; no pod; and no activity for `idle`.
    pub(crate) fn idle(&self, owner: &Inner, idle: Duration) -> bool {
        let state = &owner.state;
        // Close leaves the admission fences set. After local teardown they
        // can be ignored, unless an unfinished archive still needs to
        // remember which client was allowed to retry with a refreshed turn.
        let finished_close = state.closed
            && owner.resource_cleanup == ResourceCleanup::Complete
            && (owner.refreshed_archive_client.is_none() || state.archive_complete());
        let quiet = !owner.unloaded
            && ((!owner.stopping && !owner.closing) || finished_close)
            && !owner.cascading
            && !owner.saving
            && !owner.forwarding
            && owner.broken.is_none()
            && !owner.journal.pending()
            && owner.cancel.is_none()
            && owner.resource_cleanup != ResourceCleanup::Running
            && {
                let registry = lock(&self.subscribers);
                registry
                    .senders
                    .values()
                    .all(|subscriber| subscriber.lag.passive)
                    && registry.active.elapsed() >= idle
            };
        quiet
            && settled(state)
            && self
                .tools
                .get()
                .is_none_or(|tools| tools.shells_settled() && !tools.in_use())
    }
}

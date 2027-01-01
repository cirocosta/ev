//! Stop manager work and close session journals after resource cleanup.

#[cfg(test)]
use crate::lifecycle;
use crate::{Inner, Manager, Result, Session, lock, summary::durable_catalog_row};
use std::{
    sync::{Mutex, MutexGuard, atomic::Ordering},
    thread,
};

/// How many sessions close at once. Each waits up to 2 s for its commands to
/// end, and a client waits 15 s for the server.
const CLOSING: usize = 32;

impl Manager {
    pub fn shutdown(&self) -> Result<()> {
        self.stopped.store(true, Ordering::Release);
        // launches still waiting resume when their parents load again.
        self.launches.stop();
        self.followers.stop();
        // Let private fork staging clean up before another manager can open this directory.
        #[cfg(test)]
        if let Some(hook) = lifecycle::BEFORE_FORK_STAGING_DRAIN.take() {
            hook();
        }
        drop(lock(&self.fork_staging));
        let operation = self.operation();
        let sessions: Vec<_> = lock(&self.sessions)
            .iter()
            .map(|(id, session)| (id.clone(), session.clone()))
            .collect();
        drop(operation);
        let mut failure = None;
        if let Some(service) = &self.config.bugs
            && let Err(error) = service.shutdown()
        {
            failure = Some(error);
        }
        // Let every session start winding down before waiting on any of them.
        for (_, session) in &sessions {
            session.signal_shutdown(&mut lock(&session.inner));
        }
        let helpers = sessions.len().min(CLOSING).saturating_sub(1);
        let sessions = Mutex::new(sessions.into_iter());
        let failure = Mutex::new(failure);
        let close = || {
            loop {
                let Some((id, session)) = lock(&sessions).next() else {
                    return;
                };
                match session.finish_shutdown(lock(&session.inner), |owner| {
                    if session.inner.is_poisoned() {
                        return None;
                    }
                    let metadata = owner.journal.metadata()?;
                    durable_catalog_row(owner, &metadata)
                }) {
                    Ok(row) => self.retire_catalog_row(&id, row),
                    Err(error) => *lock(&failure) = Some(error),
                }
            }
        };
        thread::scope(|scope| {
            for _ in 0..helpers {
                // this thread closes what a helper that cannot start would.
                let _ = thread::Builder::new().spawn_scoped(scope, close);
            }
            close();
        });
        self.flush_catalog();
        if let Some(error) = lock(&failure).take() {
            Err(error)
        } else {
            Ok(())
        }
    }
}

impl Session {
    pub(super) fn shutdown(&self) -> Result<()> {
        let mut owner = lock(&self.inner);
        self.signal_shutdown(&mut owner);
        self.finish_shutdown(owner, |_| ())
    }
    fn signal_shutdown(&self, owner: &mut Inner) {
        owner.stopping = true;
        self.observer_cancel.set();
        owner.cancel_preparation();
        self.cancel_work(owner);
    }
    fn finish_shutdown<'a, T>(
        &'a self,
        owner: MutexGuard<'a, Inner>,
        capture: impl FnOnce(&Inner) -> T,
    ) -> Result<T> {
        let owner = self.wait_work_settled(owner);
        self.end_subscriptions(&owner);
        // cleanup joins autonomous lifecycle publishers, which need the inner lock
        // and a writable journal even after logical close.
        let cleanup = self.close_resources(owner);
        let mut owner = lock(&self.inner);
        let observation = capture(&owner);
        let journal = owner.journal.close();
        cleanup.and(journal).map(|()| observation)
    }
}

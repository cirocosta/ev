//! The manager's operation lock: per-id admissions for creates and loads,
//! and an exclusive fence for lifecycle work.
//!
//! A create or load reserves its id under the lock, then opens, replays,
//! or writes the journal without it, so different ids proceed in parallel
//! and the same id has one writer. Lifecycle work (archive, delete, fork,
//! volumes, mail, shutdown) fences: it waits until no create or load is in
//! flight and holds the lock for its whole operation, as before. New
//! admissions wait while a fence waits, so a stream of creates cannot
//! starve it.
use std::collections::HashSet;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
pub(crate) struct Operations {
    state: Mutex<Admissions>,
    /// Signalled when a reservation ends.
    settled: Condvar,
}

#[derive(Default)]
pub(crate) struct Admissions {
    /// Ids whose create or load runs outside the lock.
    pending: HashSet<String>,
    /// Fences waiting for `pending` to drain.
    fences: usize,
}

pub(crate) type Operation<'a> = MutexGuard<'a, Admissions>;

impl Operations {
    fn lock(&self) -> Operation<'_> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock with no create or load in flight.
    pub(crate) fn fence(&self) -> Operation<'_> {
        let mut state = self.lock();
        state.fences += 1;
        let mut state = self
            .settled
            .wait_while(state, |state| !state.pending.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        state.fences -= 1;
        // admissions wait for no fence; they wake now and take the lock
        // once this guard drops.
        self.settled.notify_all();
        state
    }

    /// The lock for a create or load of `id`, once no fence waits and no
    /// other create or load of `id` is in flight.
    pub(crate) fn admit(&self, id: &str) -> Operation<'_> {
        let state = self.lock();
        self.settled
            .wait_while(state, |state| {
                state.fences > 0 || state.pending.contains(id)
            })
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserve `id` and release the lock: until the reservation drops,
    /// admissions of `id` and fences wait.
    pub(crate) fn reserve<'a>(&'a self, mut operation: Operation<'a>, id: &str) -> Reservation<'a> {
        operation.pending.insert(id.to_owned());
        drop(operation);
        Reservation {
            operations: self,
            id: id.to_owned(),
        }
    }
}

/// An id a create or load works on outside the lock. Publish the session
/// in the manager's map before dropping it.
pub(crate) struct Reservation<'a> {
    operations: &'a Operations,
    id: String,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.operations.lock().pending.remove(&self.id);
        self.operations.settled.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn a_fence_waits_for_reservations_and_blocks_new_admissions() {
        let operations = Arc::new(Operations::default());
        let reservation = operations.reserve(operations.admit("a"), "a");
        // another id is admitted while "a" is reserved.
        drop(operations.admit("b"));
        let fenced = Arc::new(AtomicBool::new(false));
        let fence = thread::spawn({
            let (operations, fenced) = (operations.clone(), fenced.clone());
            move || {
                let _fence = operations.fence();
                fenced.store(true, Ordering::Release);
                thread::sleep(Duration::from_millis(20));
                fenced.store(false, Ordering::Release);
            }
        });
        while operations.lock().fences == 0 {
            thread::yield_now();
        }
        let admitted = thread::spawn({
            let (operations, fenced) = (operations.clone(), fenced.clone());
            move || {
                let _operation = operations.admit("c");
                // admitted only after the fence acquired and released.
                assert!(!fenced.load(Ordering::Acquire));
            }
        });
        thread::sleep(Duration::from_millis(20));
        assert!(!fenced.load(Ordering::Acquire), "the fence waits for a");
        drop(reservation);
        fence.join().unwrap();
        admitted.join().unwrap();
    }

    #[test]
    fn the_same_id_waits_for_its_reservation() {
        let operations = Arc::new(Operations::default());
        let reservation = operations.reserve(operations.admit("a"), "a");
        let released = Arc::new(AtomicBool::new(false));
        let waiter = thread::spawn({
            let (operations, released) = (operations.clone(), released.clone());
            move || {
                drop(operations.admit("a"));
                assert!(released.load(Ordering::Acquire));
            }
        });
        thread::sleep(Duration::from_millis(20));
        released.store(true, Ordering::Release);
        drop(reservation);
        waiter.join().unwrap();
    }
}

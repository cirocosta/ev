//! The manager's operation lock: per-id admissions for creates and loads,
//! a bound on their file work, and an exclusive fence for lifecycle work.
//!
//! A create, load, unload, or mail to an unloaded session reserves its id
//! under the lock, waits for one of `WORKERS` slots, then opens, replays,
//! or writes the journal without the lock, so different ids proceed in
//! parallel and the same id has one writer. Lifecycle work (archive,
//! delete, fork, volumes, shutdown) fences: it waits until no create or
//! load runs and holds the lock for its whole operation, as before. A reservation still waiting for a slot
//! does not hold a fence back, so a burst of queued loads cannot stall
//! lifecycle work; once it runs, it rechecks what a fence may have created
//! or loaded meanwhile. New admissions and runs wait while a fence waits,
//! so a stream of creates cannot starve it.
use std::collections::HashSet;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// Loads and create discoveries that may run at once. A load reads a
/// whole journal and a discovery runs `git`, so a burst of child launches
/// stays bounded, as the old single lock bounded it to one.
pub(crate) const WORKERS: usize = 16;

#[derive(Default)]
pub(crate) struct Operations {
    state: Mutex<Admissions>,
    /// Signalled when a reservation or a fence ends, and when the last run
    /// ends while a fence waits.
    settled: Condvar,
    /// Signalled when a slot frees or a fence ends.
    freed: Condvar,
}

#[derive(Default)]
pub(crate) struct Admissions {
    /// Ids a create or load works on outside the lock.
    reserved: HashSet<String>,
    /// Reserved creates and loads doing file work; fences wait for none.
    running: usize,
    /// Of `running`, those holding one of `WORKERS` slots.
    slots: usize,
    /// Fences waiting for `running` to drain.
    fences: usize,
    #[cfg(test)]
    waiting: std::collections::HashMap<String, usize>,
}

pub(crate) type Operation<'a> = MutexGuard<'a, Admissions>;

impl Operations {
    fn lock(&self) -> Operation<'_> {
        crate::lock(&self.state)
    }

    /// The lock with no create or load running.
    pub(crate) fn fence(&self) -> Operation<'_> {
        let mut state = self.lock();
        state.fences += 1;
        let mut state = self
            .settled
            .wait_while(state, |state| state.running > 0)
            .unwrap_or_else(PoisonError::into_inner);
        state.fences -= 1;
        // admissions and runs wait for no fence; they wake now and take
        // the lock once this guard drops.
        self.settled.notify_all();
        self.freed.notify_all();
        state
    }

    /// The lock for a create or load of `id`, once no fence waits and no
    /// other create or load of `id` is in flight.
    pub(crate) fn admit(&self, id: &str) -> Operation<'_> {
        let state = self.lock();
        #[cfg(test)]
        let state = {
            let mut state = state;
            *state.waiting.entry(id.to_owned()).or_default() += 1;
            self.settled.notify_all();
            state
        };
        let state = self
            .settled
            .wait_while(state, |state| {
                state.fences > 0 || state.reserved.contains(id)
            })
            .unwrap_or_else(PoisonError::into_inner);
        #[cfg(test)]
        let state = {
            let mut state = state;
            let count = state.waiting.get_mut(id).unwrap();
            *count -= 1;
            if *count == 0 {
                state.waiting.remove(id);
            }
            state
        };
        state
    }

    #[cfg(test)]
    pub(crate) fn wait_for_admission_waiter(&self, id: &str) -> bool {
        let (state, _) = self
            .settled
            .wait_timeout_while(self.lock(), std::time::Duration::from_secs(5), |state| {
                !state.waiting.contains_key(id)
            })
            .unwrap_or_else(PoisonError::into_inner);
        state.waiting.contains_key(id)
    }

    /// Reserve `id` and release the lock: until the reservation drops,
    /// admissions of `id` wait.
    pub(crate) fn reserve<'a>(&'a self, mut operation: Operation<'a>, id: &str) -> Reservation<'a> {
        operation.reserved.insert(id.to_owned());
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

impl<'a> Reservation<'a> {
    /// Wait for a slot, while no fence waits, and run: fences wait until
    /// the run drops. A fence may have created or loaded the reserved id
    /// before this returns.
    pub(crate) fn run(&self) -> Running<'a> {
        let operations = self.operations;
        let state = operations.lock();
        let mut state = operations
            .freed
            .wait_while(state, |state| state.fences > 0 || state.slots >= WORKERS)
            .unwrap_or_else(PoisonError::into_inner);
        state.running += 1;
        state.slots += 1;
        Running {
            operations,
            slot: true,
        }
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        self.operations.lock().reserved.remove(&self.id);
        self.operations.settled.notify_all();
    }
}

/// File work for a reservation; fences wait until it drops.
pub(crate) struct Running<'a> {
    operations: &'a Operations,
    slot: bool,
}

impl Running<'_> {
    /// Free the slot but keep fences out, for work that needs no bound.
    pub(crate) fn leave_slot(&mut self) {
        if std::mem::take(&mut self.slot) {
            self.operations.lock().slots -= 1;
            self.operations.freed.notify_one();
        }
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let mut state = self.operations.lock();
        state.running -= 1;
        if self.slot {
            state.slots -= 1;
            self.operations.freed.notify_one();
        }
        if state.running == 0 && state.fences > 0 {
            self.operations.settled.notify_all();
        }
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
    fn a_fence_waits_for_runs_and_blocks_new_admissions() {
        let operations = Arc::new(Operations::default());
        let reservation = operations.reserve(operations.admit("a"), "a");
        let running = reservation.run();
        // another id is admitted while "a" runs.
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
        drop(running);
        drop(reservation);
        fence.join().unwrap();
        admitted.join().unwrap();
    }

    #[test]
    fn a_fence_waits_for_running_loads_not_queued_ones() {
        let operations = Arc::new(Operations::default());
        let holders: Vec<_> = (0..WORKERS)
            .map(|n| operations.reserve(operations.admit(&n.to_string()), &n.to_string()))
            .collect();
        let held: Vec<_> = holders.iter().map(Reservation::run).collect();
        let queued = thread::spawn({
            let operations = operations.clone();
            move || {
                let reservation = operations.reserve(operations.admit("queued"), "queued");
                drop(reservation.run());
            }
        });
        while !operations.lock().reserved.contains("queued") {
            thread::yield_now();
        }
        let fence = thread::spawn({
            let operations = operations.clone();
            move || {
                let fence = operations.fence();
                // the queued load is still reserved but does not hold the
                // fence back.
                assert!(fence.reserved.contains("queued"));
                assert_eq!((fence.running, fence.slots), (0, 0));
            }
        });
        while operations.lock().fences == 0 {
            thread::yield_now();
        }
        thread::sleep(Duration::from_millis(20));
        assert!(!fence.is_finished(), "the fence waits for running loads");
        drop(held);
        fence.join().unwrap();
        queued.join().unwrap();
        drop(holders);
        let state = operations.lock();
        assert!(state.reserved.is_empty());
        assert_eq!((state.running, state.slots, state.fences), (0, 0, 0));
    }

    #[test]
    fn runs_are_bounded_and_a_left_slot_still_holds_fences() {
        let operations = Operations::default();
        let ids: Vec<_> = (0..=WORKERS).map(|n| n.to_string()).collect();
        let reservations: Vec<_> = ids
            .iter()
            .map(|id| operations.reserve(operations.admit(id), id))
            .collect();
        let mut held: Vec<_> = reservations[..WORKERS]
            .iter()
            .map(Reservation::run)
            .collect();
        thread::scope(|scope| {
            let waiter = scope.spawn(|| drop(reservations[WORKERS].run()));
            thread::sleep(Duration::from_millis(20));
            assert!(!waiter.is_finished(), "a run over the bound waits");
            held[0].leave_slot();
            waiter.join().unwrap();
        });
        assert_eq!(operations.lock().slots, WORKERS - 1);
        // a run that left its slot still holds a fence back.
        let first = held.remove(0);
        drop(held);
        thread::scope(|scope| {
            let fence = scope.spawn(|| drop(operations.fence()));
            thread::sleep(Duration::from_millis(20));
            assert!(!fence.is_finished(), "the fence waits for the run");
            drop(first);
            fence.join().unwrap();
        });
        drop(reservations);
        let state = operations.lock();
        assert_eq!((state.running, state.slots), (0, 0));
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

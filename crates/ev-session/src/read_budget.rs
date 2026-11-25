//! Shared admission and execution bounds for deferred local reads.

use crate::{Arc, Condvar, Mutex, lock};
use std::time::Duration;

const ACTIVE: usize = 16;
const OUTSTANDING: usize = 64;

/// Shared by sessions belonging to one Config. Ordinary tools keep their policy.
pub struct ReadBudget {
    state: Mutex<State>,
    changed: Condvar,
    active_limit: usize,
    outstanding_limit: usize,
}

#[derive(Default)]
struct State {
    active: usize,
    outstanding: usize,
    generation: u64,
}

impl Default for ReadBudget {
    fn default() -> Self {
        Self::new(ACTIVE, OUTSTANDING)
    }
}

impl ReadBudget {
    pub(crate) fn new(active_limit: usize, outstanding_limit: usize) -> Self {
        assert!(active_limit > 0 && outstanding_limit >= active_limit);
        Self {
            state: Mutex::new(State::default()),
            changed: Condvar::new(),
            active_limit,
            outstanding_limit,
        }
    }

    pub(crate) fn reserve(self: &Arc<Self>, count: usize) -> Result<Reservation, String> {
        let mut state = lock(&self.state);
        if count > self.outstanding_limit.saturating_sub(state.outstanding) {
            return Err(format!(
                "deferred reads exceed {} shared outstanding calls",
                self.outstanding_limit
            ));
        }
        state.outstanding += count;
        Ok(Reservation {
            budget: self.clone(),
            count,
        })
    }

    pub(crate) fn try_start(self: &Arc<Self>) -> Option<Permit> {
        let mut state = lock(&self.state);
        if state.active >= self.active_limit {
            return None;
        }
        state.active += 1;
        Some(Permit {
            budget: self.clone(),
        })
    }

    pub(crate) fn generation(&self) -> u64 {
        lock(&self.state).generation
    }

    /// Worker completions and capacity changes wake waiters without polling.
    pub(crate) fn notify(&self) {
        let mut state = lock(&self.state);
        state.generation = state.generation.wrapping_add(1);
        self.changed.notify_all();
    }

    /// The timeout only rechecks external cancellation/steering.
    pub(crate) fn wait(&self, generation: u64) {
        let state = lock(&self.state);
        if state.generation == generation {
            drop(
                self.changed
                    .wait_timeout(state, Duration::from_millis(10))
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    }
}

pub(crate) struct Reservation {
    budget: Arc<ReadBudget>,
    count: usize,
}

impl Reservation {
    pub(crate) fn complete(&mut self) {
        assert!(self.count > 0);
        self.count -= 1;
        let mut state = lock(&self.budget.state);
        state.outstanding -= 1;
        state.generation = state.generation.wrapping_add(1);
        self.budget.changed.notify_all();
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.count == 0 {
            return;
        }
        let mut state = lock(&self.budget.state);
        state.outstanding -= self.count;
        state.generation = state.generation.wrapping_add(1);
        self.budget.changed.notify_all();
    }
}

/// Retained by the coordinator until the associated thread has been joined.
pub(crate) struct Permit {
    budget: Arc<ReadBudget>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = lock(&self.budget.state);
        state.active -= 1;
        state.generation = state.generation.wrapping_add(1);
        self.budget.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservation_and_active_capacity_have_distinct_lifetimes() {
        let budget = Arc::new(ReadBudget::new(1, 2));
        let mut reserved = budget.reserve(2).unwrap();
        assert!(budget.reserve(1).is_err());
        let permit = budget.try_start().unwrap();
        assert!(budget.try_start().is_none());
        drop(permit);
        assert!(budget.try_start().is_some());
        assert!(budget.reserve(1).is_err());
        reserved.complete();
        let mut another = budget.reserve(1).unwrap();
        let generation = budget.generation();
        drop(reserved);
        assert_eq!(lock(&budget.state).outstanding, 1);
        assert_eq!(budget.generation(), generation + 1);
        another.complete();
        let generation = budget.generation();
        drop(another);
        assert_eq!(budget.generation(), generation);
        assert_eq!(lock(&budget.state).outstanding, 0);
        assert_eq!(lock(&budget.state).active, 0);
    }
}

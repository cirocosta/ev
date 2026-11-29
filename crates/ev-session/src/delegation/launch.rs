//! Capacity accounting for remote dispatch, independent of tree reservations.
use crate::{Arc, Duration, Session, Value, lock};
use std::collections::HashMap;
use std::sync::Weak;
use std::sync::{Condvar, Mutex};

const RUNNING: usize = 8;
const PER_ROUTE: usize = 2;
const WAITING: usize = 32;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pub parent: String,
    pub child: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lane {
    Waiting,
    Running,
    Observing,
}

struct Entry {
    route: String,
    lane: Lane,
}

#[derive(Default)]
struct State {
    entries: HashMap<Key, Entry>,
    stopped: bool,
    generation: u64,
}

#[derive(Default)]
pub(crate) struct Launches {
    state: Mutex<State>,
    wake: Condvar,
    pub(super) started: Mutex<bool>,
    pub(super) ready: Mutex<Vec<Job>>,
    #[cfg(test)]
    spawn_failure: Mutex<Vec<std::sync::mpsc::Sender<std::time::Instant>>>,
}

pub(super) struct Job {
    pub session: Weak<Session>,
    pub intent: Value,
    pub stopped: bool,
    pub claim: Claim,
}

pub(super) enum Refusal {
    Duplicate,
    Full,
    Stopped,
}

pub(super) struct Claim {
    launches: Arc<Launches>,
    key: Key,
}

impl State {
    fn can_admit(&self, route: &str) -> bool {
        let mut slots = HashMap::new();
        let mut running = 0;
        for entry in self.entries.values().filter(|e| e.lane == Lane::Running) {
            *slots.entry(entry.route.as_str()).or_insert(0) += 1;
            running += 1;
        }
        // reserve only slots that existing waiters can actually use.
        for entry in self.entries.values().filter(|e| e.lane == Lane::Waiting) {
            let count = slots.entry(entry.route.as_str()).or_insert(0);
            if *count < PER_ROUTE {
                *count += 1;
                running += 1;
            }
            if running >= RUNNING {
                return false;
            }
        }
        running < RUNNING && slots.get(route).copied().unwrap_or(0) < PER_ROUTE
    }

    fn can_run(&self, route: &str) -> bool {
        let running = self.entries.values().filter(|e| e.lane == Lane::Running);
        running.clone().count() < RUNNING
            && running.filter(|e| e.route == route).count() < PER_ROUTE
    }
}

impl Launches {
    pub(super) fn claim(self: &Arc<Self>, key: Key, route: &str) -> Result<Claim, Refusal> {
        let mut state = lock(&self.state);
        if state.stopped {
            return Err(Refusal::Stopped);
        }
        if state.entries.contains_key(&key) {
            return Err(Refusal::Duplicate);
        }
        let route = route.trim_end_matches('.').to_ascii_lowercase();
        let lane = if state.can_admit(&route) {
            Lane::Running
        } else if state
            .entries
            .values()
            .filter(|e| e.lane == Lane::Waiting)
            .count()
            < WAITING
        {
            Lane::Waiting
        } else {
            return Err(Refusal::Full);
        };
        state.entries.insert(key.clone(), Entry { route, lane });
        Ok(Claim {
            launches: self.clone(),
            key,
        })
    }

    #[cfg(test)]
    pub(crate) fn counts(&self) -> (usize, usize) {
        let state = lock(&self.state);
        let count = |lane| {
            state
                .entries
                .values()
                .filter(|entry| entry.lane == lane)
                .count()
        };
        (count(Lane::Running), count(Lane::Waiting))
    }

    #[cfg(test)]
    pub(crate) fn fail_next_spawn(&self, failed: std::sync::mpsc::Sender<std::time::Instant>) {
        lock(&self.spawn_failure).push(failed);
    }

    pub(super) fn spawn(
        #[cfg(test)] launches: &Self,
        work: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        #[cfg(test)]
        if let Some(failed) = lock(&launches.spawn_failure).pop() {
            drop(work);
            let _ = failed.send(std::time::Instant::now());
            return Err(std::io::Error::other(
                "injected remote worker startup failure",
            ));
        }
        std::thread::Builder::new()
            .name("remote-delegation".into())
            .spawn(work)?;
        Ok(())
    }

    pub(crate) fn dirty(&self) {
        self.signal(&mut lock(&self.state));
    }

    fn signal(&self, state: &mut State) {
        state.generation = state.generation.wrapping_add(1);
        self.wake.notify_all();
    }

    pub(crate) fn stop(&self) {
        let mut ready = lock(&self.ready);
        let mut state = lock(&self.state);
        state.stopped = true;
        self.signal(&mut state);
        drop(state);
        ready.clear();
    }

    pub(super) fn publish(&self, job: Job) {
        let mut ready = lock(&self.ready);
        if self.generation().is_some() {
            ready.push(job);
            self.dirty();
        }
    }

    pub(super) fn generation(&self) -> Option<u64> {
        let state = lock(&self.state);
        (!state.stopped).then_some(state.generation)
    }

    pub(super) fn wait(&self, generation: u64, timeout: Option<Duration>) {
        let pending = |state: &mut State| !state.stopped && state.generation == generation;
        let state = lock(&self.state);
        if let Some(timeout) = timeout {
            drop(self.wake.wait_timeout_while(state, timeout, pending));
        } else {
            drop(self.wake.wait_while(state, pending));
        }
    }
}

impl Claim {
    pub(super) fn waiting(&self) -> bool {
        lock(&self.launches.state).entries[&self.key].lane == Lane::Waiting
    }

    pub(super) fn active(&self) -> bool {
        self.launches.generation().is_some()
    }

    pub(super) fn try_run(&self) -> bool {
        let mut state = lock(&self.launches.state);
        if state.stopped {
            return false;
        }
        let entry = &state.entries[&self.key];
        if entry.lane == Lane::Running {
            return true;
        }
        if entry.lane == Lane::Waiting && state.can_run(&entry.route) {
            state.entries.get_mut(&self.key).unwrap().lane = Lane::Running;
            self.launches.signal(&mut state);
            return true;
        }
        false
    }

    pub(super) fn observe(&self) {
        let mut state = lock(&self.launches.state);
        state.entries.get_mut(&self.key).unwrap().lane = Lane::Observing;
        self.launches.signal(&mut state);
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut state = lock(&self.launches.state);
        state.entries.remove(&self.key);
        self.launches.signal(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_waiting_lane_does_not_block_an_independent_route() {
        let launches = Arc::new(Launches::default());
        let key = |i: usize| Key {
            parent: "parent".into(),
            child: i.to_string(),
        };
        let a: Vec<_> = (0..34)
            .map(|i| launches.claim(key(i), "a").ok().unwrap())
            .collect();
        assert!(a[0].try_run());
        assert!(a[1].try_run());
        assert!(a[2..].iter().all(|claim| !claim.try_run()));
        assert!(matches!(launches.claim(key(34), "a"), Err(Refusal::Full)));
        a[0].observe();
        let b = launches.claim(key(35), "b").ok().unwrap();
        assert!(b.try_run());
        let generation = launches.generation();
        assert!(a[2].try_run());
        assert_ne!(generation, launches.generation());
        assert!(matches!(
            launches.claim(key(0), "a"),
            Err(Refusal::Duplicate)
        ));
    }
}

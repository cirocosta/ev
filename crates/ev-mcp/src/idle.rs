//! Servers kept between a session's turns, and the one thread that stops
//! servers: those idle too long, those past the cap, and those a turn
//! gives up, so that no turn waits for a server to exit.
use crate::{Entry, runtime::Catalog, transport::Connection};
use std::{
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

/// How long a server stays started after the end of the last turn that
/// used it. A turn that follows within minutes, as turns do while someone
/// works, finds it started and listed; a session left alone releases its
/// processes.
pub(crate) const IDLE: Duration = Duration::from_mins(5);
/// Idle servers kept across all sessions; past it the one idle longest
/// stops first. The configuration allows 32 servers in one session.
pub(crate) const MAX_IDLE: usize = 32;

/// How long a close waits for the pool's thread to finish a stop: one
/// stop takes the 50 ms grace and at most 2 s to reap.
const SETTLE: Duration = Duration::from_secs(3);

/// A started server as a turn left it.
pub(crate) struct Kept {
    pub entry: Entry,
    pub connection: Connection,
    pub tools: Option<Catalog>,
    /// When the last turn that used it ended.
    pub used: Instant,
}
struct Parked {
    owner: u64,
    kept: Kept,
}
pub(crate) struct Pool {
    state: Mutex<State>,
    wake: Condvar,
    /// Wakes a close waiting for the thread to finish its stops.
    settled: Condvar,
}
struct State {
    parked: Vec<Parked>,
    /// Servers asked to exit, with their owners, for the thread to stop.
    stopping: Vec<(u64, Connection)>,
    /// The owners of the servers the thread is stopping now.
    busy: Vec<u64>,
    running: bool,
}
pub(crate) static POOL: Pool = Pool::new();

impl Pool {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                parked: Vec::new(),
                stopping: Vec::new(),
                busy: Vec::new(),
                running: false,
            }),
            wake: Condvar::new(),
            settled: Condvar::new(),
        }
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Keep `kept` for the next turn of `owner`.
    pub(crate) fn park(&'static self, owner: u64, kept: Kept) {
        let mut state = self.lock();
        state.parked.push(Parked { owner, kept });
        if state.parked.len() > MAX_IDLE
            && let Some(oldest) = (0..state.parked.len()).min_by_key(|&i| state.parked[i].kept.used)
        {
            let parked = state.parked.swap_remove(oldest);
            let mut connection = parked.kept.connection;
            connection.terminate();
            state.stopping.push((parked.owner, connection));
        }
        self.notify(state);
    }
    /// Take back the server `name` that `owner` parked, for its use.
    pub(crate) fn take(&self, owner: u64, name: &str) -> Option<Kept> {
        let mut state = self.lock();
        let index = state
            .parked
            .iter()
            .position(|p| p.owner == owner && p.kept.entry.name == name)?;
        Some(state.parked.swap_remove(index).kept)
    }
    /// Stop the servers `owner` parked whose entries `keep` refuses.
    pub(crate) fn retain(&'static self, owner: u64, keep: impl Fn(&Entry) -> bool) {
        let mut state = self.lock();
        let mut index = 0;
        let mut stopped = false;
        while index < state.parked.len() {
            let parked = &state.parked[index];
            if parked.owner != owner || keep(&parked.kept.entry) {
                index += 1;
                continue;
            }
            let mut connection = state.parked.swap_remove(index).kept.connection;
            connection.terminate();
            state.stopping.push((owner, connection));
            stopped = true;
        }
        if stopped {
            self.notify(state);
        }
    }
    /// Stop `connection` of `owner` on the pool's thread.
    pub(crate) fn retire(&'static self, owner: u64, mut connection: Connection) {
        connection.terminate();
        let mut state = self.lock();
        state.stopping.push((owner, connection));
        self.notify(state);
    }
    /// Stop `connections` and every server of `owner` here, parked or
    /// waiting to stop, and wait for the thread to finish the ones it is
    /// stopping, so that nothing of `owner` outlives this call.
    pub(crate) fn close(&self, owner: u64, mut connections: Vec<Connection>) {
        let mut state = self.lock();
        let mut index = 0;
        while index < state.parked.len() {
            if state.parked[index].owner == owner {
                connections.push(state.parked.swap_remove(index).kept.connection);
            } else {
                index += 1;
            }
        }
        let mut index = 0;
        while index < state.stopping.len() {
            if state.stopping[index].0 == owner {
                connections.push(state.stopping.swap_remove(index).1);
            } else {
                index += 1;
            }
        }
        drop(state);
        // signal every server first so they exit together, not one by one.
        for connection in &mut connections {
            connection.terminate();
        }
        drop(connections);
        let deadline = Instant::now() + SETTLE;
        let mut state = self.lock();
        while state.busy.contains(&owner) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            state = self
                .settled
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
    /// Take out the servers idle since `now - IDLE` or longer, asked to exit.
    #[cfg(test)]
    pub(crate) fn expire(&self, now: Instant) -> Vec<Connection> {
        Self::expired(&mut self.lock(), now)
            .into_iter()
            .map(|(_, connection)| connection)
            .collect()
    }
    fn expired(state: &mut State, now: Instant) -> Vec<(u64, Connection)> {
        let mut expired = Vec::new();
        let mut index = 0;
        while index < state.parked.len() {
            if now.saturating_duration_since(state.parked[index].kept.used) >= IDLE {
                let parked = state.parked.swap_remove(index);
                let mut connection = parked.kept.connection;
                connection.terminate();
                expired.push((parked.owner, connection));
            } else {
                index += 1;
            }
        }
        expired
    }
    /// Wake the thread, starting it once; without one, stop what waits
    /// here on the caller's thread rather than keep it unbounded.
    fn notify(&'static self, mut state: MutexGuard<'_, State>) {
        if !state.running {
            state.running = thread::Builder::new()
                .name("ev-mcp-idle".into())
                .spawn(|| self.run())
                .is_ok();
        }
        if state.running {
            self.wake.notify_one();
            return;
        }
        let mut stopping: Vec<Connection> = std::mem::take(&mut state.stopping)
            .into_iter()
            .map(|(_, connection)| connection)
            .collect();
        stopping.extend(state.parked.drain(..).map(|parked| parked.kept.connection));
        drop(state);
        // signal all first so their grace periods overlap.
        for connection in &mut stopping {
            connection.terminate();
        }
        drop(stopping);
    }
    fn run(&self) {
        let mut state = self.lock();
        loop {
            let now = Instant::now();
            let mut stopping = std::mem::take(&mut state.stopping);
            stopping.extend(Self::expired(&mut state, now));
            if !stopping.is_empty() {
                // a close of an owner here waits for these to finish.
                state.busy = stopping.iter().map(|(owner, _)| *owner).collect();
                // a stop waits out a grace period; nothing waits on this lock meanwhile.
                drop(state);
                drop(stopping);
                state = self.lock();
                state.busy.clear();
                self.settled.notify_all();
                continue;
            }
            let next = state.parked.iter().map(|p| p.kept.used + IDLE).min();
            state = match next {
                Some(at) => {
                    self.wake
                        .wait_timeout(state, at.saturating_duration_since(now))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                // nothing kept: sleep until a turn parks or retires a server.
                None => self
                    .wake
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

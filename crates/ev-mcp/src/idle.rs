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
/// used it. A turn that
/// follows within minutes, as turns do while someone works, finds it
/// started and listed; a session left alone releases its processes.
pub(crate) const IDLE: Duration = Duration::from_mins(5);
/// Idle servers kept across all sessions; past it the one idle longest
/// stops first. The configuration allows 32 servers in one session.
pub(crate) const MAX_IDLE: usize = 32;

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
}
struct State {
    parked: Vec<Parked>,
    stopping: Vec<Connection>,
    running: bool,
}
pub(crate) static POOL: Pool = Pool::new();

impl Pool {
    pub(crate) const fn new() -> Self {
        Self {
            state: Mutex::new(State {
                parked: Vec::new(),
                stopping: Vec::new(),
                running: false,
            }),
            wake: Condvar::new(),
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
            let mut connection = state.parked.swap_remove(oldest).kept.connection;
            connection.terminate();
            state.stopping.push(connection);
        }
        self.notify(state);
    }
    /// Take back every server `owner` parked.
    pub(crate) fn claim(&self, owner: u64) -> Vec<Kept> {
        let mut state = self.lock();
        if state.parked.is_empty() {
            return Vec::new();
        }
        let (mine, others) = std::mem::take(&mut state.parked)
            .into_iter()
            .partition(|parked| parked.owner == owner);
        state.parked = others;
        mine.into_iter().map(|parked| parked.kept).collect()
    }
    /// Stop `connection` on the pool's thread.
    pub(crate) fn retire(&'static self, mut connection: Connection) {
        connection.terminate();
        let mut state = self.lock();
        state.stopping.push(connection);
        self.notify(state);
    }
    /// Take out the servers idle since `now - IDLE` or longer, asked to exit.
    #[cfg(test)]
    pub(crate) fn expire(&self, now: Instant) -> Vec<Connection> {
        Self::expired(&mut self.lock(), now)
    }
    fn expired(state: &mut State, now: Instant) -> Vec<Connection> {
        let mut expired = Vec::new();
        let mut index = 0;
        while index < state.parked.len() {
            if now.saturating_duration_since(state.parked[index].kept.used) >= IDLE {
                let mut connection = state.parked.swap_remove(index).kept.connection;
                connection.terminate();
                expired.push(connection);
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
        let mut stopping = std::mem::take(&mut state.stopping);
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
                // a stop waits out a grace period; nothing waits on this lock meanwhile.
                drop(state);
                drop(stopping);
                state = self.lock();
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

//! Scoped completions and deliberately held synchronous sections of a Graph job.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphPhase {
    Capture,
    Walk,
    Sort,
    Result,
    Drop,
}

pub struct GraphGate {
    phase: GraphPhase,
    ticket: Option<u64>,
    entered: AtomicBool,
    reached: Notify,
    proceed: Semaphore,
}

impl GraphGate {
    pub async fn entered(&self) {
        loop {
            let mut wait = std::pin::pin!(self.reached.notified());
            wait.as_mut().enable();
            if self.entered.load(Ordering::Acquire) {
                return;
            }
            wait.await;
        }
    }
    pub fn release(&self) {
        self.proceed.add_permits(1);
    }

    pub(crate) async fn pass(&self, cancel: &CancellationToken) {
        self.entered.store(true, Ordering::Release);
        self.reached.notify_waiters();
        if matches!(
            self.phase,
            GraphPhase::Capture | GraphPhase::Walk | GraphPhase::Result
        ) {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {},
                _ = self.proceed.acquire() => {},
            }
        } else {
            // a held sort/destructor represents synchronous work that a
            // canceled token cannot preempt. only the test releases it.
            let _ = self.proceed.acquire().await;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GraphWork {
    pub jobs: u64,
    pub joined: u64,
    pub cancelled: u64,
    pub active: usize,
    pub peak_active: usize,
    pub visited: u64,
    pub consumed: u64,
    pub revision: u64,
    pub published: u64,
    /// The accepted runtime aggregate; in-flight builders/results are separate.
    pub retained: bool,
}

#[derive(Clone, Default)]
pub struct GraphProbe {
    state: Arc<Mutex<GraphWork>>,
    progress: Arc<Notify>,
    gates: Arc<Mutex<Vec<Arc<GraphGate>>>>,
}

impl GraphProbe {
    pub fn work(&self) -> GraphWork {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn update(&self, change: impl FnOnce(&mut GraphWork)) {
        change(
            &mut self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        self.progress.notify_waiters();
    }

    pub fn hold_next(&self, phase: GraphPhase) -> Arc<GraphGate> {
        self.hold(phase, None)
    }

    pub fn hold_capture(&self, ticket: u64) -> Arc<GraphGate> {
        self.hold(GraphPhase::Capture, Some(ticket))
    }

    fn hold(&self, phase: GraphPhase, ticket: Option<u64>) -> Arc<GraphGate> {
        let gate = Arc::new(GraphGate {
            phase,
            ticket,
            entered: AtomicBool::new(false),
            reached: Notify::new(),
            proceed: Semaphore::new(0),
        });
        self.gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(gate.clone());
        gate
    }

    pub(crate) fn take(&self, phase: GraphPhase) -> Option<Arc<GraphGate>> {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gates
            .iter()
            .position(|g| g.phase == phase)
            .map(|at| gates.remove(at))
    }

    pub(crate) fn take_capture(&self, ticket: Option<u64>) -> Option<Arc<GraphGate>> {
        let mut gates = self
            .gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        gates
            .iter()
            .position(|gate| {
                gate.phase == GraphPhase::Capture
                    && gate.ticket.is_none_or(|wanted| Some(wanted) == ticket)
            })
            .map(|at| gates.remove(at))
    }

    pub(crate) fn section(&self, phase: GraphPhase, cancel: &CancellationToken) {
        let gate = self.take(phase);
        if let Some(gate) = gate {
            tokio::runtime::Handle::current().block_on(gate.pass(cancel));
        }
    }

    async fn until(&self, matches: impl Fn(GraphWork) -> bool) {
        loop {
            let mut wait = std::pin::pin!(self.progress.notified());
            wait.as_mut().enable();
            if matches(self.work()) {
                return;
            }
            wait.await;
        }
    }
    pub async fn consumed(&self, generation: u64) {
        self.until(|w| w.consumed >= generation).await;
    }
    pub async fn observed(&self, revision: u64) {
        self.until(|w| w.revision >= revision).await;
    }
    pub async fn joined_after(&self, seen: u64) {
        self.until(|w| w.joined > seen).await;
    }
    pub async fn published_after(&self, seen: u64) {
        self.until(|w| w.published > seen).await;
    }
}

#[derive(Clone, Debug, Default)]
pub struct DropProbe {
    records: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    progress: Arc<Notify>,
}

impl DropProbe {
    pub fn records(&self) -> Vec<std::thread::ThreadId> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    pub async fn freed(&self, count: usize) {
        loop {
            let mut wait = std::pin::pin!(self.progress.notified());
            wait.as_mut().enable();
            if self
                .records
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len()
                >= count
            {
                return;
            }
            wait.await;
        }
    }
    pub(super) fn payload(&self, bytes: usize) -> SnapshotDrop {
        SnapshotDrop {
            _payload: vec![0; bytes].into_boxed_slice(),
            _done: Freed(self.clone()),
        }
    }
}

#[derive(Debug)]
pub(super) struct SnapshotDrop {
    _payload: Box<[u8]>,
    // fields drop in declaration order: this observes actual payload disposal.
    _done: Freed,
}

#[derive(Debug)]
struct Freed(DropProbe);
impl Drop for Freed {
    fn drop(&mut self) {
        self.0
            .records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(std::thread::current().id());
        self.0.progress.notify_waiters();
    }
}

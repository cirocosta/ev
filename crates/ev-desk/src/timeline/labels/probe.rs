//! per-owner completion witnesses and held native/post boundaries.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, Semaphore};
use tokio_util::sync::CancellationToken;

use super::Look;
use super::owner::Shared;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    BeforeShape,
    Native,
    Built,
    Post,
    Drop,
}

pub struct Gate {
    phase: Phase,
    header: bool,
    entered: AtomicBool,
    panic: AtomicBool,
    progress: Notify,
    release: Semaphore,
}

impl Gate {
    pub async fn entered(&self) {
        loop {
            let mut wait = std::pin::pin!(self.progress.notified());
            wait.as_mut().enable();
            if self.entered.load(Ordering::Acquire) {
                return;
            }
            wait.await;
        }
    }

    pub fn release(&self) {
        self.release.add_permits(1);
    }

    pub fn fail_on_release(&self) {
        self.panic.store(true, Ordering::Release);
        self.release();
    }

    async fn pass(&self, stop: &CancellationToken, root: &CancellationToken) {
        self.entered.store(true, Ordering::Release);
        self.progress.notify_waiters();
        if matches!(self.phase, Phase::Native | Phase::Drop) {
            // represent a synchronous native/destructor residual, not
            // a promise that cancellation can interrupt its execution.
            let _ = self.release.acquire().await;
        } else {
            tokio::select! {
                biased;
                () = stop.cancelled() => {},
                () = root.cancelled() => {},
                _ = self.release.acquire() => {},
            }
        }
        assert!(
            !self.panic.load(Ordering::Acquire),
            "probe glyph worker failure"
        );
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Work {
    pub epoch: u64,
    pub ticket: Option<u64>,
    pub jobs: u64,
    pub joined: u64,
    pub native_finished: u64,
    /// started handles not joined by the owner; runtime abort can leave this
    /// nonzero after detached native work ends. It is not a thread census.
    pub active: usize,
    pub peak_active: usize,
    pub posts: u64,
    pub hints: u64,
    pub admitted: usize,
    pub excluded_keys: usize,
    pub overflow_occurrences: usize,
    pub painted_ticket: Option<u64>,
    pub painted_as_of: i64,
    pub painted_window: Option<(u64, u64, u32)>,
    pub clock_admissions: u64,
    pub clock_deadlines: u64,
    pub closing: bool,
    pub range: RangeDraw,
    pub failed: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct RangeDraw {
    words: [u8; 128],
    len: usize,
    pub ticket: u64,
    pub as_of: i64,
}

impl Default for RangeDraw {
    fn default() -> Self {
        Self {
            words: [0; 128],
            len: 0,
            ticket: 0,
            as_of: 0,
        }
    }
}

impl RangeDraw {
    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.words[..self.len]).expect("range text")
    }

    pub(super) fn record(&mut self, text: &str, as_of: i64) {
        assert!(text.len() <= self.words.len());
        self.words[..text.len()].copy_from_slice(text.as_bytes());
        self.len = text.len();
        self.as_of = as_of;
    }

    pub(super) fn clear(&mut self) {
        self.len = 0;
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Pumps {
    pub wake: u64,
    pub frame: u64,
    pub last_wake: u8,
    pub last_frame: u8,
    pub peak_wake: u8,
    pub peak_frame: u8,
}

#[derive(Clone, Default)]
pub(super) struct Probe {
    state: Arc<Mutex<Work>>,
    progress: Arc<Notify>,
    gates: Arc<Mutex<Vec<Arc<Gate>>>>,
}

impl Probe {
    pub fn native_completion(&self) -> NativeFinished {
        NativeFinished(self.clone())
    }
    pub fn update(&self, change: impl FnOnce(&mut Work)) {
        change(
            &mut self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        self.progress.notify_waiters();
    }

    fn work(&self) -> Work {
        *self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn hold(&self, phase: Phase, header: bool) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            phase,
            header,
            entered: AtomicBool::new(false),
            panic: AtomicBool::new(false),
            progress: Notify::new(),
            release: Semaphore::new(0),
        });
        self.gates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::clone(&gate));
        gate
    }

    pub fn section(
        &self,
        phase: Phase,
        look: Option<Look>,
        stop: &CancellationToken,
        root: &CancellationToken,
    ) {
        let gate = {
            let mut gates = self
                .gates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            gates
                .iter()
                .position(|gate| gate.phase == phase && (!gate.header || look == Some(Look::Range)))
                .map(|at| gates.remove(at))
        };
        if let Some(gate) = gate {
            tokio::runtime::Handle::current().block_on(gate.pass(stop, root));
        }
    }

    async fn until(&self, matches: impl Fn(Work) -> bool) {
        loop {
            let mut wait = std::pin::pin!(self.progress.notified());
            wait.as_mut().enable();
            if matches(self.work()) {
                return;
            }
            wait.await;
        }
    }
}

pub(super) struct NativeFinished(Probe);

impl Drop for NativeFinished {
    fn drop(&mut self) {
        self.0.update(|work| work.native_finished += 1);
    }
}

#[derive(Clone)]
pub struct LabelsProbe(pub(super) Arc<Shared>);

impl LabelsProbe {
    pub fn work(&self) -> Work {
        self.0.probe.work()
    }

    pub fn hold_next(&self, phase: Phase) -> Arc<Gate> {
        self.0.probe.hold(phase, false)
    }

    pub fn hold_header(&self, phase: Phase) -> Arc<Gate> {
        self.0.probe.hold(phase, true)
    }

    pub async fn closed(&self, epoch: u64) {
        self.0.closed(epoch).await;
    }

    pub async fn stopped(&self) {
        self.0.stopped().await;
    }

    pub async fn posted_after(&self, posts: u64) {
        self.0.probe.until(|work| work.posts > posts).await;
    }

    pub async fn joined_after(&self, joined: u64) {
        self.0.probe.until(|work| work.joined > joined).await;
    }

    pub async fn observed(&self, epoch: u64, ticket: Option<u64>) {
        self.0
            .probe
            .until(|work| work.epoch >= epoch && work.ticket == ticket)
            .await;
    }

    pub async fn closing(&self) {
        self.0.probe.until(|work| work.closing).await;
    }

    pub async fn native_finished_after(&self, finished: u64) {
        self.0
            .probe
            .until(|work| work.native_finished > finished)
            .await;
    }
}

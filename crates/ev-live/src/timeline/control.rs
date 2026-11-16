//! Timeline ownership controls are serviced between source chunks.

use tokio::sync::oneshot;

use super::TimelineProvenance;

pub(crate) enum Control {
    Acquire {
        lease: u64,
        revision: u64,
        reply: oneshot::Sender<Activation>,
    },
    Release {
        lease: u64,
        revision: u64,
        keep: bool,
        reply: oneshot::Sender<()>,
    },
    #[cfg(feature = "probe")]
    Inspect(oneshot::Sender<OwnerState>),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Activation {
    pub provenance: TimelineProvenance,
    pub generation: u64,
}

pub(crate) struct Pending {
    pub lease: u64,
    pub revision: u64,
    pub reply: oneshot::Sender<Activation>,
}

/// The owner state after consuming all timeline controls before this query.
#[cfg(feature = "probe")]
#[derive(Clone, Copy, Debug)]
pub struct OwnerState {
    pub watching: bool,
    /// Calls of `TimelineLog::current` while its owner keeps spans.
    pub derivations: u64,
    pub pending: usize,
    pub revision: u64,
    pub seq: u64,
}

/// Holds an owner's first source-chunk boundary while controls stay serviceable.
#[cfg(feature = "probe")]
pub struct ReplayGate {
    entered: std::sync::atomic::AtomicBool,
    reached: tokio::sync::Notify,
    pub(crate) proceed: tokio::sync::Semaphore,
}

#[cfg(feature = "probe")]
impl ReplayGate {
    pub(crate) fn enter(&self) {
        self.entered
            .store(true, std::sync::atomic::Ordering::Release);
        self.reached.notify_waiters();
    }
    /// Waits for the first folded chunk, without releasing the next one.
    pub async fn entered(&self) {
        loop {
            let mut waiting = std::pin::pin!(self.reached.notified());
            waiting.as_mut().enable();
            if self.entered.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            waiting.await;
        }
    }
    /// Lets source folding resume.
    pub fn release(&self) {
        self.proceed.add_permits(1);
    }
}

#[cfg(feature = "probe")]
static REPLAY_GATES: std::sync::Mutex<Vec<(std::sync::Arc<str>, std::sync::Arc<ReplayGate>)>> =
    std::sync::Mutex::new(Vec::new());

/// Holds the next owner of `id` after its first 128-signal source chunk.
#[cfg(feature = "probe")]
pub fn hold_replay(id: &str) -> std::sync::Arc<ReplayGate> {
    let gate = std::sync::Arc::new(ReplayGate {
        entered: std::sync::atomic::AtomicBool::new(false),
        reached: tokio::sync::Notify::new(),
        proceed: tokio::sync::Semaphore::new(0),
    });
    REPLAY_GATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((id.into(), gate.clone()));
    gate
}

#[cfg(feature = "probe")]
pub(crate) fn held_replay(id: &str) -> Option<std::sync::Arc<ReplayGate>> {
    let mut gates = REPLAY_GATES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let at = gates.iter().position(|(key, _)| &**key == id)?;
    Some(gates.remove(at).1)
}

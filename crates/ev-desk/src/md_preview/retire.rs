//! Whole previews and displaced built surfaces own indices and lists.
//! Move their destruction to the existing hub worker pool, with one
//! fixed in-flight cap and snapshot retirement's nonblocking fallback.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ev_live::Hub;

use super::MdPreview;

#[derive(Default)]
struct Shared {
    pending: AtomicUsize,
    #[cfg(feature = "probe")]
    gate: super::Gate,
    #[cfg(feature = "probe")]
    worker_drops: std::sync::atomic::AtomicU64,
    #[cfg(feature = "probe")]
    caller_drops: std::sync::atomic::AtomicU64,
}

/// The permit outlives the desk and returns on normal drop, task
/// cancellation or unwinding. It drops after the retained view's fields.
struct Permit(Arc<Shared>);

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.pending.fetch_sub(1, Ordering::Relaxed);
    }
}

struct RetiredData {
    _payload: Payload,
    _permit: Permit,
}

enum Payload {
    Preview {
        _preview: Box<MdPreview>,
    },
    Built {
        _built: Box<super::Built>,
    },
    Expanded {
        _view: Box<super::expanded::Expanded>,
    },
    Keys {
        _keys: Arc<super::expanded::observe::Keys>,
    },
}

#[derive(Default)]
pub(crate) struct Retirement {
    shared: Arc<Shared>,
}

impl Retirement {
    fn reserve(&self) -> Option<Permit> {
        self.shared
            .pending
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < ev_live::hub::RETIRE_BACKLOG).then_some(n + 1)
            })
            .ok()?;
        Some(Permit(Arc::clone(&self.shared)))
    }

    pub(crate) fn retire(&self, hub: &Hub, mut preview: Box<MdPreview>) {
        preview.retire_images(None);
        if let Some(expanded) = &mut preview.expanded {
            expanded.close();
        }
        self.enqueue(hub, Payload::Preview { _preview: preview });
    }

    pub(super) fn built(&self, hub: &Hub, built: Box<super::Built>) {
        self.enqueue(hub, Payload::Built { _built: built });
    }

    pub(crate) fn expanded(&self, hub: &Hub, mut view: Box<super::expanded::Expanded>) {
        view.close();
        self.enqueue(hub, Payload::Expanded { _view: view });
    }

    pub(super) fn keys(&self, hub: &Hub, keys: Arc<super::expanded::observe::Keys>) {
        self.enqueue(hub, Payload::Keys { _keys: keys });
    }

    fn enqueue(&self, hub: &Hub, payload: Payload) {
        let Some(permit) = self.reserve() else {
            #[cfg(feature = "probe")]
            self.shared.caller_drops.fetch_add(1, Ordering::Release);
            drop(payload);
            return;
        };
        let retired = RetiredData {
            _payload: payload,
            _permit: permit,
        };
        #[cfg(feature = "probe")]
        let (shared, caller) = (Arc::clone(&self.shared), std::thread::current().id());
        hub.compute(
            move || {
                #[cfg(feature = "probe")]
                shared.gate.wait();
                drop(retired);
                #[cfg(feature = "probe")]
                if std::thread::current().id() == caller {
                    shared.caller_drops.fetch_add(1, Ordering::Release);
                } else {
                    shared.worker_drops.fetch_add(1, Ordering::Release);
                }
            },
            |()| {},
        );
    }

    #[cfg(feature = "probe")]
    pub(crate) fn hold(&self, on: bool) {
        self.shared.gate.hold(on);
    }

    #[cfg(feature = "probe")]
    pub(crate) fn stats(&self) -> CloseStats {
        CloseStats {
            pending: self.shared.pending.load(Ordering::Acquire),
            worker_drops: self.shared.worker_drops.load(Ordering::Acquire),
            caller_drops: self.shared.caller_drops.load(Ordering::Acquire),
        }
    }
}

/// Preview-owned data destruction, measured only in probe builds. Worker
/// drops count after the view or built surface's fields were destroyed.
#[cfg(feature = "probe")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseStats {
    pub pending: usize,
    pub worker_drops: u64,
    pub caller_drops: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "probe")]
    #[test]
    fn a_saturated_retirement_queue_records_a_caller_drop() {
        let retirement = Retirement::default();
        let _held: Vec<_> = (0..ev_live::hub::RETIRE_BACKLOG)
            .map(|_| retirement.reserve().unwrap())
            .collect();
        let hub = Hub::new(
            Arc::new(ev_live::Firehose::new(ev_live::Params {
                sessions: 0,
                ..Default::default()
            })),
            ev_live::Wakes::new(|| {}),
            ev_live::Config::default(),
        );
        let keys = Arc::new(super::super::expanded::observe::Keys(Vec::new()));
        let weak = Arc::downgrade(&keys);
        retirement.keys(&hub, keys);
        assert!(weak.upgrade().is_none());
        assert_eq!(retirement.stats().caller_drops, 1);
        assert_eq!(retirement.stats().worker_drops, 0);
    }

    #[test]
    fn permits_bound_close_work_and_return_after_owner_drop_panic_and_cancel() {
        let retirement = Retirement::default();
        let shared = Arc::clone(&retirement.shared);
        let permits: Vec<_> = (0..ev_live::hub::RETIRE_BACKLOG)
            .map(|_| retirement.reserve().expect("room"))
            .collect();
        assert!(retirement.reserve().is_none());
        drop(retirement);
        drop(permits);
        assert_eq!(shared.pending.load(Ordering::Relaxed), 0);
        let retirement = Retirement { shared };
        let cancelled = retirement.reserve().expect("room");
        let work = move || drop(cancelled);
        drop(work);
        assert_eq!(retirement.shared.pending.load(Ordering::Relaxed), 0);
        let unwound = retirement.reserve().expect("room");
        let result = std::panic::catch_unwind(move || {
            let _permit = unwound;
            panic!("test retirement unwind");
        });
        assert!(result.is_err());
        assert_eq!(retirement.shared.pending.load(Ordering::Relaxed), 0);
    }
}

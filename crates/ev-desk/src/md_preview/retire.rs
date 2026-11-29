//! Whole previews and displaced built surfaces own indices and lists.
//! Release these and detached detail tiles on the hub's blocking pool.
//! Bound queued and running work; overflow drops on the caller.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ev_draw::image::{ImageRegistration, RetiredImage};
use ev_live::Hub;
use ev_raster::diagram::Themed;

use super::MdPreview;

// leave room for one maximal detail batch (current and fallback), charging
// both decoded and ready handles. the shared batch cap bounds themed trees,
// whose heap sizes are not reported by usvg.
const TILE_SIDE: usize = ev_raster::diagram::TILE as usize;
const TILE_BYTES: usize =
    super::expanded::refine::MAX_RETIRED_TILES * TILE_SIDE * TILE_SIDE * 4 * 2;

#[derive(Default)]
pub(crate) struct RetiredTiles {
    images: Vec<RetiredImage>,
    pub(crate) themed: Option<Arc<Themed>>,
}

impl RetiredTiles {
    pub(crate) fn detach(&mut self, registration: ImageRegistration) {
        self.images.extend(registration.detach());
    }
}

#[derive(Clone, Copy)]
pub(crate) struct TileRetirement<'a> {
    retirement: &'a Retirement,
    hub: &'a Hub,
}

impl TileRetirement<'_> {
    pub(crate) fn submit(self, tiles: RetiredTiles) {
        if tiles.images.is_empty() && tiles.themed.is_none() {
            return;
        }
        self.retirement.enqueue(self.hub, Payload::Tiles { tiles });
    }
}

#[derive(Default)]
struct Shared {
    pending: AtomicUsize,
    tile_bytes: AtomicUsize,
    #[cfg(feature = "probe")]
    queued: std::sync::atomic::AtomicU64,
    #[cfg(feature = "probe")]
    worker_tile_bytes: AtomicUsize,
    #[cfg(feature = "probe")]
    caller_tile_bytes: AtomicUsize,
    #[cfg(feature = "probe")]
    gate: super::Gate,
    #[cfg(feature = "probe")]
    worker_drops: std::sync::atomic::AtomicU64,
    #[cfg(feature = "probe")]
    caller_drops: std::sync::atomic::AtomicU64,
}

/// The permit outlives the desk and returns on normal drop, task
/// cancellation or unwinding. It drops after the retained view's fields.
struct Permit {
    shared: Arc<Shared>,
    bytes: usize,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if self.bytes != 0 {
            self.shared
                .tile_bytes
                .fetch_sub(self.bytes, Ordering::Relaxed);
        }
        self.shared.pending.fetch_sub(1, Ordering::Relaxed);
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
    Tiles {
        tiles: RetiredTiles,
    },
}

impl Payload {
    fn tile_bytes(&self) -> usize {
        if let Self::Tiles { tiles } = self {
            tiles.images.iter().map(RetiredImage::bytes).sum()
        } else {
            0
        }
    }
}

#[derive(Default)]
pub(crate) struct Retirement {
    shared: Arc<Shared>,
}

impl Retirement {
    pub(crate) fn tiles<'a>(&'a self, hub: &'a Hub) -> TileRetirement<'a> {
        TileRetirement {
            retirement: self,
            hub,
        }
    }

    fn reserve(&self, bytes: usize) -> Option<Permit> {
        self.shared
            .pending
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < ev_live::hub::RETIRE_BACKLOG).then_some(n + 1)
            })
            .ok()?;
        let mut permit = Permit {
            shared: Arc::clone(&self.shared),
            bytes: 0,
        };
        if bytes != 0 {
            self.shared
                .tile_bytes
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    n.checked_add(bytes).filter(|&total| total <= TILE_BYTES)
                })
                .ok()?;
            permit.bytes = bytes;
        }
        Some(permit)
    }

    pub(crate) fn retire(&self, hub: &Hub, mut preview: Box<MdPreview>) {
        preview.retire_images(None);
        // inline detail tiles leave through the same queue, as the feed's do
        preview.retire_poses(self.tiles(hub));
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
        let bytes = payload.tile_bytes();
        let Some(permit) = self.reserve(bytes) else {
            drop(payload);
            #[cfg(feature = "probe")]
            {
                self.shared
                    .caller_tile_bytes
                    .fetch_add(bytes, Ordering::Relaxed);
                self.shared.caller_drops.fetch_add(1, Ordering::Release);
            }
            return;
        };
        #[cfg(feature = "probe")]
        self.shared.queued.fetch_add(1, Ordering::Relaxed);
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
                    shared.caller_tile_bytes.fetch_add(bytes, Ordering::Relaxed);
                    shared.caller_drops.fetch_add(1, Ordering::Release);
                } else {
                    shared.worker_tile_bytes.fetch_add(bytes, Ordering::Relaxed);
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
            pending_tile_bytes: self.shared.tile_bytes.load(Ordering::Acquire),
            queued: self.shared.queued.load(Ordering::Acquire),
            worker_drops: self.shared.worker_drops.load(Ordering::Acquire),
            caller_drops: self.shared.caller_drops.load(Ordering::Acquire),
            worker_tile_bytes: self.shared.worker_tile_bytes.load(Ordering::Acquire),
            caller_tile_bytes: self.shared.caller_tile_bytes.load(Ordering::Acquire),
        }
    }
}

/// Preview-owned data destruction, measured only in probe builds. Worker
/// drops count after the view or built surface's fields were destroyed.
#[cfg(feature = "probe")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloseStats {
    pub pending: usize,
    pub pending_tile_bytes: usize,
    pub queued: u64,
    pub worker_drops: u64,
    pub caller_drops: u64,
    pub worker_tile_bytes: usize,
    pub caller_tile_bytes: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "probe")]
    #[test]
    fn a_saturated_retirement_queue_records_a_caller_drop() {
        let retirement = Retirement::default();
        let _held: Vec<_> = (0..ev_live::hub::RETIRE_BACKLOG)
            .map(|_| retirement.reserve(0).unwrap())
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

    #[cfg(feature = "probe")]
    #[test]
    fn a_saturated_byte_budget_releases_a_detached_batch_on_the_caller() {
        use ev_draw::image::{ImageKey, ImageStore, Pixels};
        use std::time::Duration;

        let retirement = Retirement::default();
        let _held = retirement.reserve(TILE_BYTES).unwrap();
        let hub = Hub::new(
            Arc::new(ev_live::Firehose::new(ev_live::Params {
                sessions: 0,
                ..Default::default()
            })),
            ev_live::Wakes::new(|| {}),
            ev_live::Config::default(),
        );
        let store = ImageStore::new();
        let key = ImageKey(1);
        let registration = store
            .register_scoped(key, Some((1, 1)), |_| {
                Pixels::from_premultiplied(1, 1, vec![0; 4])
            })
            .unwrap();
        store.demand(key);
        assert!(store.wait_idle(Duration::from_secs(20)));
        let mut tiles = RetiredTiles::default();
        tiles.detach(registration);
        assert!(!store.contains(key));
        assert_eq!(store.stats().live_bytes, 4);
        retirement.tiles(&hub).submit(tiles);
        assert_eq!(store.stats().live_bytes, 0);
        let stats = retirement.stats();
        assert_eq!(stats.pending, 1, "only the budget holder remains");
        assert_eq!(stats.pending_tile_bytes, TILE_BYTES);
        assert_eq!(stats.queued, 0);
        assert_eq!(stats.caller_drops, 1);
        assert_eq!(stats.caller_tile_bytes, 8);
    }

    #[test]
    fn permits_bound_close_work_and_return_after_owner_drop_panic_and_cancel() {
        let retirement = Retirement::default();
        let shared = Arc::clone(&retirement.shared);
        let permits: Vec<_> = (0..ev_live::hub::RETIRE_BACKLOG)
            .map(|_| retirement.reserve(0).expect("room"))
            .collect();
        assert!(retirement.reserve(0).is_none());
        drop(retirement);
        drop(permits);
        assert_eq!(shared.pending.load(Ordering::Relaxed), 0);
        let retirement = Retirement { shared };
        let cancelled = retirement.reserve(TILE_BYTES).expect("room");
        assert!(retirement.reserve(1).is_none());
        assert_eq!(retirement.shared.pending.load(Ordering::Relaxed), 1);
        let work = move || drop(cancelled);
        drop(work);
        assert_eq!(retirement.shared.pending.load(Ordering::Relaxed), 0);
        assert_eq!(retirement.shared.tile_bytes.load(Ordering::Relaxed), 0);
        let unwound = retirement.reserve(TILE_BYTES).expect("room");
        let result = std::panic::catch_unwind(move || {
            let _permit = unwound;
            panic!("test retirement unwind");
        });
        assert!(result.is_err());
        assert_eq!(retirement.shared.pending.load(Ordering::Relaxed), 0);
        assert_eq!(retirement.shared.tile_bytes.load(Ordering::Relaxed), 0);
    }
}

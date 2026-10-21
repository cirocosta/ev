//! One UI-owned cache, two workers, and explicit CPU/atlas eviction.

use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

use gpui::{App, BorrowAppContext, EntityId, Global, Task, Window};

use super::raster::{self, Raster};

const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTRIES: usize = 64;
const MAX_PENDING: usize = 8;
const MAX_RUNNING: usize = 2;
// reserve the renderer's maximum two-million-pixel BGRA output before admission.
const RESERVED_RASTER: usize = 2_000_000 * 4;

#[cfg(test)]
pub(super) mod tests;

// the synchronous frame benchmark has no async executor; seed real cache entries.
#[cfg(feature = "perf")]
pub(super) fn seed(source: Arc<str>, hash: u64, raster: Raster, cx: &mut App) {
    cx.default_global::<Cache>();
    cx.update_global::<Cache, _>(|cache, cx| {
        if cache.entries.contains_key(&hash) {
            return;
        }
        assert!(cache.make_room(source.len() + raster.byte_cost, true, None, cx));
        cache.clock += 1;
        cache.bytes += source.len() + raster.byte_cost;
        cache.entries.insert(
            hash,
            Entry {
                source,
                used: cache.clock,
                state: Status::Ready(Arc::new(raster)),
                views: Vec::new(),
                leases: Vec::new(),
                task: None,
            },
        );
    });
}

#[derive(Clone)]
pub(super) enum Status {
    Pending,
    Ready(Arc<Raster>),
    Failed(Arc<str>),
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<u64, Entry>,
    clock: u64,
    bytes: usize,
    pending: usize,
    running: usize,
    pub(super) revision: u64,
    deferred: Vec<EntityId>,
}

impl Global for Cache {}

struct Entry {
    source: Arc<str>,
    used: u64,
    state: Status,
    views: Vec<EntityId>,
    // element state keeps a lease only across consecutive mounted frames.
    leases: Vec<Weak<()>>,
    task: Option<Task<()>>,
}

pub(super) fn request(
    source: Arc<str>,
    hash: u64,
    lease: &Arc<()>,
    window: &mut Window,
    cx: &mut App,
) -> Status {
    cx.default_global::<Cache>();
    cx.update_global::<Cache, _>(|cache, cx| {
        let status = cache.request(source, hash, lease, window.current_view(), window, cx);
        cache.start(cx);
        status
    })
}

impl Cache {
    fn cached(&mut self, source: &Arc<str>, hash: u64, lease: &Arc<()>) -> Option<Status> {
        let entry = self.entries.get_mut(&hash)?;
        // identities are hashed once at Markdown parse time, not per frame.
        if !Arc::ptr_eq(source, &entry.source) {
            if *source != entry.source {
                return Some(Status::Failed(
                    "SVG identity collision; select Source".into(),
                ));
            }
            // keep the caller's copy, so its next frames compare pointers.
            entry.source = source.clone();
        }
        entry.used = self.clock;
        entry.pin(lease);
        Some(entry.state.clone())
    }

    fn request(
        &mut self,
        source: Arc<str>,
        hash: u64,
        lease: &Arc<()>,
        view: EntityId,
        window: &mut Window,
        cx: &mut App,
    ) -> Status {
        self.clock += 1;
        if let Some(state) = self.cached(&source, hash, lease) {
            if matches!(state, Status::Pending) {
                remember(&mut self.entries.get_mut(&hash).unwrap().views, view);
            }
            return state;
        }
        if source.len() > raster::MAX_SOURCE {
            return Status::Failed("SVG exceeds the 256 KiB source limit".into());
        }
        if self.pending >= MAX_PENDING {
            return self.wait(view);
        }
        let cost = source.len() + RESERVED_RASTER;
        if !self.make_room(cost, true, Some(window), cx) {
            return self.capacity(view);
        }
        self.bytes += cost;
        self.pending += 1;
        self.entries.insert(
            hash,
            Entry {
                source,
                used: self.clock,
                state: Status::Pending,
                views: vec![view],
                leases: vec![Arc::downgrade(lease)],
                task: None,
            },
        );
        Status::Pending
    }

    fn wait(&mut self, view: EntityId) -> Status {
        remember(&mut self.deferred, view);
        Status::Pending
    }

    fn capacity(&mut self, view: EntityId) -> Status {
        if self.pending > 0 {
            return self.wait(view);
        }
        Status::Failed(
            "SVG cache capacity reached; hide other visuals, then reopen this panel".into(),
        )
    }

    fn start(&mut self, cx: &mut App) {
        // every drawn visual asks; only a waiting job is worth the scan.
        while self.running < MAX_RUNNING && self.pending > self.running {
            let next = self
                .entries
                .iter()
                .filter(|(_, entry)| matches!(entry.state, Status::Pending) && entry.task.is_none())
                .min_by_key(|(_, entry)| entry.used)
                .map(|(&hash, entry)| (hash, entry.source.clone()));
            let Some((hash, source)) = next else { break };
            self.running += 1;
            let task = cx.spawn(async move |cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { raster::rasterize(&source) })
                    .await;
                let _ = cx.update(|cx| {
                    cx.update_global::<Self, _>(|cache, cx| {
                        cache.complete(hash, result, cx);
                        cache.start(cx);
                    });
                });
            });
            self.entries.get_mut(&hash).unwrap().task = Some(task);
        }
    }

    fn complete(&mut self, hash: u64, result: Result<Raster, String>, cx: &mut App) {
        self.running -= 1;
        self.pending -= 1;
        let state = match result {
            Ok(raster) if raster.byte_cost <= RESERVED_RASTER => Status::Ready(Arc::new(raster)),
            Ok(_) => Status::Failed("SVG exceeds the reserved raster limit".into()),
            Err(reason) => Status::Failed(reason.chars().take(512).collect::<String>().into()),
        };
        self.bytes = self.bytes - RESERVED_RASTER + state.cost();
        let entry = self.entries.get_mut(&hash).expect("pending SVG retained");
        entry.state = state;
        entry.task = None;
        self.revision = self.revision.wrapping_add(1);
        for view in entry.views.drain(..).chain(self.deferred.drain(..)) {
            cx.notify(view);
        }
    }

    fn make_room(
        &mut self,
        extra: usize,
        adding: bool,
        mut window: Option<&mut Window>,
        cx: &mut App,
    ) -> bool {
        while self.bytes + extra > MAX_BYTES || (adding && self.entries.len() >= MAX_ENTRIES) {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, entry)| !matches!(entry.state, Status::Pending) && !entry.pinned())
                .min_by_key(|(_, entry)| entry.used)
                .map(|(&hash, _)| hash);
            let Some(hash) = oldest else { return false };
            let entry = self.entries.remove(&hash).unwrap();
            self.bytes -= entry.source.len() + entry.state.cost();
            if let Status::Ready(raster) = entry.state {
                // dropping an Arc alone does not request removal from GPUI's atlas.
                cx.drop_image(raster.image.clone(), window.as_deref_mut());
            }
        }
        true
    }
}

impl Entry {
    fn pin(&mut self, lease: &Arc<()>) {
        self.leases.retain(|lease| lease.strong_count() > 0);
        let lease = Arc::downgrade(lease);
        if !self.leases.iter().any(|kept| kept.ptr_eq(&lease)) {
            self.leases.push(lease);
        }
    }

    fn pinned(&self) -> bool {
        self.leases.iter().any(|lease| lease.strong_count() > 0)
    }
}

impl Status {
    fn cost(&self) -> usize {
        match self {
            Self::Ready(raster) => raster.byte_cost,
            Self::Failed(reason) => reason.len(),
            Self::Pending => RESERVED_RASTER,
        }
    }
}

fn remember(views: &mut Vec<EntityId>, view: EntityId) {
    if !views.contains(&view) {
        views.push(view);
    }
}

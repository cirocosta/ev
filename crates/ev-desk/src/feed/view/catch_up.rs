//! A tab that catches up off the frame. When the newest snapshot changes
//! more rows than [`CATCH_UP_ROWS`] since the one the tab shows (a tab
//! shown after its session moved on while hidden, a long session's
//! replay), inserting them on the UI thread would cost a fetch, an
//! estimate, a fold and a cut per row in one frame: 130,000 rows and more
//! when the showcase's firehose switches tabs. Instead a worker thread
//! builds the tab's whole new state from the snapshot: the list with its
//! stale folds dropped and its prompts cut, the folded rows, and a
//! surface filled with every row (`Surface::fill`). The tab keeps showing
//! the rows it has, and the worker wakes the window; the next frame swaps
//! the built rows in (`Surface::adopt`), which moves the anchor and the
//! chunks near the view and nothing that grows with the rows.
//!
//! The build is tied to the reader's state it started from: a fold, a
//! cut, a search or any other change to how the list shows its rows,
//! made while the worker runs, drops the build when it arrives and the
//! next frame starts another from the newest snapshot. The answers in
//! view are not judged while a build runs. What the swap replaces (the
//! old rows, a dropped build) goes back to the worker thread, which drops
//! it there and ends.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};

use ev_live::{Hub, SessionSnap};
use ev_ui::FrameRequest;
use ev_ui::surface::{Change, Pool, Surface};
use rustc_hash::FxHashSet;

use super::cuts::{wanted_clips, with_clips};
use super::{FeedTab, drop_stale};
use crate::feed::model::FeedList;
use crate::feed::paint::FeedPrepare;

/// The most rows a snapshot may change for the tab to take it on the UI
/// thread. A changed row costs the frame about 10,000 instructions there
/// (`desk.tab_catch_up`), so this many stay near a millisecond.
pub const CATCH_UP_ROWS: usize = 1024;

/// Something the worker thread drops for the UI thread.
type Garbage = Box<dyn Send>;

/// What a worker built for the tab.
pub(super) struct Caught {
    next: Arc<SessionSnap>,
    generation: u64,
    list: FeedList,
    surface: Surface<FeedList, FeedPrepare>,
    stale: FxHashSet<u64>,
    changes: Vec<Change>,
}

/// The worker's answer, and whether it is there to take.
#[derive(Default)]
struct Shared {
    done: Mutex<Option<Caught>>,
    ready: AtomicBool,
}

/// A build that runs.
pub(super) struct CatchUp {
    shared: Arc<Shared>,
    /// What the swap replaces goes to the worker thread to be dropped;
    /// the thread ends when this is dropped.
    garbage: Sender<Garbage>,
    /// The list as the reader saw it when the build started.
    base: FeedList,
}

impl CatchUp {
    fn ready(&self) -> bool {
        self.shared.ready.load(Ordering::Acquire)
    }
}

/// What the worker starts from.
struct Job {
    next: Arc<SessionSnap>,
    generation: u64,
    list: FeedList,
    stale: FxHashSet<u64>,
    changes: Vec<Change>,
    prepare: Arc<FeedPrepare>,
    pool: Arc<Pool>,
    width: f32,
}

impl Job {
    /// Builds the tab's state for the snapshot: what `FeedTab::sync`
    /// does to the rows, for every row.
    fn run(self) -> Caught {
        let Self {
            next,
            generation,
            list,
            mut stale,
            changes,
            prepare,
            pool,
            width,
        } = self;
        let touched: Vec<Range<usize>> = changes.iter().map(|c| c.new.clone()).collect();
        let list = drop_stale(&list, &mut stale, touched.iter().cloned()).unwrap_or(list);
        let want = wanted_clips(&list, &touched, |_| {});
        let list = if want.is_empty() {
            list
        } else {
            with_clips(&list, &want)
        };
        // the folds `mirror` would hand the surface, for every row
        let folded: Vec<u64> = (0..list.rows().len())
            .filter_map(|at| list.fold_at(at))
            .filter(|fold| !fold.open)
            .map(|fold| fold.id)
            .collect();
        let mut surface = Surface::new(prepare, &pool);
        surface.fill(list.clone(), folded, width);
        Caught {
            next,
            generation,
            list,
            surface,
            stale,
            changes,
        }
    }
}

impl FeedTab {
    /// Whether a worker builds the tab's rows.
    pub fn catching(&self) -> bool {
        self.catch.is_some()
    }

    /// Whether the build's answer waits to be taken.
    pub(super) fn catch_ready(&self) -> bool {
        self.catch.as_ref().is_some_and(CatchUp::ready)
    }

    /// Starts a worker on the snapshot `next` (generation `generation`)
    /// whose rows differ from the shown ones by `self.changes`, over
    /// `list`, the shown list with the new rows.
    /// Returns false when no worker could start: the caller takes the
    /// snapshot itself.
    pub(super) fn start_catch_up(
        &mut self,
        next: &Arc<SessionSnap>,
        generation: u64,
        list: &FeedList,
    ) -> bool {
        let shared = Arc::new(Shared::default());
        let (garbage, bin) = channel::<Garbage>();
        let job = Job {
            next: Arc::clone(next),
            generation,
            list: list.clone(),
            stale: self.stale.clone(),
            changes: self.changes.clone(),
            prepare: Arc::clone(&self.prepare),
            pool: Arc::clone(&self.pool),
            width: self.view.surface().estimate_width(),
        };
        let waker = self.waker.clone();
        let answer = Arc::clone(&shared);
        let spawned = std::thread::Builder::new()
            .name("feed-catch-up".into())
            .spawn(move || {
                let caught = job.run();
                if let Ok(mut done) = answer.done.lock() {
                    *done = Some(caught);
                    answer.ready.store(true, Ordering::Release);
                }
                waker.wake();
                // what the UI thread replaced, until it lets go
                while let Ok(garbage) = bin.recv() {
                    drop(garbage);
                }
                // a tab that closed before taking the answer
                let left = answer.done.lock().ok().and_then(|mut done| done.take());
                drop(left);
            });
        if spawned.is_err() {
            return false;
        }
        self.catch = Some(CatchUp {
            shared,
            garbage,
            base: self.list.clone(),
        });
        true
    }

    /// Takes the worker's answer when it is there: swaps the built rows
    /// in, or drops a build the reader's state outdated. Returns whether
    /// the rows changed; `false` with the build gone means the caller
    /// starts over from the snapshot shown.
    pub(super) fn take_catch_up(&mut self, hub: &Hub, cx: &mut impl FrameRequest) -> Option<bool> {
        let catch = self.catch.as_ref()?;
        if !catch.ready() {
            return Some(false);
        }
        let catch = self.catch.take()?;
        let caught = catch
            .shared
            .done
            .lock()
            .ok()
            .and_then(|mut done| done.take());
        let mut caught = caught?;
        if !self.list.same_reader_state(&catch.base) {
            // built for folds, cuts or a search that changed meanwhile
            let _ = catch.garbage.send(Box::new(caught));
            return None;
        }
        self.view
            .surface_mut()
            .adopt(&mut caught.surface, &caught.changes);
        let old = std::mem::replace(&mut self.list, caught.list);
        self.stale = caught.stale;
        self.changes = caught.changes;
        self.live_seen |= super::opened_live(&caught.next);
        // judgments of answers are made again for the rows in view
        self.judged.clear();
        self.track_latest();
        let next = caught.next;
        self.glance_title = Arc::clone(&next.title);
        self.glance_dot = crate::chrome::snapshot_dot(&next);
        self.glance_settled = super::settled(&next);
        self.glance_seen = caught.generation;
        self.seen = caught.generation;
        self.retitle();
        self.search_stale();
        let shown = std::mem::replace(&mut self.snap, next);
        // the old rows and list are dropped on the worker; the snapshot
        // they were of goes back to the hub as every replaced one does
        let _ = catch.garbage.send(Box::new((caught.surface, old)));
        hub.retire(shown);
        #[cfg(feature = "probe")]
        self.trace_taken();
        self.settle_restore(cx);
        self.place(cx);
        // what the session published while the worker ran woke a window
        // that had nothing to take yet: the next frame takes it
        if self.slot.generation() != self.seen {
            cx.request_frame();
        }
        Some(true)
    }
}

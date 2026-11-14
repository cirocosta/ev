//! Scheduling prepares on the pool, receiving their results, and dropping
//! chunks far from the view.
//!
//! Each layout that changed something walks the rows around the view (the
//! reach: several view heights, more in the direction of travel) and gives
//! every row that is not ready a job, at a priority of its distance from
//! the view: rows in view first, then rows alternating above and below,
//! the direction of travel first. A job is identified by a [`JobKey`] (row
//! id, revision, width, scale). A job that the walk does not meet again is
//! stale (the row left the reach, its revision rose, the width changed) and
//! is cancelled if it still waits; one that already runs finishes and its
//! result is discarded. No key is ever submitted twice while its job
//! lives, whether it queues or runs.
//!
//! The retention sweep visits at most [`SWEEP_CHUNKS`] index chunks per
//! frame and drops the retained chunks of those entirely outside the
//! retention window.
//!
//! Locks: submitting takes the pool's queue lock once per layout, and
//! absorbing takes the result lock once; both are held for pushes and pops
//! only.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ev_draw::geom::Scale;

use super::pool::{Job, QUEUED, Shared, Worker};
use super::state::{Entry, JobKey, Out, Surface};
use super::{Prepare, PrepareCx, Prepared, RowList};

/// Index chunks the retention sweep visits per frame.
const SWEEP_CHUNKS: usize = 16;

/// A finished prepare, on its way from a worker to the UI thread.
pub(super) struct Done {
    pub key: JobKey,
    pub prepared: Prepared,
}

/// The queue of finished prepares of one surface.
#[derive(Default)]
pub(super) struct Results {
    queue: Mutex<Vec<Done>>,
    ready: AtomicBool,
}

impl Results {
    /// Queues a result; calls `wake` only when the queue was empty.
    pub fn push(&self, done: Done, wake: &(dyn Fn() + Send + Sync)) {
        let first = {
            let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            q.push(done);
            q.len() == 1
        };
        self.ready.store(true, Ordering::Release);
        if first {
            wake();
        }
    }

    /// Moves the results into `into` (which must be empty), without a lock
    /// when there are none.
    pub fn take(&self, into: &mut Vec<Done>) {
        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        self.ready.store(false, Ordering::Relaxed);
        std::mem::swap(&mut *q, into);
    }
}

/// Where the retention sweep stands.
#[derive(Default)]
pub(super) struct Sweep {
    active: bool,
    chunk: usize,
    /// Rows before `chunk`.
    start: usize,
    lo: usize,
    hi: usize,
}

impl Sweep {
    /// Starts over at the first chunk, as after a change of shape.
    pub fn restart(&mut self) {
        self.chunk = 0;
        self.start = 0;
    }
}

/// What the walk around the view needs, borrowed from the surface so the
/// index can stay borrowed beside it.
struct Planner<'a, L, P> {
    rows: &'a L,
    prepare: &'a Arc<P>,
    results: &'a Arc<Results>,
    pool: &'a Shared,
    outstanding: &'a mut rustc_hash::FxHashMap<JobKey, Out>,
    jobs: &'a mut Vec<Job>,
    dropped: &'a mut u64,
    pass: u32,
    width: u32,
    scale: u32,
    epoch: u64,
}

impl<L: RowList, P: Prepare<Row = L::Row>> Planner<'_, L, P> {
    fn consider(&mut self, index: usize, id: u64, entry: &Entry, prio: u32) {
        if entry.ready(self.width, self.scale, self.epoch) {
            return;
        }
        let key = JobKey {
            id,
            rev: entry.rev,
            width: self.width,
            scale: self.scale,
        };
        if let Some(out) = self.outstanding.get_mut(&key) {
            out.seen = self.pass;
            // a row that came into view moves up the queue
            if !(prio == 0 && out.prio > 0 && self.pool.cancel(&out.state)) {
                return;
            }
            *self.dropped += 1;
            self.outstanding.remove(&key);
        }
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let state = Arc::new(AtomicU8::new(QUEUED));
        self.outstanding.insert(
            key,
            Out {
                state: Arc::clone(&state),
                prio,
                seen: self.pass,
            },
        );
        let (prepare, results) = (Arc::clone(self.prepare), Arc::clone(self.results));
        let (width, scale) = (f32::from_bits(key.width), Scale(f32::from_bits(key.scale)));
        let task = move |w: &mut Worker<'_>| {
            let mut cx = PrepareCx {
                builder: w.builder,
                shaper: w.shaper,
                atlas: w.atlas,
                arena: w.arena,
                scale,
                width,
            };
            let prepared = prepare.prepare(&row, &mut cx);
            results.push(Done { key, prepared }, w.wake);
        };
        self.jobs.push(Job::new(prio, state, Box::new(task)));
    }
}

/// The priority of the `k`th row (from 1) away from the view.
fn ring(k: u32, favored: bool) -> u32 {
    if favored { 2 * k - 1 } else { 2 * k }
}

impl<L: RowList, P: Prepare<Row = L::Row>> Surface<L, P> {
    /// Gives every row around the view that is not ready a job, and
    /// cancels the jobs the walk did not meet.
    pub(super) fn schedule(&mut self) {
        self.pass = self.pass.wrapping_add(1);
        let (width, scale) = self.keys();
        let epoch = self.atlas_epoch();
        if let (Some(first), Some(rows)) = (self.view.cursor, self.rows.as_ref()) {
            let mut planner = Planner {
                rows,
                prepare: &self.prepare,
                results: &self.results,
                pool: &self.pool,
                outstanding: &mut self.outstanding,
                jobs: &mut self.jobs,
                dropped: &mut self.stats.jobs_dropped,
                pass: self.pass,
                width,
                scale,
                epoch,
            };
            let view_h = f64::from(self.viewport.h);
            let (down, reach) = (self.moving_down, &self.reach);
            let up_px = f64::from(reach.above + if down { 0.0 } else { reach.bonus }) * view_h;
            let down_px = f64::from(reach.below + if down { reach.bonus } else { 0.0 }) * view_h;
            let index = &self.index;

            // rows in view, first priority
            let mut cursor = first;
            let mut bottom = self.view.top - self.view.scroll;
            let mut last;
            loop {
                let row = index.row(&cursor);
                planner.consider(cursor.index(), row.id, row.data, 0);
                bottom += f64::from(row.height);
                last = cursor;
                if !index.skip(&mut cursor) || cursor.index() >= self.view.end {
                    break;
                }
            }
            // rows below, then above, alternating by distance
            let (mut below, mut above) = (last, first);
            let mut above_edge = self.view.top - self.view.scroll;
            let (mut k_below, mut k_above) = (0u32, 0u32);
            let (mut more_below, mut more_above) = (true, true);
            while more_below || more_above {
                more_below = more_below && bottom < view_h + down_px && index.skip(&mut below);
                if more_below {
                    k_below += 1;
                    let row = index.row(&below);
                    planner.consider(below.index(), row.id, row.data, ring(k_below, down));
                    bottom += f64::from(row.height);
                }
                more_above = more_above && above_edge > -up_px && index.skip_back(&mut above);
                if more_above {
                    k_above += 1;
                    let row = index.row(&above);
                    planner.consider(above.index(), row.id, row.data, ring(k_above, !down));
                    above_edge -= f64::from(row.height);
                }
            }
        }
        // jobs the walk did not meet are stale
        let (pass, pool, dropped) = (self.pass, &self.pool, &mut self.stats.jobs_dropped);
        self.outstanding.retain(|_, out| {
            if out.seen == pass {
                return true;
            }
            let gone = pool.cancel(&out.state);
            *dropped += u64::from(gone);
            !gone
        });
        self.pool.submit(&mut self.jobs);
    }

    /// Plans the retention sweep for the current view.
    pub(super) fn plan_sweep(&mut self) {
        let (scroll, view_h) = (self.view.scroll, f64::from(self.viewport.h));
        let reach = f64::from(self.reach.retain) * view_h;
        let lo = self.index.row_at(scroll - reach).unwrap_or(0);
        let hi = self
            .index
            .row_at(scroll + view_h + reach)
            .map_or(0, |i| i + 1);
        self.sweep.lo = lo;
        self.sweep.hi = hi;
        self.sweep.active = self.stats.chunks_retained > 0;
    }

    /// Drops the retained chunks of a few index chunks outside the
    /// retention window.
    pub(super) fn sweep_step(&mut self) {
        if !self.sweep.active {
            return;
        }
        for _ in 0..SWEEP_CHUNKS {
            let sweep = &mut self.sweep;
            if sweep.chunk >= self.index.chunk_count() {
                sweep.active = false;
                sweep.restart();
                return;
            }
            let len = self.index.chunk_len(sweep.chunk);
            let outside = sweep.start + len <= sweep.lo || sweep.start >= sweep.hi;
            if outside && self.index.chunk_held(sweep.chunk) > 0 {
                let stats = &mut self.stats;
                self.index
                    .release_held(sweep.chunk, sweep.start, |_, entry| {
                        if let Some(held) = entry.held.take() {
                            Self::forget(stats, &held);
                        }
                        true
                    });
            }
            sweep.start += len;
            sweep.chunk += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use ev_draw::arena::{Arena, HeapBlocks};
    use ev_draw::chunk::ChunkBuilder;
    use ev_draw::geom::Size;

    use super::*;

    #[test]
    fn rings_alternate_with_the_favored_side_first() {
        let below: Vec<u32> = (1..=3).map(|k| ring(k, true)).collect();
        let above: Vec<u32> = (1..=3).map(|k| ring(k, false)).collect();
        assert_eq!((below, above), (vec![1, 3, 5], vec![2, 4, 6]));
    }

    #[test]
    fn a_burst_of_results_wakes_once() {
        let arena = Arena::new(Arc::new(HeapBlocks::new()), 16);
        let results = Results::default();
        let wakes = AtomicUsize::new(0);
        let wake = || {
            wakes.fetch_add(1, Ordering::SeqCst);
        };
        let done = |id| Done {
            key: JobKey {
                id,
                rev: 0,
                width: 0,
                scale: 0,
            },
            prepared: Prepared {
                height: 1.0,
                chunk: ChunkBuilder::new().finish(Size::new(1.0, 1.0), &arena),
            },
        };
        for id in 0..5 {
            results.push(done(id), &wake);
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        let mut taken = Vec::new();
        results.take(&mut taken);
        assert_eq!(taken.len(), 5);
        // drained: the next result wakes again
        results.push(done(9), &wake);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        let mut none = Vec::new();
        taken.clear();
        results.take(&mut taken);
        results.take(&mut none);
        assert_eq!((taken.len(), none.len()), (1, 0));
    }
}

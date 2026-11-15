//! Published snapshots: the only way state crosses from the runtime to
//! the UI thread.
//!
//! Contract: a [`Slot`] holds the newest `Arc` snapshot of something. A
//! reader loads it from any thread without waiting on the publisher
//! (arc-swap, no lock). A wake is a hint and state is the truth: a reader
//! that takes a wake and then loads sees a snapshot at least as new as the
//! publish that caused the wake. Registering interest wakes once, so a
//! publish that raced the registration (it saw an unwatched slot) is not
//! missed. Limits: a slot keeps one snapshot, so a reader that wants every
//! intermediate state must not use it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, fence};

use arc_swap::ArcSwap;

/// Coalesces wakes toward the UI thread. The UI installs a callback (in
/// production it posts to the main run loop). [`Wakes::wake`] calls it
/// only when no wake is pending; the UI calls [`Wakes::take`] at the start
/// of a frame to clear the flag. Clones share one flag.
#[derive(Clone)]
pub struct Wakes {
    inner: Arc<WakesInner>,
}

struct WakesInner {
    pending: AtomicBool,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl Wakes {
    /// A wake source that runs `notify` once per burst of wakes.
    pub fn new(notify: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            inner: Arc::new(WakesInner {
                pending: AtomicBool::new(false),
                notify: Box::new(notify),
            }),
        }
    }

    /// Asks the UI to read its slots. A million calls before the UI takes
    /// the wake run `notify` once.
    pub fn wake(&self) {
        // AcqRel pairs with `take`: a reader that clears the flag after
        // this swap sees every store made before the swap.
        if !self.inner.pending.swap(true, Ordering::AcqRel) {
            (self.inner.notify)();
        }
    }

    /// Clears the pending flag and reports whether it was set. The UI
    /// calls it first in a frame, then reads its slots.
    pub fn take(&self) -> bool {
        self.inner.pending.swap(false, Ordering::AcqRel)
    }
}

/// The newest snapshot of something, readable from any thread without
/// waiting on the writer. Clones share the slot.
pub struct Slot<T> {
    inner: Arc<SlotInner<T>>,
}

struct SlotInner<T> {
    cell: ArcSwap<T>,
    generation: AtomicU64,
    watched: AtomicBool,
    wakes: Wakes,
    /// Wakes the runtime tasks that wait for a publish: see
    /// [`Slot::changed`].
    published: tokio::sync::Notify,
}

impl<T> Clone for Slot<T> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl<T> Slot<T> {
    /// A slot that holds `initial` at generation zero and wakes `hub`
    /// when published to while watched.
    pub fn new(initial: Arc<T>, hub: &Wakes) -> Self {
        Self {
            inner: Arc::new(SlotInner {
                cell: ArcSwap::new(initial),
                generation: AtomicU64::new(0),
                watched: AtomicBool::new(false),
                wakes: hub.clone(),
                published: tokio::sync::Notify::new(),
            }),
        }
    }

    /// The newest snapshot. It allocates nothing and never waits.
    pub fn load(&self) -> Arc<T> {
        self.inner.cell.load_full()
    }

    /// Rises by one per publish. A reader compares it with the value it
    /// saw last to skip an unchanged slot without loading.
    pub fn generation(&self) -> u64 {
        self.inner.generation.load(Ordering::Acquire)
    }

    /// The newest snapshot and a generation it is at least as new as: what
    /// a reader keeps to know later whether the slot moved on. The
    /// generation is read first, so a publish between the two reads makes
    /// the snapshot newer than the generation, and the reader only loads
    /// once more; the other order would pair an old snapshot with a new
    /// generation, and the reader would take the old one for current
    /// until the next publish.
    pub fn load_with_generation(&self) -> (Arc<T>, u64) {
        self.paired(|| {})
    }

    /// [`load_with_generation`](Self::load_with_generation) with
    /// `between` run between its two reads, for the test that publishes
    /// there.
    fn paired(&self, between: impl FnOnce()) -> (Arc<T>, u64) {
        let generation = self.generation();
        between();
        (self.load(), generation)
    }

    /// Replaces the snapshot, raises the generation, and wakes the UI if
    /// the slot is watched. The replaced `Arc` is dropped here, on the
    /// publisher's thread, unless a reader still holds a clone.
    pub fn publish(&self, next: Arc<T>) {
        let replaced = self.inner.cell.swap(next);
        // after the swap: a reader that sees the new generation loads the
        // new snapshot or a newer one.
        self.inner.generation.fetch_add(1, Ordering::Release);
        // pairs with the fence in `watch`: either this load sees the
        // registration, or the registration's wake follows this swap.
        fence(Ordering::SeqCst);
        if self.inner.watched.load(Ordering::Acquire) {
            self.inner.wakes.wake();
        }
        // a no-op while no runtime task waits.
        self.inner.published.notify_waiters();
        drop(replaced);
    }

    /// Resolves once the generation is not `seen`: at once when it
    /// already differs, else after the next publish. For runtime tasks
    /// that follow a slot, as the UI follows it with `generation`. A wake
    /// is a hint: load the slot after it.
    pub async fn changed(&self, seen: u64) {
        loop {
            let mut waiting = std::pin::pin!(self.inner.published.notified());
            // registered before the check, so a publish between the two
            // is not lost.
            waiting.as_mut().enable();
            if self.generation() != seen {
                return;
            }
            waiting.await;
        }
    }

    /// Whether the UI watches the slot: only a watched slot wakes it.
    pub fn is_watched(&self) -> bool {
        self.inner.watched.load(Ordering::Acquire)
    }

    /// The UI registers interest: only watched slots wake it. Watching
    /// wakes once, because a publish that ran before the registration
    /// woke nobody: the UI reads the slot after that wake and sees it.
    pub fn watch(&self, watched: bool) {
        self.inner.watched.store(watched, Ordering::Release);
        if watched {
            fence(Ordering::SeqCst);
            self.inner.wakes.wake();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::thread;

    use super::*;

    fn counting() -> (Wakes, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let wakes = Wakes::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        });
        (wakes, calls)
    }

    #[test]
    fn a_publish_between_the_reads_never_pairs_an_old_snapshot_with_a_newer_generation() {
        let (wakes, _) = counting();
        // each value is the number of publishes that made it current
        let slot = Slot::new(Arc::new(0u64), &wakes);
        slot.publish(Arc::new(1));
        let (snap, generation) = slot.paired(|| slot.publish(Arc::new(2)));
        assert!(
            *snap >= generation,
            "snapshot {snap} paired with generation {generation}: it would pass for current"
        );
        // the reader that kept the pair sees the slot moved on, and the
        // next pair is current
        assert_ne!(slot.generation(), generation);
        let (snap, generation) = slot.load_with_generation();
        assert_eq!((*snap, generation), (2, 2));
    }

    #[test]
    fn a_million_publishes_notify_once() {
        let (wakes, calls) = counting();
        let slot = Slot::new(Arc::new(0u64), &wakes);
        slot.watch(true);
        for i in 1..=1_000_000u64 {
            slot.publish(Arc::new(i));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(*slot.load(), 1_000_000);
        assert_eq!(slot.generation(), 1_000_000);
    }

    #[test]
    fn take_rearms_the_notify() {
        let (wakes, calls) = counting();
        let slot = Slot::new(Arc::new(0u8), &wakes);
        slot.watch(true);
        slot.publish(Arc::new(1));
        assert!(wakes.take());
        assert!(!wakes.take(), "a second take finds nothing pending");
        slot.publish(Arc::new(2));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn unwatched_slots_wake_nothing() {
        let (wakes, calls) = counting();
        let slot = Slot::new(Arc::new(0u8), &wakes);
        slot.publish(Arc::new(1));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert!(!wakes.take());
        assert_eq!(
            slot.generation(),
            1,
            "a publish still raises the generation"
        );
        slot.watch(true);
        slot.publish(Arc::new(2));
        slot.watch(false);
        slot.publish(Arc::new(3));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn clones_share_one_slot() {
        let (wakes, _) = counting();
        let slot = Slot::new(Arc::new(String::from("a")), &wakes);
        let other = slot.clone();
        other.publish(Arc::new(String::from("b")));
        assert_eq!(*slot.load(), "b");
        assert_eq!(slot.generation(), 1);
    }

    #[test]
    fn publisher_drops_the_replaced_snapshot() {
        struct Marker(Arc<parking_lot::Mutex<Option<thread::ThreadId>>>);
        impl Drop for Marker {
            fn drop(&mut self) {
                *self.0.lock() = Some(thread::current().id());
            }
        }
        let (wakes, _) = counting();
        let dropped_on = Arc::new(parking_lot::Mutex::new(None));
        let slot = Slot::new(Arc::new(Marker(Arc::clone(&dropped_on))), &wakes);
        let writer = slot.clone();
        let publisher = thread::spawn(move || {
            writer.publish(Arc::new(Marker(Arc::default())));
            thread::current().id()
        });
        let publisher_id = publisher.join().expect("publisher thread");
        assert_eq!(*dropped_on.lock(), Some(publisher_id));
    }

    #[test]
    fn reader_never_goes_backwards_and_sees_the_last_value() {
        const LAST: u64 = 200_000;
        let (wakes, _) = counting();
        let slot = Slot::new(Arc::new(0u64), &wakes);
        slot.watch(true);
        let writer = slot.clone();
        let done = Arc::new(AtomicBool::new(false));
        let finished = Arc::clone(&done);
        let publisher = thread::spawn(move || {
            for i in 1..=LAST {
                writer.publish(Arc::new(i));
            }
            finished.store(true, Ordering::Release);
        });
        let (mut last_generation, mut seen) = (0, 0);
        loop {
            let finished = done.load(Ordering::Acquire);
            // the reader only looks after a wake, as the UI does.
            if wakes.take() {
                let generation = slot.generation();
                let value = *slot.load();
                assert!(generation >= last_generation, "generation went backwards");
                assert!(value >= seen, "value went backwards");
                // values equal their publish count, and the generation is
                // raised after the swap, so a load after reading it is at
                // least that new.
                assert!(value >= generation, "load older than the generation");
                (last_generation, seen) = (generation, value);
            }
            if finished {
                break;
            }
            thread::yield_now();
        }
        // a publish after the last take left a wake pending: one more
        // take finds it, so the final value is never missed.
        if wakes.take() {
            seen = *slot.load();
        }
        publisher.join().expect("publisher thread");
        assert_eq!(seen, LAST);
        assert_eq!(slot.generation(), LAST);
    }
}

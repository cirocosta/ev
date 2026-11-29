//! One modal owns one finite current key set. Sampling never demands an image.

use std::sync::Arc;

use ev_draw::image::{ImageKey, ImageState, ImageStore};
use parking_lot::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Missing,
    Pending,
    Ready,
    Failed,
}

pub(crate) fn status(store: &ImageStore, key: ImageKey) -> Status {
    if !store.contains(key) {
        return Status::Missing;
    }
    match store.peek(key) {
        ImageState::Pending { .. } => Status::Pending,
        ImageState::Ready(_) => Status::Ready,
        ImageState::Failed(_) => Status::Failed,
    }
}

pub(crate) struct Keys(pub(crate) Vec<ImageKey>);

struct State {
    active: bool,
    epoch: u64,
    keys: Option<Arc<Keys>>,
    generation: Option<u64>,
    sampled: Arc<[Status]>,
}

struct Snapshot {
    epoch: u64,
    keys: Arc<Keys>,
    previous: Arc<[Status]>,
    seen: Option<u64>,
}

pub(crate) struct Observer {
    owner: u64,
    state: Mutex<State>,
    #[cfg(test)]
    sampled_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(crate) published_hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Observer {
    pub(crate) fn new(owner: u64) -> Self {
        Self {
            owner,
            #[cfg(test)]
            sampled_hook: Mutex::new(None),
            #[cfg(test)]
            published_hook: Mutex::new(None),
            state: Mutex::new(State {
                active: true,
                epoch: 0,
                keys: None,
                generation: None,
                sampled: Arc::default(),
            }),
        }
    }

    // callers retain the displaced set until it can leave with worker-owned data.
    pub(crate) fn advance(&self, epoch: u64) -> Option<Arc<Keys>> {
        let mut state = self.state.lock();
        state.epoch = epoch;
        state.generation = None;
        state.keys.take()
    }

    pub(crate) fn close(&self) -> Option<Arc<Keys>> {
        let mut state = self.state.lock();
        state.active = false;
        state.epoch = state.epoch.wrapping_add(1);
        state.keys.take()
    }

    // close, epoch validation and publication share this lock. no iteration or
    // displaced-set destruction happens while the guard lives.
    pub(crate) fn publish(&self, epoch: u64, keys: Arc<Keys>) -> Option<Arc<Keys>> {
        let mut state = self.state.lock();
        if !state.active || state.epoch != epoch {
            return None;
        }
        if let Some(current) = &state.keys {
            return Some(Arc::clone(current));
        }
        state.keys = Some(Arc::clone(&keys));
        state.generation = None;
        drop(state);
        #[cfg(test)]
        {
            let hook = self.published_hook.lock().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        Some(keys)
    }

    pub(crate) fn sample(&self, store: &ImageStore, waker: &ev_host::Waker) -> Option<u64> {
        // record before sampling: a completion during peek stays unsampled.
        let generation = store.generation();
        let snapshot = self.snapshot(generation)?;
        let sampled = snapshot
            .keys
            .0
            .iter()
            .map(|key| status(store, *key))
            .collect();
        #[cfg(test)]
        {
            let hook = self.sampled_hook.lock().take();
            if let Some(hook) = hook {
                hook();
            }
        }
        let accepted = self.commit(&snapshot, generation, sampled);
        if accepted.is_some() && store.generation() != generation {
            waker.wake();
        }
        accepted.filter(|changed| *changed).map(|_| self.owner)
    }

    fn snapshot(&self, generation: u64) -> Option<Snapshot> {
        let state = self.state.lock();
        if !state.active || state.generation == Some(generation) {
            return None;
        }
        Some(Snapshot {
            epoch: state.epoch,
            keys: Arc::clone(state.keys.as_ref()?),
            previous: Arc::clone(&state.sampled),
            seen: state.generation,
        })
    }

    fn commit(&self, snapshot: &Snapshot, generation: u64, sampled: Vec<Status>) -> Option<bool> {
        // compare exact ordered statuses and allocate outside the close lock.
        let changed = snapshot.seen.is_none() || snapshot.previous.as_ref() != sampled.as_slice();
        let sampled: Arc<[Status]> = sampled.into();
        let mut state = self.state.lock();
        if !state.active
            || state.epoch != snapshot.epoch
            || state.generation != snapshot.seen
            || !Arc::ptr_eq(&state.sampled, &snapshot.previous)
            || !state
                .keys
                .as_ref()
                .is_some_and(|keys| Arc::ptr_eq(keys, &snapshot.keys))
        {
            return None;
        }
        state.generation = Some(generation);
        let old = std::mem::replace(&mut state.sampled, sampled);
        drop(state);
        drop(old);
        Some(changed)
    }

    #[cfg(test)]
    fn accept(
        &self,
        epoch: u64,
        keys: &Arc<Keys>,
        generation: u64,
        sampled: Vec<Status>,
    ) -> Option<u64> {
        let snapshot = {
            let state = self.state.lock();
            Snapshot {
                epoch,
                keys: Arc::clone(keys),
                previous: Arc::clone(&state.sampled),
                seen: state.generation,
            }
        };
        self.commit(&snapshot, generation, sampled)
            .filter(|changed| *changed)
            .map(|_| self.owner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Barrier,
        atomic::{AtomicUsize, Ordering},
    };

    fn keys(n: u64) -> Arc<Keys> {
        Arc::new(Keys(vec![ImageKey::of(&n.to_le_bytes())]))
    }
    fn waker() -> (ev_host::Waker, Arc<AtomicUsize>) {
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&wakes);
        (
            ev_host::Waker::new(
                Arc::default(),
                Arc::new(move || {
                    count.fetch_add(1, Ordering::Relaxed);
                }),
            ),
            wakes,
        )
    }

    #[test]
    fn missing_and_registered_without_demand_have_one_static_baseline() {
        let store = ImageStore::new();
        let observer = Observer::new(7);
        let keys = keys(1);
        observer.advance(1);
        observer.publish(1, Arc::clone(&keys)).expect("active");
        let (wake, count) = waker();
        assert_eq!(observer.sample(&store, &wake), Some(7));
        assert_eq!(observer.state.lock().sampled.as_ref(), &[Status::Missing]);
        assert_eq!(observer.sample(&store, &wake), None);
        observer.advance(2);
        observer.publish(2, Arc::clone(&keys)).expect("new epoch");
        store.register(keys.0[0], Some((16, 16)), |_| {
            panic!("sampling must not demand")
        });
        assert_eq!(
            observer.sample(&store, &wake),
            Some(7),
            "unchanged generation needs a fresh baseline"
        );
        assert_eq!(observer.state.lock().sampled.as_ref(), &[Status::Pending]);
        for _ in 0..10 {
            assert_eq!(observer.sample(&store, &wake), None);
        }
        assert_eq!(store.stats().loads, 0);
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_held_old_publication_cannot_republish_after_close_or_epoch_replacement() {
        let observer = Arc::new(Observer::new(7));
        observer.advance(1);
        let barrier = Arc::new(Barrier::new(2));
        let (held, gate) = (Arc::clone(&observer), Arc::clone(&barrier));
        let job = std::thread::spawn(move || {
            let keys = keys(1);
            gate.wait();
            gate.wait();
            assert!(held.publish(1, keys).is_none());
        });
        barrier.wait();
        observer.advance(2);
        let current = keys(2);
        observer.publish(2, Arc::clone(&current)).expect("current");
        barrier.wait();
        job.join().expect("worker");
        assert!(Arc::ptr_eq(
            observer.state.lock().keys.as_ref().expect("keys"),
            &current
        ));
        observer.close();
        assert!(observer.publish(2, keys(3)).is_none());
        assert!(observer.state.lock().keys.is_none());
    }

    #[test]
    fn sampled_old_epoch_and_closed_owner_cannot_report_or_replace_current_sample() {
        let observer = Observer::new(7);
        let old = keys(1);
        observer.publish(0, Arc::clone(&old)).expect("old");
        observer.advance(1);
        let current = keys(2);
        observer.publish(1, Arc::clone(&current)).expect("current");
        assert_eq!(observer.accept(0, &old, 5, vec![Status::Ready]), None);
        assert_eq!(
            observer.accept(1, &current, 5, vec![Status::Pending]),
            Some(7)
        );
        observer.close();
        assert_eq!(observer.accept(1, &current, 6, vec![Status::Ready]), None);
        assert_eq!(observer.state.lock().sampled.as_ref(), &[Status::Pending]);
    }

    #[test]
    fn exact_ordered_statuses_detect_swapped_tiles_with_equal_counts() {
        let observer = Observer::new(7);
        let keys = Arc::new(Keys(vec![ImageKey::of(b"a"), ImageKey::of(b"b")]));
        observer.publish(0, Arc::clone(&keys)).expect("active");
        assert_eq!(
            observer.accept(0, &keys, 1, vec![Status::Ready, Status::Pending]),
            Some(7)
        );
        assert_eq!(
            observer.accept(0, &keys, 2, vec![Status::Pending, Status::Ready]),
            Some(7)
        );
        assert_eq!(
            observer.accept(0, &keys, 3, vec![Status::Pending, Status::Ready]),
            None
        );
    }
    #[test]
    fn known_size_completion_during_sample_stays_pending_until_the_next_generation_sample() {
        use std::sync::mpsc;
        use std::time::Duration;
        let store = ImageStore::new();
        let observer = Observer::new(7);
        let keys = keys(9);
        observer.publish(0, Arc::clone(&keys)).expect("active");
        let (entered, began) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let held = Mutex::new(held);
        store.register(keys.0[0], Some((16, 16)), move |_| {
            entered.send(()).expect("entered");
            held.lock()
                .recv_timeout(Duration::from_secs(20))
                .expect("release");
            ev_draw::image::Pixels::from_straight(16, 16, vec![0; 1024])
        });
        let (wake, count) = waker();
        assert_eq!(observer.sample(&store, &wake), Some(7));
        // only the test demands a load. the observer always remains passive.
        let _pending = store.get(keys.0[0]);
        began
            .recv_timeout(Duration::from_secs(20))
            .expect("loader entered");
        observer.state.lock().generation = None;
        let completing = store.clone();
        *observer.sampled_hook.lock() = Some(Box::new(move || {
            release.send(()).expect("release");
            assert!(completing.wait_idle(Duration::from_secs(20)));
        }));
        observer.sample(&store, &wake);
        assert_eq!(observer.state.lock().sampled.as_ref(), &[Status::Pending]);
        assert_ne!(
            observer.state.lock().generation,
            Some(store.generation()),
            "later unsampled generation was not consumed"
        );
        assert_eq!(
            count.load(Ordering::Relaxed),
            1,
            "one coalesced continuation"
        );
        let mut changed = Vec::new();
        assert_eq!(
            store.drain_changed(&mut changed),
            0,
            "known-size ready is not an inline size change"
        );
        assert_eq!(observer.sample(&store, &wake), Some(7));
        assert_eq!(observer.state.lock().sampled.as_ref(), &[Status::Ready]);
        assert_eq!(observer.sample(&store, &wake), None);
    }
    #[test]
    fn an_older_sample_of_the_same_key_set_cannot_overwrite_a_newer_sample() {
        let observer = Observer::new(7);
        observer.publish(0, keys(1)).expect("active");
        let old = observer.snapshot(1).expect("old sample");
        let new = observer.snapshot(2).expect("new sample");
        assert_eq!(observer.commit(&new, 2, vec![Status::Ready]), Some(true));
        assert_eq!(observer.commit(&old, 1, vec![Status::Pending]), None);
        let state = observer.state.lock();
        assert_eq!(state.generation, Some(2));
        assert_eq!(state.sampled.as_ref(), &[Status::Ready]);
    }
    #[test]
    fn a_closed_sampling_epoch_cannot_schedule_a_continuation() {
        let store = ImageStore::new();
        let observer = Arc::new(Observer::new(7));
        observer.publish(0, keys(1)).expect("active");
        let closed = Arc::downgrade(&observer);
        let completing = store.clone();
        *observer.sampled_hook.lock() = Some(Box::new(move || {
            closed.upgrade().expect("owner").close();
            completing.request(ImageKey::of(b"completion after close"), |_| {
                ev_draw::image::Pixels::from_straight(1, 1, vec![0; 4])
            });
            assert!(completing.wait_idle(std::time::Duration::from_secs(20)));
        }));
        let (wake, count) = waker();
        assert_eq!(observer.sample(&store, &wake), None);
        assert_eq!(
            count.load(Ordering::Relaxed),
            0,
            "rejected sampling epoch has no continuation"
        );
    }
}

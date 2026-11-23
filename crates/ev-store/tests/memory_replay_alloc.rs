//! Separate test binary so live allocation counts cannot include other tests.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use ev_store::memory::{Draft, Edit, FactSource, Store};

struct Counting;
static LIVE: AtomicUsize = AtomicUsize::new(0);

// SAFETY: allocation and deallocation are forwarded unchanged to System.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller upholds the layout contract.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE.fetch_add(layout.size(), Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        // SAFETY: the caller upholds the pointer and layout contract.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn one_unread_version_does_not_keep_the_store_history_alive() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("memory"), "test").unwrap();
    let first = store
        .add(
            Draft {
                level: "machine".into(),
                text: "a remembered fact".into(),
                ..Draft::default()
            },
            FactSource::default(),
            false,
        )
        .unwrap();
    let mut watcher = store.watch(0).unwrap();
    for _ in 0..4000 {
        store
            .change(&first.fact.id, Edit::default(), FactSource::default())
            .unwrap();
    }
    drop(store);
    for event in watcher.receiver.try_iter() {
        drop(event);
    }
    let before = LIVE.load(Relaxed);
    assert_eq!(
        watcher.next_replay_page().unwrap().as_slice(),
        std::slice::from_ref(&first)
    );
    let released = before.saturating_sub(LIVE.load(Relaxed));
    assert!(
        released < 128 << 10,
        "one unread version kept {released} live heap bytes"
    );
}

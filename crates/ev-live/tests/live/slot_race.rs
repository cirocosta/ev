//! A publish that races the registration of interest must not be lost.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use ev_live::{Slot, Wakes};

/// The UI side: it registers a slot and waits for a wake, as a frame
/// loop does, then reads. The publisher runs at the same moment, so over
/// many rounds the publish lands before, during, and after the
/// registration. Without a wake at registration, a publish that saw an
/// unwatched slot woke nobody and the wait below would never end; it is
/// bounded, so that shows as a failure and not a hang.
#[test]
fn a_publish_racing_the_registration_still_wakes_the_reader() {
    for round in 0..2000u64 {
        let ui = thread::current();
        let wakes = Wakes::new(move || ui.unpark());
        let slot = Slot::new(Arc::new(0u64), &wakes);
        let gate = Arc::new(Barrier::new(2));
        let publisher = {
            let (slot, gate) = (slot.clone(), Arc::clone(&gate));
            thread::spawn(move || {
                gate.wait();
                slot.publish(Arc::new(round + 1));
            })
        };
        gate.wait();
        slot.watch(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if wakes.take() && *slot.load() == round + 1 {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "round {round}: the publish was missed (value {})",
                slot.load()
            );
            thread::park_timeout(Duration::from_millis(5));
        }
        publisher.join().expect("publisher");
    }
}

#[test]
fn watching_wakes_once_even_without_a_publish() {
    let wakes_seen = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&wakes_seen);
    let wakes = Wakes::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    let slot = Slot::new(Arc::new(1u8), &wakes);
    slot.publish(Arc::new(2));
    assert_eq!(wakes_seen.load(Ordering::SeqCst), 0, "unwatched");
    slot.watch(true);
    assert_eq!(wakes_seen.load(Ordering::SeqCst), 1, "registration wakes");
    assert!(wakes.take());
    slot.watch(false);
    assert_eq!(wakes_seen.load(Ordering::SeqCst), 1, "unwatching is silent");
}

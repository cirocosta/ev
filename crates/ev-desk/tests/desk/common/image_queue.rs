//! a slot becomes available while every worker remains blocked.

use std::sync::{Mutex, mpsc};
use std::time::Duration;

use ev_draw::image::{ImageKey, Pixels};

use super::Rig;

const LIMIT: Duration = Duration::from_secs(20);

fn settle(rig: &mut Rig) {
    rig.pump();
    assert!(rig.images.wait_idle(LIMIT));
    rig.pump();
}

pub fn saturate(rig: &mut Rig) -> [mpsc::Sender<()>; 2] {
    settle(rig);
    let held = std::array::from_fn(|n| {
        let (entered, started) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let held = Mutex::new(held);
        rig.images
            .request(ImageKey::of(&n.to_le_bytes()), move |_| {
                entered.send(()).unwrap();
                let _ = held.lock().unwrap().recv_timeout(LIMIT);
                Pixels::from_straight(1, 1, vec![0; 4])
            });
        started.recv_timeout(LIMIT).unwrap();
        release
    });
    for n in 1..=1024 {
        rig.images
            .request(ImageKey(n), |_| Pixels::from_straight(1, 1, vec![0; 4]));
    }
    assert_eq!(rig.images.stats().pending, 1026);
    held
}

pub fn free_slot(rig: &mut Rig) {
    let generation = rig.images.generation();
    rig.images.remove(ImageKey(1));
    assert_ne!(rig.images.generation(), generation, "a load was deferred");
    rig.pump();
}

pub fn release_workers(rig: &mut Rig, held: [mpsc::Sender<()>; 2]) {
    drop(held);
    // drain the queued work, then any fresh demand from the wake it sent.
    settle(rig);
    settle(rig);
}

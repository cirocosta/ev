//! A steady frame and a scroll frame of the real window allocate nothing
//! on the UI thread after warm-up. The counting allocator counts per
//! thread, so each test sees only its own allocations.

mod common;

use common::{Rig, calm};
use ev_gauge::alloc::{Counting, thread_counts};
use ev_host::Event;

#[global_allocator]
static ALLOC: Counting = Counting;

/// The label of the feed's jump control.
const PILL: &str = "Jump to latest";

/// A rig on a paused world, ready, with the pool quiet.
fn rig() -> Rig {
    let params = ev_live::Params {
        replay_events: 3000,
        ..calm()
    };
    let mut rig = Rig::new(params, 1);
    rig.firehose.pause_live();
    rig.ready();
    for _ in 0..30 {
        rig.nudge();
    }
    rig
}

/// Allocations the closure made on this thread.
fn allocations(work: impl FnOnce()) -> u64 {
    let before = thread_counts().0;
    work();
    thread_counts().0 - before
}

#[test]
fn a_steady_frame_allocates_nothing() {
    let mut rig = rig();
    let window = rig.window;
    let mut worst = 0;
    for n in 0..200 {
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        if n >= 20 {
            assert!(drew, "frame {n} was not drawn: nothing was measured");
            worst = worst.max(allocs);
        }
    }
    assert_eq!(worst, 0, "a steady frame allocated");
}

#[test]
fn a_scroll_frame_allocates_nothing() {
    let mut rig = rig();
    let window = rig.window;
    // walk the path once so that every row on it is prepared (the
    // measured walk is shorter than this one)
    for _ in 0..200 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.nudge();
    }
    for _ in 0..200 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(40.0);
        rig.nudge();
    }
    // warm up: the "Jump to latest" pill is built the first time the reader
    // is far enough from the end, and that build allocates once; scroll
    // until the pill is on screen, so that what follows is steady
    let mut warm = 0;
    while rig.center_of(PILL).is_none() {
        assert!(warm < 100, "the pill never showed in {warm} frames");
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.nudge();
        warm += 1;
    }
    let mut worst = 0;
    let mut total = 0;
    for n in 0..100 {
        rig.desk()
            .feed()
            .expect("feed")
            .view()
            .surface_mut()
            .scroll_by(-40.0);
        rig.script.send(window, Event::Visibility(true));
        let mut drew = false;
        let allocs = allocations(|| {
            drew = rig.script.frame(window);
        });
        assert!(drew, "frame {n} was not drawn: nothing was measured");
        assert!(rig.center_of(PILL).is_some(), "frame {n} lost the pill");
        worst = worst.max(allocs);
        total += allocs;
    }
    assert_eq!(worst, 0, "a scroll frame allocated ({total} in all)");
}

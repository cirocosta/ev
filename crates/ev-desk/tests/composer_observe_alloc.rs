//! Looking at a send that waits for its fate costs nothing: the composer
//! reads the request's id, and takes what it sent only when the fate is
//! in (issue #877).
//!
//! This is its own test target, not a module of `desk`: it installs a
//! global allocator that counts allocations, which no other test may
//! share.

#[path = "desk/common/mod.rs"]
mod common;

use common::{Rig, journal};
use ev_gauge::alloc::{Counting, thread_counts};

#[global_allocator]
static ALLOC: Counting = Counting;

#[test]
fn a_send_that_waits_is_looked_at_without_allocating() {
    let (mut rig, bus) = Rig::with_bus(&journal(&[("hello", "hi there")]));
    bus.hold(true);
    // the box takes the keyboard
    rig.cmd('l', ev_host::code::L);
    rig.type_text("a message long enough that a copy of it allocates");
    rig.enter(false);
    rig.settle("the send waits", |desk| {
        desk.feed().is_some_and(|f| f.composer.sending())
    });
    let desk = rig.desk();
    desk.observe_requests();
    let before = thread_counts().0;
    for _ in 0..100 {
        desk.observe_requests();
    }
    let allocs = thread_counts().0 - before;
    assert_eq!(
        allocs, 0,
        "100 looks at a waiting send allocated {allocs} times"
    );
    assert!(desk.feed().is_some_and(|f| f.composer.sending()));
    bus.hold(false);
}

//! A completed but unconsumed answer must not become the UI thread's
//! last inbox payload. The barrier runs after enqueue and producer drop.

use std::sync::Arc;
use std::time::Duration;

use crate::md_preview::{toggle, with_file};

#[test]
fn a_queued_preview_answer_is_destroyed_off_thread_when_the_desk_drops() {
    let (mut rig, _bus) = with_file("README.md", &"paragraph\n\n".repeat(700));
    let gate = rig.desk().md_gate().clone();
    let owners = Arc::strong_count(rig.desk().inbox());
    let dropped = gate.document_drops();
    let built_dropped = gate.build_drops();
    gate.hold(true);
    toggle(&mut rig);
    let preview = rig.desk().shown_preview().expect("preview");
    assert!(preview.document().is_empty());
    assert_eq!(preview.shown(), None, "the large answer is not installed");
    let before = gate.posted();
    gate.pass(1);
    gate.wait_posted(before);
    // no pump after the post: only Desk and its file adapter still own
    // the inbox; the producer's additional handle was released
    assert_eq!(Arc::strong_count(rig.desk().inbox()), owners);
    assert!(rig.desk().inbox().waiting());
    let caller = std::thread::current().id();
    drop(rig);
    let released = dropped
        .recv_timeout(Duration::from_secs(10))
        .expect("queued document destruction");
    assert_ne!(
        released, caller,
        "the queued document was destroyed on the UI thread"
    );
    assert_ne!(
        built_dropped
            .recv_timeout(Duration::from_secs(10))
            .expect("queued surface index destruction"),
        caller
    );
}

#[test]
fn an_answer_posted_after_desk_teardown_is_rejected_on_the_worker() {
    let (mut rig, _bus) = with_file("README.md", &"paragraph\n\n".repeat(700));
    let gate = rig.desk().md_gate().clone();
    let dropped = gate.document_drops();
    let built_dropped = gate.build_drops();
    gate.hold(true);
    let entered = gate.entered();
    toggle(&mut rig);
    gate.wait_entered(entered);
    assert!(
        rig.desk()
            .shown_preview()
            .expect("preview")
            .document()
            .is_empty()
    );
    let inbox = Arc::clone(rig.desk().inbox());
    let before = gate.posted();
    let caller = std::thread::current().id();
    drop(rig);
    gate.hold(false);
    gate.wait_posted(before);
    assert!(
        !inbox.waiting(),
        "the closed inbox must not retain the late answer"
    );
    assert!(inbox.pop().is_none());
    let released = dropped
        .recv_timeout(Duration::from_secs(10))
        .expect("late document destruction");
    assert_ne!(released, caller);
    assert_ne!(
        built_dropped
            .recv_timeout(Duration::from_secs(10))
            .expect("late surface index destruction"),
        caller
    );
}

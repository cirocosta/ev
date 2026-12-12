use crate::common::image_queue::{free_slot, release_workers, saturate};

use super::*;

#[test]
fn visible_detail_retries_when_one_slot_opens() {
    let mut rig = fixture(None);
    let overview = modal_keys(&rig);
    let held = saturate(&mut rig);
    let at = anchor(&rig);
    rig.send(Event::Magnify(Magnify::new(7.0, at)));
    rig.pump();
    assert!(modal_keys(&rig).is_subset(&overview));
    free_slot(&mut rig);
    assert_eq!(rig.images.stats().pending, 1026, "retry the visible detail");
    release_workers(&mut rig, held);
    assert!(modal_keys(&rig).difference(&overview).next().is_some());
    assert_rests(&mut rig, "resumed modal detail");
}

#[test]
fn fitting_cancels_deferred_detail_before_a_slot_opens() {
    let mut rig = fixture(None);
    let held = saturate(&mut rig);
    let at = anchor(&rig);
    rig.send(Event::Magnify(Magnify::new(7.0, at)));
    rig.pump();
    fit(&mut rig);
    rig.pump();
    let frames = rig.frames();
    free_slot(&mut rig);
    assert_eq!(rig.images.stats().pending, 1025);
    assert_eq!(rig.frames(), frames, "a retired pose cannot force a retry");
    release_workers(&mut rig, held);
    assert_rests(&mut rig, "retired modal detail");
}

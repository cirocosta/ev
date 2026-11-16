//! Showing a timeline registers its demand before another input frame.

use crate::common::timeline::TimelineRig;
use crate::timeline_view::fixture;

#[test]
fn opening_a_timeline_registers_its_slot_without_an_input_frame() {
    let mut rig = TimelineRig::new(&fixture("timed"));
    rig.desk().open_timeline_view();
    let serial = rig.desk().views().shown.expect("timeline");
    assert!(
        rig.desk()
            .views()
            .timeline(serial)
            .expect("timeline")
            .is_watched(),
        "show_view must synchronize the newly shown watch"
    );
    rig.laid_out();
}

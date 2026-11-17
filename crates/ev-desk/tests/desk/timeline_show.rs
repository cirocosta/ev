//! Showing a timeline wakes the frame that registers its visible demand.

use crate::common::timeline::TimelineRig;
use crate::timeline_view::fixture;

#[test]
fn opening_a_timeline_wakes_its_visible_demand() {
    let mut rig = TimelineRig::new(&fixture("timed"));
    rig.desk().open_timeline_view();
    let serial = rig.desk().views().shown.expect("timeline");
    rig.pump();
    assert!(
        rig.desk()
            .views()
            .timeline(serial)
            .expect("timeline")
            .is_watched(),
        "show_view must wake the frame that synchronizes its watch"
    );
    rig.laid_out();
}

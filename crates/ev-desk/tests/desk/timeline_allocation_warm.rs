//! warmup for the allocator-owning target, outside its measured frames.

use super::common::{Rig, timeline::complete};

pub fn ready(rig: &mut Rig) {
    let labels = rig
        .desk()
        .shown_timeline_mut()
        .expect("timeline")
        .labels_probe();
    loop {
        let posts = labels.work().posts;
        rig.pump();
        if rig.desk().timeline_drawn() {
            return;
        }
        // only the latest set is prepared: visiting another position can
        // cancel this one. finish its paint before warming the next set.
        complete("warm position glyph result", labels.posted_after(posts));
    }
}

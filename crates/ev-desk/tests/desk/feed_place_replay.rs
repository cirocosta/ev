//! A session that opens while its history still arrives ends at the
//! reader's latest message, whatever the frames saw of the replay on the
//! way (`docs/ev-view/feed.md`, "Reading position and live output").

use crate::common;

use common::{Rig, calm};
use ev_live::Params;

#[test]
fn a_replay_in_many_snapshots_ends_at_the_latest_message() {
    let mut rig = Rig::new_paused(
        Params {
            replay_events: 30_000,
            ..calm()
        },
        1,
    );
    rig.ready();
    // placing follows the replay to its end: the view shows the newest
    // message of the reader, not the end of the rows a frame once saw
    rig.settle("the latest message is in view", |desk| {
        let Some(feed) = desk.feed() else {
            return false;
        };
        let Some(latest) = feed.snapshot().latest_user_row else {
            return false;
        };
        let Some(index) = feed.snapshot().rows.iter().position(|r| r.id == latest) else {
            return false;
        };
        feed.view()
            .layout()
            .is_some_and(|l| !l.needs_frame && l.rows_in_view.contains(&index))
    });
}

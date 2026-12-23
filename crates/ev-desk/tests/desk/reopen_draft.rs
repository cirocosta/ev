//! A tab closed and reopened in the same run has the draft the reader left
//! in it, not the one the records held when the window started.

use crate::common;

use common::{Rig, calm, key_of};

#[test]
fn reopening_a_tab_restores_the_latest_draft_each_time() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = key_of(&rig, 0);
    rig.desk().open_session(&key);
    rig.nudge();
    rig.type_text("draft one");
    assert_eq!(rig.composer_text(), "draft one");
    rig.desk().close_tab(0);
    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(rig.composer_text(), "draft one", "the first reopen");
    rig.type_text(" and two");
    rig.desk().close_tab(0);
    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(
        rig.composer_text(),
        "draft one and two",
        "the second reopen has the newer text"
    );
}

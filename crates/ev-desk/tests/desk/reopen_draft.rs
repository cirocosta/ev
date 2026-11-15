//! A tab closed and reopened in the same run has the draft the reader left
//! in it, not the one the records held when the window started.

use crate::common;

use common::{Rig, calm, key_of};

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("a conversation is shown")
        .composer
        .field
        .text()
        .to_owned()
}

#[test]
fn reopening_a_tab_restores_the_latest_draft_each_time() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = key_of(&rig, 0);
    rig.desk().open_session(&key);
    rig.nudge();
    rig.type_text("draft one");
    assert_eq!(composer_text(&mut rig), "draft one");
    rig.desk().close_tab(0);
    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(composer_text(&mut rig), "draft one", "the first reopen");
    rig.type_text(" and two");
    rig.desk().close_tab(0);
    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(
        composer_text(&mut rig),
        "draft one and two",
        "the second reopen has the newer text"
    );
}

//! The sidebar's "New session" opens the start page, as Cmd-N does; pressed
//! while the page shows, it keeps the page.

use crate::common;

use common::{Rig, calm};

#[test]
fn new_session_opens_the_start_page_and_a_second_press_keeps_it() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    let key = rig.desk().sidebar().key_at(0).expect("a session");
    rig.desk().open_session(&key);
    rig.ready();
    assert_eq!(rig.desk().start_page(), None, "a session shows");
    rig.click_label("New session");
    assert_eq!(rig.desk().start_page(), Some("home"));
    rig.click_label("New session");
    assert_eq!(
        rig.desk().start_page(),
        Some("home"),
        "a second press keeps it"
    );
}

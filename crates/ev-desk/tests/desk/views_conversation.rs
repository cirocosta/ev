//! What the conversation keeps while a view lies over it.

use crate::common;

use common::{Rig, journal_titled};
use ev_host::code;

#[test]
fn a_conversation_behind_a_file_is_not_shown_and_keeps_its_draft() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    assert!(rig.desk().conversation_shown());
    rig.cmd('l', code::L);
    rig.type_text("half a thought");

    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    assert!(!rig.desk().conversation_shown(), "the file covers it");
    // the keys of the conversation do nothing while it is behind a view
    rig.cmd('l', code::L);

    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().conversation_shown());
    let draft = rig.desk().feed().expect("a feed").composer.field.text();
    assert_eq!(draft, "half a thought");
}

//! Where the screen and the keyboard go when a view lies over a
//! conversation: the conversation's own keys bring it back, and closing
//! the shown view gives the screen to its owner.

use crate::common;

use common::{Rig, journal_titled};
use ev_host::code;

fn rig() -> (Rig, common::Bus) {
    Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]))
}

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("a feed")
        .composer
        .field
        .text()
        .to_owned()
}

#[test]
fn cmd_l_over_a_file_shows_the_conversation_and_types_into_its_box() {
    let (mut rig, bus) = rig();
    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    assert!(!rig.desk().conversation_shown());
    rig.cmd('l', code::L);
    assert!(rig.desk().conversation_shown(), "Cmd-L shows it first");
    rig.type_text("typed");
    assert_eq!(composer_text(&mut rig), "typed");
}

#[test]
fn cmd_f_over_details_shows_the_conversation_and_opens_the_search() {
    let (mut rig, _bus) = rig();
    rig.desk().show_details();
    rig.nudge();
    assert!(!rig.desk().conversation_shown());
    rig.cmd('f', code::F);
    assert!(rig.desk().conversation_shown(), "Cmd-F shows it first");
    rig.settle("the search bar shows", |desk| {
        desk.feed().is_some_and(|f| f.searching())
    });
}

#[test]
fn closing_the_shown_view_shows_its_owner_and_the_box_has_the_keyboard() {
    let (mut rig, _bus) = rig();
    rig.desk().show_files(&[]);
    rig.nudge();
    let serial = rig.desk().views().shown.expect("Files is shown");
    rig.desk().close_view(serial);
    rig.nudge();
    assert!(rig.desk().conversation_shown());
    rig.type_text("go on");
    assert_eq!(composer_text(&mut rig), "go on");
}

//! A file shared by two sessions of one workspace is placed after, and
//! shown under, the conversation that opened it last (#887).

use crate::common;

use common::{Rig, journal_titled};
use ev_live::SessionKey;

#[test]
fn a_file_opened_again_from_another_session_is_shown_under_that_session() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    let first = rig.desk().active_key().cloned().expect("a session");
    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    // a second session of the same workspace
    let second = SessionKey::new(&first.machine, "second");
    rig.desk().open_session(&second);
    rig.settle("the second session has its folder", |desk| {
        desk.tabs()
            .iter()
            .any(|tab| tab.key == second && &*tab.data.snapshot().facts.cwd == "/w")
    });
    rig.desk().open_file("notes.txt", 0);
    rig.pump();
    assert_eq!(rig.desk().file_tabs().len(), 1, "one tab for one file");
    let serial = rig.desk().file_tabs().shown.expect("the file is shown");
    let owner = rig.desk().views().get(serial).map(|v| v.owner.clone());
    assert_eq!(owner.as_ref(), Some(&second), "placed after the second");
    assert_eq!(
        rig.desk().active_key(),
        Some(&second),
        "the conversation that shows is the one the tab sits under"
    );
    rig.settle("the new route reads the still-loading file", |_| {
        bus.file_calls().len() == 2
    });
    assert_eq!(bus.files.lock().unwrap()[1].session, second);
    bus.answer_read(1, Ok(("current\n", "v2")));
    rig.settle("the current load arrived", |desk| {
        desk.documents_consumed() == 1
    });
    bus.answer_read(0, Ok(("stale\n", "v1")));
    rig.settle("the old load arrived", |desk| {
        desk.documents_consumed() == 2
    });
    let tab = rig.desk().file_tabs().shown_tab().unwrap();
    assert_eq!(tab.host.editor().text(), "current\n");
    assert_eq!(tab.host.editor().files.version.as_deref(), Some("v2"));
}

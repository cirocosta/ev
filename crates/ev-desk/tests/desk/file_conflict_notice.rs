//! The notice of a save the server refused for a stale version: one
//! statement in the old viewer's words, and the two actions as buttons.

use crate::common;

use common::{Rig, journal_titled};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};
use ev_live::SaveError;

fn press(rig: &mut Rig, c: char) {
    let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(Event::Key(event));
    rig.pump();
}

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

#[test]
fn a_conflict_says_it_once_and_offers_reload_and_copy() {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("abc\n", "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    press(&mut rig, 'i');
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    for c in ":w".chars() {
        press(&mut rig, c);
    }
    rig.enter(false);
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    let before = rig.desk().documents_consumed();
    bus.answer_save(
        1,
        Err(SaveError::Conflict {
            server: Some(std::sync::Arc::new(ev_live::FileContent {
                path: "notes.txt".into(),
                content: "agent\n".into(),
                version: "v9".into(),
                git_head: None,
            })),
        }),
    );
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert!(says(
        &rig,
        "The save conflicted with another change or operation."
    ));
    assert!(says(
        &rig,
        "copy the draft before reloading and reconciling"
    ));
    assert!(
        !says(&rig, "the document changed since it was loaded"),
        "the statement is not made twice"
    );
    assert!(says(&rig, "Reload from disk"));
    assert!(says(&rig, "Copy draft"));
}

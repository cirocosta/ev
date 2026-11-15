//! What a save whose outcome is not known tells the reader: a lost
//! connection and the server's own "replaced but not confirmed" are not
//! the same thing.

use crate::common;

use common::{Bus, Rig, journal_titled};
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

/// A save of `X` before `abc` that the server answers with `error`.
fn failed_with(error: SaveError) -> (Rig, Bus) {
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
    bus.answer_save(1, Err(error));
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    (rig, bus)
}

#[test]
fn a_cut_connection_says_the_outcome_is_unknown_not_that_the_file_was_replaced() {
    let (rig, _bus) = failed_with(SaveError::Uncertain(
        "connection reset; the save may have completed".into(),
    ));
    assert!(says(&rig, "The save outcome is unknown"));
    assert!(!says(&rig, "was replaced"));
}

#[test]
fn the_servers_own_unconfirmed_save_says_the_file_was_replaced() {
    let (rig, _bus) = failed_with(SaveError::Unconfirmed("could not confirm the write".into()));
    assert!(says(&rig, "The file was replaced, but confirmation failed"));
}

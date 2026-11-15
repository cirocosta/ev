//! What a file tab keeps when an answer and the reader's keys meet in
//! one frame.

mod common;

use common::{Bus, Rig, journal_titled};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

fn key_event(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string()))
}

fn press(rig: &mut Rig, c: char) {
    rig.send(key_event(c));
    rig.pump();
}

fn command(rig: &mut Rig, text: &str) {
    press(rig, ':');
    for c in text.chars() {
        press(rig, c);
    }
    rig.enter(false);
}

/// `notes.txt` open on `text` at version `v1`, in NORMAL mode.
fn opened(text: &str) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let geometry = rig.script.handler().geometry();
    let at = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == "notes.txt" && n.rect().x >= 900.0)
        .map(|n| n.rect())
        .expect("the file in the tree");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok((text, "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    (rig, bus)
}

fn text(rig: &mut Rig) -> Option<String> {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .map(|tab| tab.host.editor().text())
}

/// Waits until mail waits for the next frame, without drawing one.
fn until_mail(rig: &mut Rig) {
    let started = std::time::Instant::now();
    while !rig.desk().mail_waiting() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the answer never reached the inbox"
        );
        std::thread::yield_now();
    }
}

#[test]
fn text_typed_in_the_frame_a_save_and_close_is_answered_is_not_lost() {
    let (mut rig, bus) = opened("abc\n");
    command(&mut rig, "wq");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    // the reader's keys are queued; the answer lands in the same frame
    rig.send(key_event('i'));
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("X".into()),
        ev_host::Time::default(),
    ));
    bus.answer_save(1, Ok("v2"));
    until_mail(&mut rig);
    rig.pump();
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().file_tabs().len(), 1, "the tab stayed");
    assert_eq!(text(&mut rig).as_deref(), Some("Xabc\n"));
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
}

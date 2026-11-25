//! Review findings on the views: closing a file from another
//! conversation shows it first, a hidden file still takes the answer of
//! its save, and a file opened from two conversations outlives the
//! first.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_desk::views::{Entry, strip};
use ev_host::Event;
use ev_live::SessionKey;

fn answered(rig: &mut Rig, answer: impl FnOnce()) {
    let before = rig.desk().documents_consumed();
    answer();
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

/// A bus rig with a second conversation `b` open and the first, `a`,
/// active.
fn two() -> (Rig, Bus, SessionKey, SessionKey) {
    let journal = journal_titled("A named session", &[("hi", "hello")]);
    let (mut rig, bus) = Rig::with_children(&journal, "", &[("other", &journal)]);
    let a = rig.desk().active_key().expect("a").clone();
    let b = SessionKey::new(&a.machine, "other");
    rig.desk().open_session(&b);
    rig.settle("both native workspaces are known", |desk| {
        [&a, &b].into_iter().all(|key| {
            desk.tabs().iter().any(|tab| {
                let facts = &tab.data.facts().facts;
                &tab.key == key && facts.native_file_root && &*facts.cwd == "/w"
            })
        })
    });
    rig.desk().open_session(&a);
    (rig, bus, a, b)
}

fn open_notes(rig: &mut Rig, bus: &Bus, session: &SessionKey) -> u64 {
    let asked = bus.file_calls().len();
    rig.desk().open_session(session);
    rig.desk().open_file("/work/notes.txt", 0);
    if asked == 0 {
        rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
        answered(rig, || bus.answer_read(0, Ok(("abc\n", "v1"))));
    }
    rig.desk()
        .file_tabs()
        .iter()
        .next()
        .expect("the file")
        .serial
}

fn type_in(rig: &mut Rig, text: &str) {
    rig.type_text("i");
    rig.type_text(text);
    rig.key(
        ev_host::Key::Escape,
        ev_host::Modifiers::NONE,
        ev_host::code::ESCAPE,
    );
}

#[test]
fn closing_a_dirty_file_of_another_conversation_shows_it_first() {
    let (mut rig, bus, a, b) = two();
    let file = open_notes(&mut rig, &bus, &a);
    type_in(&mut rig, "x");
    assert!(rig.desk().file_tabs().shown_tab().expect("file").dirty());
    rig.desk().open_session(&b);
    rig.pump();
    assert_eq!(rig.desk().active_key(), Some(&b));
    rig.desk().close_file(file);
    rig.pump();
    assert_eq!(rig.desk().active_key(), Some(&a), "its conversation shows");
    assert_eq!(rig.desk().file_tabs().shown, Some(file), "and the file");
    assert_eq!(rig.desk().file_tabs().len(), 1, "the question is its own");
}

#[test]
fn a_hidden_file_still_takes_the_answer_of_its_save() {
    let (mut rig, bus, a, _b) = two();
    open_notes(&mut rig, &bus, &a);
    type_in(&mut rig, "x");
    for c in ":w".chars() {
        let event = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char(c))
            .with_text(&c.to_string());
        rig.send(Event::Key(event));
        rig.pump();
    }
    rig.enter(false);
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().file_tabs().shown.is_none(), "the file is hidden");
    answered(&mut rig, || bus.answer_save(1, Ok("v2")));
    let tab = rig.desk().file_tabs().iter().next().expect("the file");
    assert!(!tab.dirty(), "the answer reached the hidden tab");
}

#[test]
fn a_file_opened_from_two_conversations_outlives_the_first() {
    let (mut rig, bus, a, b) = two();
    open_notes(&mut rig, &bus, &a);
    type_in(&mut rig, "unsaved");
    // opened again from the other conversation: still one tab
    rig.desk().open_session(&b);
    rig.desk().open_file("/work/notes.txt", 0);
    rig.pump();
    assert_eq!(rig.desk().file_tabs().len(), 1);
    // closing the first conversation keeps the document
    let at = rig.desk().tabs().find(&a).expect("a is open");
    rig.desk().close_tab(at);
    rig.pump();
    let tab = rig
        .desk()
        .file_tabs()
        .iter()
        .next()
        .expect("the file stays");
    assert!(tab.host.editor().text().contains("unsaved"));
    // and it is placed after the conversation that still exists
    let desk = rig.desk();
    let order: Vec<Entry> = strip(desk.tabs(), desk.views()).collect();
    assert_eq!(order.len(), 2);
    assert_eq!(order[0], Entry::Tab(0));
    assert!(matches!(order[1], Entry::View(_)));
    assert_eq!(desk.views().iter().next().map(|v| v.owner.clone()), Some(b));
}

//! The window's red close button with unsaved file edits: it is refused
//! like a quit, shows the first dirty file and says why.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_host::{Command, Event, Key, KeyEvent, KeyState, Modifiers, TextEvent, Time, code};

fn press(rig: &mut Rig, c: char) {
    let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(Event::Key(event));
    rig.pump();
}

fn open_file() -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let geometry = rig.script.handler().geometry();
    let at = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == "notes.txt" && n.rect().y >= 40.0)
        .map(|n| n.rect())
        .expect("the file in the tree");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("abc\n", "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    press(&mut rig, 'i');
    (rig, bus)
}

/// `notes.txt` open on `abc` with an unsaved `X`.
fn dirty_file() -> (Rig, Bus) {
    let (mut rig, bus) = open_file();
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    (rig, bus)
}

#[test]
fn native_window_and_tab_close_consume_text_already_queued_for_the_editor() {
    for window in [true, false] {
        let (mut rig, _bus) = open_file();
        rig.send(Event::Text(TextEvent::Commit("X".into()), Time::default()));
        assert!(!rig.desk().file_tabs().shown_tab().unwrap().dirty());
        if window {
            rig.send(Event::CloseRequested);
            assert_eq!(rig.desk().notice(), Some(ev_desk::ops::QUIT_BLOCKED));
        } else {
            let command = ev_desk::keys::Action::CloseTab.menu_id();
            rig.script.command(Command::Menu(command));
            let tab = rig
                .desk()
                .file_tabs()
                .shown_tab()
                .expect("draft still open");
            assert!(tab.host.editor().dialog().is_some());
        }
        assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
        assert!(!rig.script.host().quit_called);
    }
}

#[test]
fn the_close_button_with_unsaved_file_edits_is_refused_and_shows_the_file() {
    let (mut rig, _bus) = dirty_file();
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().file_tabs().shown.is_none());
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(
        !rig.script.host().quit_called,
        "the window stayed open: nothing may be lost"
    );
    assert_eq!(rig.desk().notice(), Some(ev_desk::ops::QUIT_BLOCKED));
    assert!(rig.desk().file_tabs().shown.is_some(), "the file is shown");
    assert_eq!(rig.desk().file_tabs().len(), 1);
}

#[test]
fn the_close_button_closes_once_the_drafts_are_gone() {
    let (mut rig, _bus) = dirty_file();
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(!rig.script.host().quit_called);
    // `:q!` discards the draft and closes the tab
    for c in ":q!".chars() {
        press(&mut rig, c);
    }
    rig.enter(false);
    assert_eq!(rig.desk().file_tabs().len(), 0);
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(rig.script.host().quit_called, "nothing is left to lose");
}

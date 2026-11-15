//! The draft editor when something goes wrong or the reader leaves: a
//! composer that changed under a save, another tab, and the quit and the
//! close button over unsaved text. The draft is never lost.

mod common;

use common::{Bus, Rig, calm, digit};
use ev_desk::document::Phase;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn session() -> (Rig, Bus) {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let journal = text.lines().take(10).collect::<Vec<_>>().join("\n");
    Rig::with_bus(&journal)
}

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .text()
        .to_owned()
}

fn draft_text(rig: &mut Rig) -> Option<String> {
    let draft = rig.desk().feed()?.composer.draft.as_ref()?;
    Some(draft.host.editor().text())
}

fn open(rig: &mut Rig) -> bool {
    rig.desk()
        .feed()
        .is_some_and(|f| f.composer.draft.is_some())
}

fn ready(rig: &mut Rig) {
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == Phase::Ready)
    });
    rig.pump();
}

/// The composer holds `text`; the draft editor is open on it.
fn opened_in(rig: &mut Rig, text: &str) {
    rig.cmd('l', code::L);
    rig.type_text(text);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    ready(rig);
}

fn press(rig: &mut Rig, c: char) {
    let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(Event::Key(event));
    rig.pump();
}

fn command(rig: &mut Rig, text: &str) {
    press(rig, ':');
    for c in text.chars() {
        press(rig, c);
    }
    rig.enter(false);
}

fn type_in(rig: &mut Rig, typed: &str) {
    press(rig, 'i');
    rig.type_text(typed);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

fn consumed(rig: &mut Rig, before: u64) {
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

/// `Xabc` in the editor over a composer that moved on to `abc!`.
fn conflicting() -> (Rig, Bus) {
    let (mut rig, bus) = session();
    opened_in(&mut rig, "abc");
    type_in(&mut rig, "X");
    rig.cmd('l', code::L);
    rig.type_text("!");
    // Ctrl-G in the box brings the keyboard back to the open editor
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    assert!(rig.desk().keyboard_in_draft());
    (rig, bus)
}

#[test]
fn a_composer_that_changed_keeps_both_texts_and_offers_to_copy() {
    let (mut rig, bus) = conflicting();
    let before = rig.desk().documents_consumed();
    command(&mut rig, "w");
    consumed(&mut rig, before);
    assert_eq!(composer_text(&mut rig), "abc!", "the newer draft stays");
    assert_eq!(
        draft_text(&mut rig).as_deref(),
        Some("Xabc"),
        "the edits stay"
    );
    assert!(open(&mut rig));
    assert!(
        rig.center_of("Copy draft").is_some(),
        "the old viewer's choice"
    );
    assert!(
        rig.center_of("Reload from disk").is_none(),
        "no file to reload"
    );
    let notice = rig
        .desk()
        .feed()
        .unwrap()
        .composer
        .draft
        .as_ref()
        .unwrap()
        .host
        .editor()
        .files
        .notice
        .clone();
    assert_eq!(notice, ev_desk::draft_doc::CONFLICT);
    rig.click_label("Copy draft");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("Xabc"));
    assert_eq!(bus.sent(), []);
}

#[test]
fn a_conflicting_save_and_close_does_not_close() {
    let (mut rig, _bus) = conflicting();
    let before = rig.desk().documents_consumed();
    command(&mut rig, "wq");
    consumed(&mut rig, before);
    assert!(open(&mut rig), "the draft is kept");
    assert_eq!(composer_text(&mut rig), "abc!");
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xabc"));
    // the close control still asks, and :q! is the explicit discard
    command(&mut rig, "q");
    assert!(open(&mut rig));
    command(&mut rig, "q!");
    assert!(!open(&mut rig));
    assert_eq!(
        composer_text(&mut rig),
        "abc!",
        "the composer kept its draft"
    );
}

#[test]
fn a_save_after_a_conflict_cannot_overwrite_the_newer_draft_either() {
    let (mut rig, _bus) = conflicting();
    for _ in 0..2 {
        let before = rig.desk().documents_consumed();
        command(&mut rig, "w");
        consumed(&mut rig, before);
    }
    assert_eq!(composer_text(&mut rig), "abc!");
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xabc"));
}

#[test]
fn another_tab_and_back_keeps_the_buffer_the_cursor_the_mode_and_the_undo() {
    let mut rig = Rig::new(calm(), 2);
    rig.ready();
    let (c1, k1) = digit(1);
    let (c2, k2) = digit(2);
    rig.cmd(c1, k1);
    opened_in(&mut rig, "abc def");
    press(&mut rig, 'w');
    type_in(&mut rig, "X");
    let before = rig.desk().feed().unwrap().composer.draft.as_ref().map(|d| {
        let editor = d.host.editor();
        (editor.text(), editor.document().line(), editor.mode())
    });
    assert_eq!(before.as_ref().unwrap().0, "abc Xdef");
    rig.cmd(c2, k2);
    assert!(!open(&mut rig), "the other session has no editor");
    assert!(!rig.desk().keyboard_in_draft());
    rig.cmd(c1, k1);
    let after = rig.desk().feed().unwrap().composer.draft.as_ref().map(|d| {
        let editor = d.host.editor();
        (editor.text(), editor.document().line(), editor.mode())
    });
    assert_eq!(after, before, "the buffer, the line and the mode are kept");
    // the undo history is kept: one `u` takes the typing back (the
    // keyboard goes to the editor again through Ctrl-G in the box)
    rig.cmd('l', code::L);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    assert!(rig.desk().keyboard_in_draft());
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('u')).with_text("u"),
    ));
    rig.pump();
    assert_eq!(draft_text(&mut rig).as_deref(), Some("abc def"));
}

#[test]
fn quit_and_the_close_button_are_refused_over_an_unsaved_draft_editor() {
    let (mut rig, _bus) = session();
    opened_in(&mut rig, "abc");
    type_in(&mut rig, "X");
    rig.cmd('l', code::L);
    rig.cmd('q', code::Q);
    assert!(!rig.script.host().quit_called, "the window stayed");
    assert_eq!(rig.desk().notice(), Some(ev_desk::ops::QUIT_BLOCKED));
    rig.pump();
    assert!(rig.desk().keyboard_in_draft(), "the editor is shown");
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(!rig.script.host().quit_called);
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xabc"));
    // saved back, the draft no longer blocks
    let before = rig.desk().documents_consumed();
    command(&mut rig, "w");
    consumed(&mut rig, before);
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(
        rig.script.host().quit_called,
        "a saved draft editor does not keep the window open"
    );
}

#[test]
fn marked_text_in_the_editor_also_refuses_the_quit() {
    let (mut rig, _bus) = session();
    opened_in(&mut rig, "abc");
    press(&mut rig, 'i');
    rig.send(Event::Text(
        ev_host::TextEvent::Compose {
            text: "\u{304b}".into(),
            selection: (3, 3),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(!rig.script.host().quit_called);
}

#[test]
fn a_session_tab_with_unsaved_draft_text_is_not_closed_from_the_strip() {
    let (mut rig, _bus) = session();
    opened_in(&mut rig, "abc");
    type_in(&mut rig, "X");
    let tabs = rig.desk().tabs().len();
    rig.desk().close_tab(0);
    rig.pump();
    assert_eq!(rig.desk().tabs().len(), tabs);
    assert_eq!(
        rig.desk().notice(),
        Some(ev_desk::draft_editor::CLOSE_BLOCKED)
    );
    assert_eq!(draft_text(&mut rig).as_deref(), Some("Xabc"));
    // clean, it goes with the tab
    command(&mut rig, "q!");
    rig.desk().close_tab(0);
    assert_eq!(rig.desk().tabs().len(), tabs - 1);
}

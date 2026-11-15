//! "Take control to save" on a file tab: the button claims control of
//! the file's session, follows the claim through its outcome and saves
//! again when it held.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};
use ev_live::{Command, SaveError};

fn node_from(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map(|n| n.rect())
}

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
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

fn consumed(rig: &mut Rig, answer: impl FnOnce()) {
    let before = rig.desk().documents_consumed();
    answer();
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

fn dirty(rig: &mut Rig) -> bool {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .is_some_and(ev_desk::file_tabs::FileTab::dirty)
}

/// `notes.txt` edited to `Xabc` whose first save the server refused
/// because another client controls the session.
fn refused_for_control() -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let at = (0..rig.script.handler().geometry().len())
        .filter_map(|i| rig.script.handler().geometry().node(i))
        .find(|n| n.label() == "notes.txt" && n.rect().x >= 900.0)
        .map(|n| n.rect())
        .expect("the file in the tree");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    consumed(&mut rig, || bus.answer_read(0, Ok(("abc\n", "v1"))));
    press(&mut rig, 'i');
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    consumed(&mut rig, || {
        bus.answer_save(1, Err(SaveError::NotController));
    });
    assert!(says(&rig, "Take control before saving again"));
    (rig, bus)
}

fn click(rig: &mut Rig, label: &str) {
    let at = node_from(rig, label).unwrap_or_else(|| panic!("a {label} button"));
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
}

#[test]
fn take_control_claims_and_saves_the_same_text_against_the_same_version() {
    let (mut rig, bus) = refused_for_control();
    let before = rig.desk().documents_consumed();
    click(&mut rig, "Take control to save");
    rig.settle("the claim reached the source", |_| {
        bus.sent().contains(&Command::Claim)
    });
    rig.settle("the save is sent again", |_| bus.file_calls().len() == 3);
    assert!(rig.desk().documents_consumed() > before);
    assert_eq!(
        bus.file_calls()[2],
        (
            "notes.txt".to_owned(),
            Some(("Xabc\n".to_owned(), "v1".to_owned()))
        )
    );
    consumed(&mut rig, || bus.answer_save(2, Ok("v2")));
    assert!(!dirty(&mut rig), "the retried save landed");
}

#[test]
fn a_claim_that_failed_keeps_the_draft_says_why_and_sends_no_save() {
    let (mut rig, bus) = refused_for_control();
    bus.refuse("the server is shutting down");
    let before = rig.desk().documents_consumed();
    click(&mut rig, "Take control to save");
    rig.settle("the failure is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert!(says(&rig, "the server is shutting down"));
    assert!(dirty(&mut rig), "the draft is kept");
    assert_eq!(bus.file_calls().len(), 2, "no save without control");
    assert!(
        node_from(&rig, "Take control to save").is_some(),
        "the button stays for another try"
    );
}

#[test]
fn a_claim_that_holds_while_the_tab_is_hidden_still_sends_the_save() {
    let (mut rig, bus) = refused_for_control();
    bus.hold(true);
    click(&mut rig, "Take control to save");
    bus.await_entered(1);
    // away to the session while the claim is out
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().file_tabs().shown.is_none());
    let before = rig.desk().documents_consumed();
    bus.hold(false);
    rig.settle("the claim's answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.settle("the save is sent without showing the tab", |_| {
        bus.file_calls().len() == 3
    });
    assert!(rig.desk().file_tabs().shown.is_none(), "still hidden");
    assert_eq!(
        bus.file_calls()[2]
            .1
            .as_ref()
            .map(|(text, v)| (text.as_str(), v.as_str())),
        Some(("Xabc\n", "v1"))
    );
}

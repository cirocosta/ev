//! "Take control to save" on a file tab: the button claims control of
//! the file's session, follows the claim through its outcome and saves
//! again when it held.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};
use ev_live::{Command, SaveError, SessionKey};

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

/// `notes.txt` edited to `Xabc`, based on v1.
fn edited_file() -> (Rig, Bus) {
    let journal = journal_titled("A named session", &[("hi", "hello")]);
    let other = journal.replace("\"cwd\":\"/w\"", "\"cwd\":\"/other\"");
    let (mut rig, bus) = Rig::with_children(&journal, "", &[("other", &other)]);
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let at = (0..rig.script.handler().geometry().len())
        .filter_map(|i| rig.script.handler().geometry().node(i))
        .find(|n| n.label() == "notes.txt" && n.rect().y >= 40.0)
        .map(|n| n.rect())
        .expect("the file in the tree");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    consumed(&mut rig, || bus.answer_read(0, Ok(("abc\n", "v1"))));
    press(&mut rig, 'i');
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    (rig, bus)
}

fn refused_for_control() -> (Rig, Bus) {
    let (mut rig, bus) = edited_file();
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

fn reopen(rig: &mut Rig, session: &SessionKey, cwd: &str) {
    rig.desk().open_session(session);
    rig.settle("the session has its workspace", |desk| {
        desk.tabs()
            .iter()
            .any(|tab| tab.key == *session && &*tab.data.snapshot().facts.cwd == cwd)
    });
    rig.desk().open_file("notes.txt", 0);
    rig.pump();
}

#[test]
fn save_after_reopen_uses_the_live_session_and_the_original_draft() {
    let (mut rig, bus) = edited_file();
    let a = rig.desk().active_key().unwrap().clone();
    let b = SessionKey::new(&a.machine, "second");
    let serial = rig.desk().file_tabs().shown;
    reopen(&mut rig, &b, "/w");
    assert_eq!(rig.desk().file_tabs().shown, serial);
    *bus.retired_file_session.lock().unwrap() = Some(a);
    command(&mut rig, "w");
    rig.settle("the explicit save arrives", |_| bus.file_calls().len() == 2);
    assert_eq!(bus.files.lock().unwrap()[1].session, b);
    assert_eq!(
        bus.file_calls()[1],
        ("notes.txt".into(), Some(("Xabc\n".into(), "v1".into())))
    );
    consumed(&mut rig, || bus.answer_save(1, Ok("v2")));
    assert!(!dirty(&mut rig));
    assert_eq!(bus.file_calls().len(), 2);
}

#[test]
fn a_held_claim_cannot_retry_a_save_after_reopen() {
    let (mut rig, bus) = refused_for_control();
    bus.hold(true);
    click(&mut rig, "Take control to save");
    bus.await_entered(1);
    let a = rig.desk().active_key().unwrap().clone();
    let b = SessionKey::new(&a.machine, "second");
    reopen(&mut rig, &b, "/w");
    let before = rig.desk().documents_consumed();
    bus.hold(false);
    rig.settle("A's held claim reached the server reply", |desk| {
        bus.sent().contains(&Command::Claim) && desk.hub().requests().load().pending(&a) == 0
    });
    rig.settle("Desk observed the retired claim", |desk| {
        desk.documents_consumed() > before
    });
    let tab = rig.desk().file_tabs().shown_tab().unwrap();
    assert_eq!(tab.host.editor().text(), "Xabc\n");
    assert_eq!(tab.host.editor().files.version.as_deref(), Some("v1"));
    assert!(tab.dirty());
    assert_eq!(
        tab.host.editor().files.operation,
        ev_edit::session::Operation::Idle
    );
    // A retry is queued synchronously when Desk consumes a successful claim.
    assert!(
        !tab.host.saving(),
        "the stale claim must not trigger a save"
    );
    assert_eq!(bus.file_calls().len(), 2);
}

#[test]
fn equal_file_paths_on_different_machines_stay_separate() {
    let (mut rig, bus) = edited_file();
    let a = rig.desk().active_key().unwrap().clone();
    let b = SessionKey::new("beta", &a.id);
    reopen(&mut rig, &b, "/w");
    rig.settle("the other machine's file is read", |_| {
        bus.file_calls().len() == 2
    });
    assert_eq!(rig.desk().file_tabs().len(), 2);
    assert_eq!(bus.files.lock().unwrap()[1].session, b);
}

#[test]
fn equal_relative_paths_in_different_workspaces_stay_separate() {
    let (mut rig, bus) = edited_file();
    let b = SessionKey::new(&rig.desk().active_key().unwrap().machine, "other");
    reopen(&mut rig, &b, "/other");
    rig.settle("the other workspace's file is read", |_| {
        bus.file_calls().len() == 2
    });
    assert_eq!(rig.desk().file_tabs().len(), 2);
    assert_eq!(bus.files.lock().unwrap()[1].session, b);
}

// Reserve a newer clipboard action in the same frame without writing anything.
struct SupersedeCopy;

impl ev_desk::meter::Script for SupersedeCopy {
    fn frame(
        &mut self,
        _: &mut ev_desk::app::Desk,
        ui: &mut ev_ui::Ui,
        _: Option<&ev_desk::meter::FrameSample>,
    ) {
        let order = ui.events().find_map(|event| match &event.event {
            Event::Key(key) if key.key == Key::Escape => Some(event.order),
            _ => None,
        });
        if let Some(order) = order {
            assert!(ui.clipboard_request_at(order).is_some());
        }
    }
}

#[test]
fn reopening_does_not_resend_an_outstanding_save() {
    let (mut rig, bus) = edited_file();
    let a = rig.desk().active_key().unwrap().clone();
    let b = SessionKey::new(&a.machine, "second");
    command(&mut rig, "w");
    rig.settle("A's save is outstanding", |_| bus.file_calls().len() == 2);
    *bus.retired_file_session.lock().unwrap() = Some(a.clone());
    reopen(&mut rig, &b, "/w");
    press(&mut rig, 'i');
    rig.type_text("Y");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    command(&mut rig, "w");
    let ticket = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .newest_ticket();
    let at = node_from(&rig, "Copy draft").expect("a Copy draft button");
    let point = (at.x + at.w / 2.0, at.y + at.h / 2.0);
    let pointer = |kind| {
        Event::Pointer(Pointer {
            button: Some(Button::Left),
            clicks: 1,
            ..Pointer::new(kind, point)
        })
    };
    rig.desk().set_script(Box::new(SupersedeCopy));
    rig.send(pointer(PointerKind::Down));
    rig.pump();
    rig.send(pointer(PointerKind::Up));
    rig.send(Event::Key(KeyEvent::new(KeyState::Down, Key::Escape)));
    rig.pump();
    assert_eq!(rig.script.host().clipboard_writes(), 0);
    assert!(dirty(&mut rig));
    click(&mut rig, "Copy draft");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("YXabc\n"));
    assert_eq!(
        rig.desk()
            .file_tabs()
            .shown_tab()
            .unwrap()
            .host
            .newest_ticket(),
        ticket
    );
    assert!(says(&rig, "outcome is unknown"));
    assert!(node_from(&rig, "Reload from disk").is_none());
    assert!(!bus.sent().contains(&Command::Claim));
    assert_eq!(bus.file_calls().len(), 2);
    assert_eq!(bus.files.lock().unwrap()[1].session, a);
    assert_eq!(bus.file_calls()[1].1, Some(("Xabc\n".into(), "v1".into())));
    consumed(&mut rig, || bus.answer_save(1, Ok("v2")));
    assert!(dirty(&mut rig));
    assert!(node_from(&rig, "Copy draft").is_none());
    assert_eq!(bus.file_calls().len(), 2);
    let editor = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .unwrap()
        .host
        .editor()
        .node();
    let at = rig
        .script
        .handler()
        .geometry()
        .rect(editor)
        .expect("editor");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    command(&mut rig, "w");
    rig.settle("the new explicit save reaches B", |_| {
        bus.file_calls().len() == 3
    });
    assert_eq!(bus.files.lock().unwrap()[2].session, b);
    assert_eq!(bus.file_calls()[2].1, Some(("YXabc\n".into(), "v2".into())));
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

//! A tab whose draft editor holds unsaved text cannot be closed; once the
//! text is saved back to the box, a reopen in the same run restores it.

use crate::common;

use common::{Rig, calm, key_of};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

fn composer_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("a conversation is shown")
        .composer
        .field
        .text()
        .to_owned()
}

fn editor_open(rig: &mut Rig) -> bool {
    rig.desk()
        .feed()
        .is_some_and(|f| f.composer.draft.is_some())
}

/// A NORMAL mode key, as the editor's own tests press it.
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

#[test]
fn a_tab_with_an_unsaved_draft_stays_and_a_saved_one_comes_back() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let key = key_of(&rig, 0);
    rig.desk().open_session(&key);
    rig.nudge();
    rig.type_text("draft one");
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == ev_desk::document::Phase::Ready)
    });
    rig.pump();
    assert!(editor_open(&mut rig), "Ctrl-G opened the editor");

    // unsaved text in the editor: closing the tab is refused
    press(&mut rig, 'i');
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let tabs = rig.desk().tabs().len();
    rig.desk().close_tab(0);
    assert_eq!(rig.desk().tabs().len(), tabs, "the close was refused");
    assert!(editor_open(&mut rig), "the editor is still there");
    assert_eq!(composer_text(&mut rig), "draft one", "the box is untouched");
    rig.pump();
    assert!(
        rig.desk().keyboard_in_draft(),
        "the refusal shows the editor with the keyboard in it"
    );

    // saved back to the box, the tab closes and a reopen has that text
    let before = rig.desk().documents_consumed();
    command(&mut rig, "wq");
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert!(!editor_open(&mut rig), ":wq closed the editor");
    assert_eq!(composer_text(&mut rig), "Xdraft one");
    rig.desk().close_tab(0);
    assert_eq!(rig.desk().tabs().len(), tabs - 1, "the tab closed");
    rig.desk().open_session(&key);
    rig.nudge();
    assert_eq!(
        composer_text(&mut rig),
        "Xdraft one",
        "the reopen has the saved draft"
    );
    assert!(!editor_open(&mut rig), "the editor does not come back");
}

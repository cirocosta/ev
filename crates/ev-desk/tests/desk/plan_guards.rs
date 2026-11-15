//! `/plan`'s guards and usage through the window
//! (`docs/ev-view/planning.md`, "Draft and review"): a file save that
//! is out holds the switch back, and a word that is no mode is answered
//! with the usage instead of "No command matches".

use crate::common;

use common::Rig;
use ev_desk::chrome::composer::Composer;
use ev_host::{Key, Modifiers, code};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

fn head(n: usize) -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

fn composer(rig: &mut Rig) -> &mut Composer {
    &mut rig.desk().feed().expect("feed").composer
}

fn press(rig: &mut Rig, c: char) {
    let event =
        ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(ev_host::Event::Key(event));
    rig.pump();
}

#[test]
fn a_save_that_is_out_holds_back_the_mode_switch_and_the_text_stays() {
    let (mut rig, bus) = Rig::with_bus(&head(10));
    // a save of `X` before `abc` that the server has not answered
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
    // the file tab covers the session: back to the session tab, where
    // the save stays out
    rig.click(300.0, 18.0);
    rig.pump();
    assert!(rig.desk().file_tabs().any_saving(), "the save is still out");
    rig.cmd('l', code::L);
    for text in ["/plan on", "/plan off"] {
        composer(&mut rig).set_box("");
        rig.type_text(text);
        rig.enter(false);
        assert_eq!(
            composer(&mut rig).notice(),
            Some("Wait for pending saves and messages before changing Plan mode"),
            "{text}"
        );
        assert_eq!(composer(&mut rig).field.text(), text);
    }
    // nothing was sent before the marker
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

#[test]
fn a_word_that_is_no_mode_is_answered_with_the_usage_and_sends_nothing() {
    let (mut rig, bus) = Rig::with_bus(&head(10));
    rig.cmd('l', code::L);
    rig.type_text("/plan foo");
    rig.enter(false);
    assert_eq!(
        composer(&mut rig).notice(),
        Some("Use /plan, /plan on, /plan off, or /plan implement")
    );
    assert_eq!(composer(&mut rig).field.text(), "/plan foo");
    common::barrier::nothing_was_sent(&mut rig, &bus);
}

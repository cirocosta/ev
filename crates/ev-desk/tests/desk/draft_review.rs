//! Fixes after review of the draft editor: what the reader typed is not
//! lost to the window's own housekeeping, and the keyboard goes where the
//! reader expects it.

#![allow(dead_code)] // helpers of the tests that follow

use crate::common;

use common::{Bus, Rig, calm, key_of};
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

fn ready(rig: &mut Rig) {
    rig.settle("the draft is loaded", |desk| {
        desk.feed()
            .and_then(|f| f.composer.draft.as_ref())
            .is_some_and(|d| *d.host.phase() == Phase::Ready)
    });
    rig.pump();
}

fn open_with(rig: &mut Rig, text: &str) {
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

#[test]
fn d1_a_tab_with_an_unsaved_draft_editor_is_not_evicted_by_the_twelve_tab_limit() {
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let keys: Vec<_> = (0..14).map(|n| key_of(&rig, n)).collect();
    rig.desk().open_session(&keys[0]);
    rig.pump();
    open_with(&mut rig, "keep me");
    type_in(&mut rig, "X");
    for key in &keys[1..12] {
        rig.desk().open_session(key);
    }
    rig.desk().open_session(&keys[12]);
    rig.pump();
    assert_eq!(rig.desk().tabs().len(), 12, "the limit still holds");
    let at = rig
        .desk()
        .tabs()
        .find(&keys[0])
        .expect("the dirty tab stayed");
    let draft = rig
        .desk()
        .tabs()
        .get(at)
        .unwrap()
        .data
        .composer
        .draft
        .as_ref();
    assert_eq!(
        draft.map(|d| d.host.editor().text()).as_deref(),
        Some("Xkeep me")
    );
}

#[test]
fn d1_a_tab_with_text_in_the_box_is_not_evicted_either_and_the_limit_gives_way_when_all_hold_work()
{
    let mut rig = Rig::new(calm(), 0);
    rig.ready();
    let keys: Vec<_> = (0..14).map(|n| key_of(&rig, n)).collect();
    for key in &keys[..12] {
        rig.desk().open_session(key);
        rig.pump();
        rig.cmd('l', code::L);
        rig.type_text("unsent");
    }
    rig.desk().open_session(&keys[12]);
    rig.pump();
    assert_eq!(
        rig.desk().tabs().len(),
        13,
        "nothing was dropped to make room"
    );
    assert!(rig.desk().tabs().find(&keys[0]).is_some());
    let _ = composer_text(&mut rig);
}

fn fixture_lines(name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).expect("fixture");
    text.lines().map(str::to_owned).collect()
}

#[test]
fn d2_a_question_that_arrives_does_not_take_the_keyboard_from_the_editor() {
    let lines = fixture_lines("question");
    let (mut rig, bus) = Rig::with_bus(&lines[..5].join("\n"));
    open_with(&mut rig, "draft");
    assert!(rig.desk().keyboard_in_draft());
    bus.append(&lines[5]);
    rig.settle("the question shows", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.pump();
    assert!(rig.center_of("React").is_some(), "the form shows");
    assert!(
        rig.desk().keyboard_in_draft(),
        "the editor kept the keyboard"
    );
    press(&mut rig, 'a');
    assert!(
        rig.desk()
            .feed()
            .unwrap()
            .composer
            .form
            .picked(0)
            .is_empty(),
        "a letter typed in the editor picks nothing"
    );
    // `a` appended in the editor: leave INSERT, drop the typing, close
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    command(&mut rig, "q!");
    rig.pump();
    assert!(!rig.desk().keyboard_in_draft());
    assert!(!rig.desk().keyboard_in_composer());
}

#[test]
fn d4_keys_typed_one_frame_after_ctrl_g_go_to_the_editor_and_the_first_save_does_not_conflict() {
    let (mut rig, _bus) = session();
    rig.cmd('l', code::L);
    rig.type_text("abc");
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('g'))
            .with_modifiers(Modifiers::CTRL)
            .with_code(code::G),
    ));
    // exactly one frame: what the reader's next keys meet
    rig.script.frame(rig.window);
    let event = KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i");
    rig.send(Event::Key(event));
    rig.type_text("x");
    rig.pump();
    ready(&mut rig);
    assert_eq!(
        composer_text(&mut rig),
        "abc",
        "the box did not get the typing"
    );
    assert_eq!(draft_text(&mut rig).as_deref(), Some("xabc"));
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let before = rig.desk().documents_consumed();
    command(&mut rig, "w");
    rig.settle("the save is consumed", |d| d.documents_consumed() > before);
    assert_eq!(composer_text(&mut rig), "xabc", "the save did not conflict");
}
#[test]
fn d5_the_editor_is_not_opened_on_a_closed_session_or_over_the_answer_form() {
    use ev_desk::keys::Action;
    let closed = r#"{"seq":11,"time":"2026-10-18T10:07:00Z","type":"close"}"#;
    let text = std::fs::read_to_string(format!("{FIXTURES}/idle.jsonl")).expect("fixture");
    let journal: Vec<_> = text.lines().take(10).collect();
    let (mut rig, _bus) = Rig::with_bus(&format!("{}\n{closed}", journal.join("\n")));
    rig.settle("the session shows as closed", |_| true);
    rig.pump();
    assert!(rig.center_of("This session is closed").is_some());
    rig.desk().run(Action::EditDraft);
    rig.pump();
    assert!(
        draft_text(&mut rig).is_none(),
        "a closed session has no box to write to"
    );
    assert!(rig.desk().notice().is_some());

    let lines = fixture_lines("question");
    let (mut rig, _bus) = Rig::with_bus(&lines[..6].join("\n"));
    rig.settle("the question shows", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.pump();
    rig.desk().run(Action::EditDraft);
    rig.pump();
    assert!(draft_text(&mut rig).is_none(), "the form replaces the box");
}

#[test]
fn d3_text_and_cmd_enter_in_one_frame_save_the_text_just_typed() {
    for commit in [true, false] {
        let (mut rig, bus) = session();
        open_with(&mut rig, "");
        press(&mut rig, 'i');
        let before = rig.desk().documents_consumed();
        if commit {
            // an input method's commit, then the key, before any frame
            rig.send(Event::Text(
                ev_host::TextEvent::Commit("abc".into()),
                ev_host::Time::default(),
            ));
        }
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::Enter)
                .with_modifiers(Modifiers::META)
                .with_code(code::RETURN),
        ));
        rig.settle("the save is consumed", |d| d.documents_consumed() > before);
        rig.pump();
        let want = if commit { "abc" } else { "" };
        assert_eq!(composer_text(&mut rig), want);
        assert!(
            draft_text(&mut rig).is_none(),
            "the editor closed: no newer edits remain"
        );
        drop(bus);
    }
}

#[test]
fn d9_the_keyboard_comes_back_to_the_editor_only_if_it_was_there() {
    let mut rig = Rig::new(calm(), 2);
    rig.ready();
    let (c1, k1) = common::digit(1);
    let (c2, k2) = common::digit(2);
    rig.cmd(c1, k1);
    open_with(&mut rig, "abc");
    rig.cmd(c2, k2);
    rig.cmd(c1, k1);
    assert!(rig.desk().keyboard_in_draft(), "it was in the editor");
    // moved to the box on purpose: it stays there
    rig.cmd('l', code::L);
    assert!(rig.desk().keyboard_in_composer());
    rig.cmd(c2, k2);
    rig.cmd(c1, k1);
    assert!(!rig.desk().keyboard_in_draft());
}

fn chip_names(rig: &mut Rig) -> Vec<(u64, String)> {
    let feed = rig.desk().feed().expect("feed");
    feed.composer
        .attach
        .chips()
        .iter()
        .map(|c| (c.id, c.name.clone()))
        .collect()
}

#[test]
fn saving_back_leaves_the_attachment_chips_alone_and_chips_do_not_conflict() {
    let (mut rig, bus) = session();
    rig.script.host_mut().clipboard_image = Some(common::png(64, 32));
    rig.cmd('l', code::L);
    rig.cmd('v', code::V);
    rig.type_text("abc");
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    ready(&mut rig);
    let chips = chip_names(&mut rig);
    assert_eq!(chips.len(), 1);
    // a second image arrives in the box while the editor is open: only the
    // chips change, not the text draft the save compares
    rig.script.host_mut().clipboard_image = Some(common::png(48, 48));
    rig.cmd('l', code::L);
    rig.cmd('v', code::V);
    let with_two = chip_names(&mut rig);
    assert_eq!(with_two.len(), 2);
    rig.key(Key::char('g'), Modifiers::CTRL, code::G);
    assert!(rig.desk().keyboard_in_draft());
    type_in(&mut rig, "X");
    let before = rig.desk().documents_consumed();
    command(&mut rig, "wq");
    rig.settle("the save is consumed", |d| d.documents_consumed() > before);
    rig.pump();
    assert!(
        draft_text(&mut rig).is_none(),
        "saved and closed: no conflict"
    );
    assert_eq!(composer_text(&mut rig), "Xabc");
    assert_eq!(chip_names(&mut rig), with_two, "the chips are untouched");
    // the chips go with the reader's own send (the marker), and no message
    // went out before it
    common::barrier::nothing_was_sent(&mut rig, &bus);
}
